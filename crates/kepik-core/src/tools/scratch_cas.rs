//! Isolated `SessionScratch` content-addressed storage (CAS) and bounded scratch notes.
//!
//! DeepThink vNext uses an ephemeral scratchpad rooted strictly under
//! `<scratch_root>/<run_id>/`, managed via `PathCapability::session_scratch`
//! (`PathPurpose::SessionScratch`, `SymlinkMode::NoSymlinks`, `O_NOFOLLOW`
//! per component). Nothing in `SessionScratch` can touch the user's repository,
//! `$HOME`, or `~/.kern`.
//!
//! Layout under `<scratch_root>/<run_id>/`:
//! - `cas/<sha256>`: immutable content-addressed blobs stored with mode `0o400`
//!   and verified against their SHA-256 digest on every read-back (tamper
//!   detection).
//! - `notes/<name>.md`: bounded UTF-8 Markdown scratch notes written atomically
//!   within the pinned run directory.

use crate::tools::capability::{Access, PathCapability, ResolvedParent, RootedDir};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use thiserror::Error;

/// Default maximum size of a single CAS blob (4 MiB).
pub const DEFAULT_MAX_BLOB_BYTES: usize = 4 * 1024 * 1024;
/// Default maximum size of a single scratch note (256 KiB).
pub const DEFAULT_MAX_NOTE_BYTES: usize = 256 * 1024;
/// Default maximum combined byte footprint across blobs + notes in a run (32 MiB).
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 32 * 1024 * 1024;
/// Default maximum number of CAS blobs per run.
pub const DEFAULT_MAX_BLOBS: usize = 512;
/// Default maximum number of scratch notes per run.
pub const DEFAULT_MAX_NOTES: usize = 128;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScratchLimits {
    pub max_blob_bytes: usize,
    pub max_note_bytes: usize,
    pub max_total_bytes: u64,
    pub max_blobs: usize,
    pub max_notes: usize,
}

impl Default for ScratchLimits {
    fn default() -> Self {
        Self {
            max_blob_bytes: DEFAULT_MAX_BLOB_BYTES,
            max_note_bytes: DEFAULT_MAX_NOTE_BYTES,
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
            max_blobs: DEFAULT_MAX_BLOBS,
            max_notes: DEFAULT_MAX_NOTES,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CasBlobRef {
    pub sha256: String,
    pub size_bytes: usize,
    /// Relative path inside the run directory (`cas/<sha256>`).
    pub rel_path: String,
    /// Canonical provenance tag (`[E:sha256:<hex>]`).
    pub provenance_tag: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScratchNoteRef {
    pub name: String,
    pub sha256: String,
    pub size_bytes: usize,
    /// Relative path inside the run directory (`notes/<name>.md`).
    pub rel_path: String,
}

#[derive(Debug, Error)]
pub enum ScratchError {
    #[error("invalid run identifier '{0}'")]
    InvalidRunId(String),
    #[error("invalid CAS digest '{0}'")]
    InvalidDigest(String),
    #[error("invalid note name '{0}'")]
    InvalidNoteName(String),
    #[error("blob size {actual} exceeds single-blob limit {limit}")]
    BlobTooLarge { actual: usize, limit: usize },
    #[error("note size {actual} exceeds single-note limit {limit}")]
    NoteTooLarge { actual: usize, limit: usize },
    #[error("scratch total byte budget exceeded ({projected} > {limit})")]
    TotalBytesExceeded { projected: u64, limit: u64 },
    #[error("scratch blob count limit ({limit}) reached")]
    BlobCountExceeded { limit: usize },
    #[error("scratch note count limit ({limit}) reached")]
    NoteCountExceeded { limit: usize },
    #[error("CAS integrity violation for {expected}: actual digest was {actual}")]
    IntegrityViolation { expected: String, actual: String },
    #[error("path containment error: {0}")]
    Containment(String),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}

/// Strictly confined, content-addressed scratchpad for one DeepThink run.
pub struct SessionScratch {
    run_id: String,
    capability: PathCapability,
    rooted: RootedDir,
    limits: ScratchLimits,
}

impl SessionScratch {
    /// Open or create a scratch directory strictly under `<scratch_root>/<run_id>/`.
    ///
    /// `scratch_root` must already exist as a real directory (not a symlink)
    /// and must not overlap `$HOME`, `~/.kern`, any `.kern` component, or any
    /// entry in `forbidden_roots` (such as a project repository root).
    pub fn open(
        scratch_root: impl AsRef<Path>,
        run_id: &str,
        forbidden_roots: &[&Path],
        limits: ScratchLimits,
    ) -> Result<Self, ScratchError> {
        validate_run_id(run_id)?;
        let base_cap = PathCapability::session_scratch(
            scratch_root.as_ref(),
            Access::ReadWrite,
            forbidden_roots,
        )
        .map_err(|err| ScratchError::Containment(err.to_string()))?;
        let base_rooted = base_cap
            .bind_rooted_dir()
            .map_err(|err| ScratchError::Containment(err.to_string()))?;

        // Create `<scratch_root>/<run_id>` through the pinned base dirfd with
        // O_NOFOLLOW verification on every step.
        let _run_dir_fd = base_rooted
            .ensure_dir_all(run_id)
            .map_err(|err| ScratchError::Containment(err.to_string()))?;
        let run_root = base_cap.root.join(run_id);

        let run_cap =
            PathCapability::session_scratch(&run_root, Access::ReadWrite, forbidden_roots)
                .map_err(|err| ScratchError::Containment(err.to_string()))?;
        let rooted = run_cap
            .bind_rooted_dir()
            .map_err(|err| ScratchError::Containment(err.to_string()))?;

        // Pre-create `cas` and `notes` subdirectories via O_NOFOLLOW handles.
        rooted
            .ensure_dir_all("cas")
            .map_err(|err| ScratchError::Containment(err.to_string()))?;
        rooted
            .ensure_dir_all("notes")
            .map_err(|err| ScratchError::Containment(err.to_string()))?;

        Ok(Self {
            run_id: run_id.to_owned(),
            capability: run_cap,
            rooted,
            limits,
        })
    }

    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    pub fn capability(&self) -> &PathCapability {
        &self.capability
    }

    pub fn run_root(&self) -> &Path {
        self.rooted.root_path()
    }

    pub fn limits(&self) -> ScratchLimits {
        self.limits
    }

    /// Store an immutable content-addressed blob under `cas/<sha256>`.
    ///
    /// If the identical digest already exists, its on-disk bytes are verified
    /// against the digest (detecting tampering) and the existing reference is
    /// returned without rewriting or counting against caps again.
    pub fn put_blob(&self, bytes: &[u8]) -> Result<CasBlobRef, ScratchError> {
        if bytes.len() > self.limits.max_blob_bytes {
            return Err(ScratchError::BlobTooLarge {
                actual: bytes.len(),
                limit: self.limits.max_blob_bytes,
            });
        }
        let digest = sha256_hex(bytes);
        let rel_path = format!("cas/{digest}");
        let resolved = self
            .rooted
            .resolve_parent(&rel_path)
            .map_err(|err| ScratchError::Containment(err.to_string()))?;
        self.rooted
            .ensure_resolved_parent_beneath_root(&resolved)
            .map_err(|err| ScratchError::Containment(err.to_string()))?;

        // Fast path: if blob already exists, verify its integrity and return
        // idempotently without overwriting.
        match resolved.open_existing() {
            Ok(existing_file) => {
                let existing_bytes = read_bounded(existing_file, self.limits.max_blob_bytes)?;
                let actual = sha256_hex(&existing_bytes);
                if actual != digest {
                    return Err(ScratchError::IntegrityViolation {
                        expected: digest,
                        actual,
                    });
                }
                return Ok(CasBlobRef {
                    provenance_tag: format!("[E:sha256:{digest}]"),
                    sha256: digest,
                    size_bytes: existing_bytes.len(),
                    rel_path,
                });
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(ScratchError::Containment(err.to_string())),
        }

        // Enforce blob count and total byte budgets before creating the file.
        let usage = self.usage_stats()?;
        if usage.blob_count >= self.limits.max_blobs {
            return Err(ScratchError::BlobCountExceeded {
                limit: self.limits.max_blobs,
            });
        }
        let projected = usage.total_bytes.saturating_add(bytes.len() as u64);
        if projected > self.limits.max_total_bytes {
            return Err(ScratchError::TotalBytesExceeded {
                projected,
                limit: self.limits.max_total_bytes,
            });
        }

        // Write to a sibling temp file, fsync, fchmod 0o400 (immutable/read-only),
        // and publish with RENAME_NOREPLACE so an existing CAS blob can never be
        // overwritten.
        let temp_name = unique_temp_name(&digest);
        let mut temp_file = resolved.create_sibling(&temp_name, 0o600)?;
        let write_result = (|| -> io::Result<()> {
            temp_file.write_all(bytes)?;
            temp_file.sync_all()?;
            ResolvedParent::set_mode_fd(&temp_file, 0o400)?;
            drop(temp_file);
            resolved.rename_from_sibling(&temp_name, true)?;
            resolved.sync_parent_dir()?;
            Ok(())
        })();

        match write_result {
            Ok(()) => Ok(CasBlobRef {
                provenance_tag: format!("[E:sha256:{digest}]"),
                sha256: digest,
                size_bytes: bytes.len(),
                rel_path,
            }),
            Err(err) => {
                let _ = resolved.unlink_sibling(&temp_name);
                if err.kind() == ErrorKind::AlreadyExists {
                    // Concurrent writer published the same digest; verify it.
                    let existing_bytes = self.get_blob(&digest)?;
                    Ok(CasBlobRef {
                        provenance_tag: format!("[E:sha256:{digest}]"),
                        sha256: digest,
                        size_bytes: existing_bytes.len(),
                        rel_path,
                    })
                } else {
                    Err(ScratchError::Io(err))
                }
            }
        }
    }

    /// Read a content-addressed blob and verify its SHA-256 integrity.
    ///
    /// Any on-disk tampering or symlink replacement fails closed.
    pub fn get_blob(&self, sha256: &str) -> Result<Vec<u8>, ScratchError> {
        validate_sha256_hex(sha256)?;
        let rel_path = format!("cas/{sha256}");
        let resolved = self
            .rooted
            .resolve_parent(&rel_path)
            .map_err(|err| ScratchError::Containment(err.to_string()))?;
        self.rooted
            .ensure_resolved_parent_beneath_root(&resolved)
            .map_err(|err| ScratchError::Containment(err.to_string()))?;
        let file = resolved.open_existing()?;
        let bytes = read_bounded(file, self.limits.max_blob_bytes)?;
        let actual = sha256_hex(&bytes);
        if actual != sha256 {
            return Err(ScratchError::IntegrityViolation {
                expected: sha256.to_owned(),
                actual,
            });
        }
        Ok(bytes)
    }

    /// Write or atomically update a bounded Markdown scratch note under
    /// `notes/<name>.md`.
    pub fn write_note(&self, name: &str, markdown: &str) -> Result<ScratchNoteRef, ScratchError> {
        let normalized_name = normalize_note_name(name)?;
        let bytes = markdown.as_bytes();
        if bytes.len() > self.limits.max_note_bytes {
            return Err(ScratchError::NoteTooLarge {
                actual: bytes.len(),
                limit: self.limits.max_note_bytes,
            });
        }
        let rel_path = format!("notes/{normalized_name}.md");
        let resolved = self
            .rooted
            .resolve_parent(&rel_path)
            .map_err(|err| ScratchError::Containment(err.to_string()))?;
        self.rooted
            .ensure_resolved_parent_beneath_root(&resolved)
            .map_err(|err| ScratchError::Containment(err.to_string()))?;

        // Inspect existing target (if any) via O_NOFOLLOW to refuse symlinks and
        // calculate delta against the total byte & count budgets.
        let existing_len = match resolved.open_existing() {
            Ok(file) => Some(file.metadata()?.len()),
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            Err(err) => return Err(ScratchError::Containment(err.to_string())),
        };

        let usage = self.usage_stats()?;
        if existing_len.is_none() && usage.note_count >= self.limits.max_notes {
            return Err(ScratchError::NoteCountExceeded {
                limit: self.limits.max_notes,
            });
        }
        let projected = usage
            .total_bytes
            .saturating_sub(existing_len.unwrap_or(0))
            .saturating_add(bytes.len() as u64);
        if projected > self.limits.max_total_bytes {
            return Err(ScratchError::TotalBytesExceeded {
                projected,
                limit: self.limits.max_total_bytes,
            });
        }

        let temp_name = unique_temp_name(&normalized_name);
        let mut temp_file = resolved.create_sibling(&temp_name, 0o600)?;
        let write_result = (|| -> io::Result<()> {
            temp_file.write_all(bytes)?;
            temp_file.sync_all()?;
            drop(temp_file);
            resolved.rename_from_sibling(&temp_name, false)?;
            resolved.sync_parent_dir()?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = resolved.unlink_sibling(&temp_name);
            return Err(ScratchError::Io(err));
        }

        Ok(ScratchNoteRef {
            name: normalized_name,
            sha256: sha256_hex(bytes),
            size_bytes: bytes.len(),
            rel_path,
        })
    }

    /// Read a scratch note (`notes/<name>.md`) through `O_NOFOLLOW` containment.
    pub fn read_note(&self, name: &str) -> Result<String, ScratchError> {
        let normalized_name = normalize_note_name(name)?;
        let rel_path = format!("notes/{normalized_name}.md");
        let resolved = self
            .rooted
            .resolve_parent(&rel_path)
            .map_err(|err| ScratchError::Containment(err.to_string()))?;
        self.rooted
            .ensure_resolved_parent_beneath_root(&resolved)
            .map_err(|err| ScratchError::Containment(err.to_string()))?;
        let file = resolved.open_existing()?;
        let bytes = read_bounded(file, self.limits.max_note_bytes)?;
        String::from_utf8(bytes).map_err(|_| {
            ScratchError::Io(io::Error::new(ErrorKind::InvalidData, "note is not UTF-8"))
        })
    }

    /// Resolve an arbitrary relative scratch path for confinement checks without
    /// following symlinks or allowing parent traversal.
    pub fn resolve_confined_read(&self, relative_path: &str) -> Result<PathBuf, ScratchError> {
        self.capability
            .resolve_existing(relative_path)
            .map_err(|err| ScratchError::Containment(err.to_string()))
    }

    /// List sorted SHA-256 digests currently stored under `cas/`.
    pub fn list_blobs(&self) -> Result<Vec<String>, ScratchError> {
        list_regular_names(&self.run_root().join("cas"), None)
    }

    /// List sorted note names (without `.md` suffix) stored under `notes/`.
    pub fn list_notes(&self) -> Result<Vec<String>, ScratchError> {
        list_regular_names(&self.run_root().join("notes"), Some(".md"))
    }

    /// Cleanly dispose of this run's scratch directory (`<scratch_root>/<run_id>/`).
    ///
    /// Restores write bits on read-only CAS blobs inside the run directory first
    /// so removal succeeds deterministically on strict filesystems.
    pub fn dispose(self) -> Result<(), ScratchError> {
        let run_root = self.run_root().to_path_buf();
        let cas_dir = run_root.join("cas");
        if let Ok(entries) = fs::read_dir(&cas_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if let Ok(meta) = fs::symlink_metadata(&path) {
                    if meta.file_type().is_file() {
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
                        }
                        #[cfg(windows)]
                        {
                            let mut perms = meta.permissions();
                            #[allow(clippy::permissions_set_readonly_false)]
                            perms.set_readonly(false);
                            let _ = fs::set_permissions(&path, perms);
                        }
                    }
                }
            }
        }
        drop(self.rooted);
        fs::remove_dir_all(&run_root)?;
        Ok(())
    }

    fn usage_stats(&self) -> Result<UsageStats, ScratchError> {
        let mut stats = UsageStats::default();
        accumulate_dir(
            &self.run_root().join("cas"),
            &mut stats.blob_count,
            &mut stats.total_bytes,
        )?;
        accumulate_dir(
            &self.run_root().join("notes"),
            &mut stats.note_count,
            &mut stats.total_bytes,
        )?;
        Ok(stats)
    }
}

#[derive(Default)]
struct UsageStats {
    blob_count: usize,
    note_count: usize,
    total_bytes: u64,
}

fn accumulate_dir(dir: &Path, count: &mut usize, total_bytes: &mut u64) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let meta = fs::symlink_metadata(entry.path())?;
        if meta.file_type().is_file() {
            *count += 1;
            *total_bytes = total_bytes.saturating_add(meta.len());
        }
    }
    Ok(())
}

fn list_regular_names(dir: &Path, strip_suffix: Option<&str>) -> Result<Vec<String>, ScratchError> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let meta = fs::symlink_metadata(entry.path())?;
        if !meta.file_type().is_file() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        match strip_suffix {
            Some(suffix) => {
                if let Some(stem) = name.strip_suffix(suffix) {
                    names.push(stem.to_owned());
                }
            }
            None => names.push(name),
        }
    }
    names.sort();
    Ok(names)
}

fn read_bounded(file: fs::File, max_bytes: usize) -> Result<Vec<u8>, ScratchError> {
    let mut bytes = Vec::new();
    let cap = (max_bytes as u64).saturating_add(1);
    file.take(cap).read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(ScratchError::BlobTooLarge {
            actual: bytes.len(),
            limit: max_bytes,
        });
    }
    Ok(bytes)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn validate_run_id(run_id: &str) -> Result<(), ScratchError> {
    if run_id.is_empty() || run_id.len() > 64 {
        return Err(ScratchError::InvalidRunId(run_id.to_owned()));
    }
    if !run_id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(ScratchError::InvalidRunId(run_id.to_owned()));
    }
    Ok(())
}

fn validate_sha256_hex(digest: &str) -> Result<(), ScratchError> {
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(ScratchError::InvalidDigest(digest.to_owned()));
    }
    Ok(())
}

fn normalize_note_name(raw: &str) -> Result<String, ScratchError> {
    let stem = raw.strip_suffix(".md").unwrap_or(raw);
    if stem.is_empty() || stem.len() > 64 {
        return Err(ScratchError::InvalidNoteName(raw.to_owned()));
    }
    if !stem
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(ScratchError::InvalidNoteName(raw.to_owned()));
    }
    Ok(stem.to_owned())
}

fn unique_temp_name(stem: &str) -> OsString {
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let prefix: String = stem.chars().take(16).collect();
    OsString::from(format!(".{prefix}.{}.{seq}.tmp", std::process::id()))
}

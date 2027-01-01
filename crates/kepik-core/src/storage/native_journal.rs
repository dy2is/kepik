//! Rust-native session storage and the one-way importer for Python-era journals.
//!
//! The importer is intentionally separate from the native journal. This keeps
//! the final runtime independent of Python and prevents old compatibility
//! quirks from becoming the Rust storage contract.

use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

/// The native session wire schema. `pub(crate)` so the engine port
/// (`engine/journal_port.rs`, F6a1) can stamp synthesized flat events with
/// the canonical constant instead of a drifted literal.
pub(crate) const SCHEMA: &str = "kepik.rust.session/1";

mod restore_plan;
mod retention;
#[cfg(all(test, target_os = "linux"))]
mod w176_fixture;
pub use restore_plan::{
    inspect_native_restore_intent, NativeReceiptUndoPlan, NativeReceiptUndoStep, NativeRestorePlan,
    NativeRestoreRecovery, NativeRestoreReport, NativeRestoreState, NativeRestoreStep,
    NativeRestoreTarget, NativeWorkspaceIdentity,
};
pub use retention::{
    inspect_native_retention, NativeRetentionCandidate, NativeRetentionInspection,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NativeEvent {
    pub schema: String,
    pub seq: u64,
    pub event_id: String,
    pub ts: f64,
    pub kind: String,
    pub payload: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy: Option<Value>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NativeSessionSnapshot {
    pub schema: String,
    pub event_count: usize,
    pub last_event_id: Option<String>,
    pub metadata: Map<String, Value>,
    pub open_turn: bool,
    pub kind_counts: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeCheckpointInspection {
    pub id: u64,
    pub manifest: Value,
    pub missing_blobs: Vec<String>,
    pub invalid_blobs: Vec<String>,
    pub restorable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeCheckpointManifest {
    pub schema: String,
    pub files: Vec<String>,
    pub missing: Vec<String>,
    pub blobs: BTreeMap<String, String>,
    pub modes: BTreeMap<String, u32>,
    pub cwd: Option<String>,
    pub event_n: usize,
    pub boundary_event_id: Option<String>,
    #[serde(default)]
    pub inactive: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MigrationWarning {
    pub source_line: u64,
    pub kind: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MigrationManifest {
    pub schema: String,
    pub migration_id: String,
    pub source: String,
    pub destination: String,
    pub source_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_backup: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_path_mapping: Option<ArtifactPathMapping>,
    pub event_count: u64,
    pub warning_count: usize,
    pub warnings: Vec<MigrationWarning>,
    /// Assigned at apply time; absent in dry-run predictions so every
    /// predicted field is deterministic for identical source bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<f64>,
}

/// Conversion-time mapping only. Native payload references point at the new
/// root; original source events remain unchanged in the provenance backup.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArtifactPathMapping {
    pub source_root: String,
    pub destination_root: String,
}

/// Outcome of an explicit staged session adoption.
///
/// A stage operation either creates a new isolated native copy or verifies and
/// reuses the exact copy already present. It never rewrites the legacy source
/// or silently replaces a staged destination.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StageDisposition {
    Created,
    Reused,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NativeSessionVerification {
    pub schema: String,
    pub destination: String,
    pub event_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub migration_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_exists: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_sha256_matches: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_count_matches: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_sha256_matches: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_backup_sha256_matches: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_events_match_source: Option<bool>,
    #[serde(default)]
    pub runtime_ready: bool,
    #[serde(default)]
    pub activation_performed: bool,
    pub valid: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StagedSession {
    pub disposition: StageDisposition,
    pub manifest: MigrationManifest,
    pub verification: NativeSessionVerification,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct InspectReport {
    pub event_count: usize,
    pub unknown_kinds: Vec<String>,
    pub warnings: Vec<MigrationWarning>,
    pub missing_artifacts: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RootSessionInspection {
    pub session_id: String,
    pub event_count: usize,
    pub unknown_kinds: Vec<String>,
    pub warnings: Vec<MigrationWarning>,
    pub missing_artifacts: Vec<String>,
    pub checkpoints: Vec<CheckpointAudit>,
    pub pending_restore: bool,
    pub journal_valid: bool,
    pub journal_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckpointAudit {
    pub checkpoint_id: String,
    pub event_n: Option<u64>,
    pub inactive: bool,
    pub file_count: usize,
    pub missing_target_count: usize,
    pub missing_blobs: Vec<String>,
    pub invalid_entries: Vec<String>,
    pub snapshot_complete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RootInspection {
    pub schema: String,
    pub source: String,
    pub source_tree_sha256: String,
    pub session_count: usize,
    pub file_count: usize,
    pub file_bytes: u64,
    pub sessions: Vec<RootSessionInspection>,
    pub databases: Vec<DatabaseInspection>,
    pub source_layout_warnings: Vec<String>,
    pub state_mutated: bool,
    pub runtime_ready: bool,
    pub conversion_preflight_passed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DatabaseInspection {
    pub path: String,
    pub role: String,
    pub user_version: Option<i64>,
    pub tables: Vec<String>,
    pub note_columns: Vec<String>,
    pub integrity_ok: bool,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RootMigrationManifest {
    pub schema: String,
    pub migration_id: String,
    pub source: String,
    pub destination: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_tree_sha256: Option<String>,
    pub session_count: usize,
    pub copied_files: u64,
    pub copied_bytes: u64,
    pub skipped_runtime_files: Vec<String>,
    pub session_warnings: Vec<MigrationWarning>,
    #[serde(default)]
    pub artifacts: Vec<MigrationArtifact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_inventory_schema: Option<String>,
    #[serde(default)]
    pub checkpoint_mappings: Vec<CheckpointConversion>,
    #[serde(default)]
    pub databases: Vec<DatabaseInspection>,
    #[serde(default)]
    pub project_memory_mappings: Vec<ProjectMemoryMapping>,
    pub created_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectMemoryMapping {
    pub source_project_root: String,
    pub native_project_root: String,
    /// Path relative to the converted root; no source DB lookup is needed.
    pub database_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckpointConversion {
    pub manifest_path: String,
    pub original_manifest_path: String,
    pub source_sha256: String,
    pub converted_sha256: String,
    pub mapping: ArtifactPathMapping,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MigrationArtifact {
    pub path: String,
    pub sha256: Option<String>,
    pub symlink_target: Option<String>,
    pub mode: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NativeRootVerification {
    pub schema: String,
    pub destination: String,
    pub migration_id: String,
    pub expected_session_count: usize,
    pub actual_session_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_exists: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_tree_sha256_matches: Option<bool>,
    pub valid: bool,
    #[serde(default)]
    pub runtime_ready: bool,
    #[serde(default)]
    pub activation_performed: bool,
    #[serde(default)]
    pub sessions: Vec<NativeSessionVerification>,
    #[serde(default)]
    pub databases: Vec<DatabaseInspection>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StagedRoot {
    pub disposition: StageDisposition,
    pub manifest: RootMigrationManifest,
    pub verification: NativeRootVerification,
}

pub struct NativeJournal {
    path: PathBuf,
    lock_path: PathBuf,
    events: Vec<NativeEvent>,
    valid_bytes: u64,
    disk_bytes: u64,
    warnings: Vec<String>,
    signature: Option<NativeFileSignature>,
    ids: HashSet<String>,
    prefix_hash: Sha256,
    prefix_terminated: bool,
    #[cfg(test)]
    parsed_records: usize,
}

/// Exclusive foreground-turn ownership for one native session. Appends remain
/// independently serialized; this lease prevents two engines from claiming the
/// same provider/effect lifecycle.
#[derive(Debug)]
pub struct NativeTurnLease {
    file: File,
    path: PathBuf,
    registry_key: PathBuf,
}

impl NativeTurnLease {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for NativeTurnLease {
    fn drop(&mut self) {
        let _ = self.file.unlock();
        if let Ok(mut leases) = native_turn_leases().lock() {
            leases.remove(&self.registry_key);
        }
    }
}

enum NativeTurnLeasePurpose {
    Normal,
    RestoreRecovery,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct NativeFileSignature {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(windows)]
    identity: Option<(u32, u64)>,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    changed: (i64, i64),
}

impl NativeFileSignature {
    fn from_file(file: &File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
            #[cfg(windows)]
            identity: crate::tools::windows_file_identity(file),
            #[cfg(unix)]
            device: metadata.dev(),
            #[cfg(unix)]
            inode: metadata.ino(),
            #[cfg(unix)]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }

    fn same_file(self, other: Self) -> bool {
        #[cfg(unix)]
        {
            self.device == other.device && self.inode == other.inode
        }
        #[cfg(windows)]
        {
            self.identity.is_some() && self.identity == other.identity
        }
        // A changed file without a qualified platform identity gets a full parse.
        #[cfg(not(any(unix, windows)))]
        {
            let _ = other;
            false
        }
    }
}

impl NativeJournal {
    /// Strict session creation: an existing directory is never reused. This is
    /// a staged native API and does not select KEPIK_HOME or daemon authority.
    pub fn create_session(home: &Path, id: &str, metadata: Map<String, Value>) -> io::Result<Self> {
        validate_native_session_id(id)?;
        fs::create_dir_all(home)?;
        let sessions = home.join("sessions");
        ensure_native_directory(&sessions)?;
        let directory = sessions.join(id);
        create_private_directory(&directory)?;
        sync_parent(&directory)?;
        let mut journal = Self::create(directory.join("events.jsonl"))?;
        journal.append("meta", metadata)?;
        Ok(journal)
    }

    /// Read-only open never creates a directory, journal or lock file.
    pub fn open_session(home: &Path, id: &str) -> io::Result<Self> {
        validate_native_session_id(id)?;
        let sessions = home.join("sessions");
        let directory = sessions.join(id);
        if !fs::symlink_metadata(&sessions)?.is_dir() || !fs::symlink_metadata(&directory)?.is_dir()
        {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "native session path is not a regular directory",
            ));
        }
        Self::open(directory.join("events.jsonl"))
    }

    pub fn create(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(file) => {
                file.sync_all()?;
                sync_parent(&path)?;
                Self::open(path)
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Self::open(path),
            Err(error) => Err(error),
        }
    }

    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        let mut journal = Self::empty(path);
        journal.reload_full()?;
        Ok(journal)
    }

    pub fn append(
        &mut self,
        kind: impl Into<String>,
        payload: Map<String, Value>,
    ) -> io::Result<NativeEvent> {
        let kind = kind.into();
        if kind.is_empty() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "native event kind is empty",
            ));
        }
        let process_lock = native_process_lock(&self.lock_path)?;
        let _process_guard = process_lock
            .lock()
            .map_err(|_| io::Error::other("native journal mutex is poisoned"))?;
        let lock = open_native_lock(&self.lock_path)?;
        lock.lock_exclusive()?;
        let result = self.append_locked(kind, payload);
        let unlock = lock.unlock();
        match (result, unlock) {
            (Ok(event), Ok(())) => Ok(event),
            (Err(error), _) | (Ok(_), Err(error)) => Err(error),
        }
    }

    /// Claim the session's foreground turn across process-local handles and
    /// other processes. The lock content is diagnostic only; OS locking is the
    /// ownership fact. It never creates a source/old-runtime lock.
    pub fn try_acquire_turn_lease(&self) -> io::Result<NativeTurnLease> {
        self.require_no_restore_intent()?;
        self.acquire_native_turn_lease(NativeTurnLeasePurpose::Normal)
    }

    // Only explicit restore recovery may acquire ownership with an intent.
    fn acquire_native_turn_lease(
        &self,
        purpose: NativeTurnLeasePurpose,
    ) -> io::Result<NativeTurnLease> {
        let _journal = open_native_regular(&self.path, OpenOptions::new().read(true))?;
        let path = self
            .path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(".turn.lock");
        let registry_key = native_lock_key(&path)?;
        {
            let mut leases = native_turn_leases()
                .lock()
                .map_err(|_| io::Error::other("native turn lease registry is poisoned"))?;
            if !leases.insert(registry_key.clone()) {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "native session turn lease is already held in this process",
                ));
            }
        }
        let result: io::Result<NativeTurnLease> = (|| {
            let file = open_native_lock(&path)?;
            #[cfg(all(test, target_os = "linux"))]
            w176_fixture::before_acquire(&file)?;
            file.try_lock_exclusive().map_err(|error| {
                io::Error::new(
                    ErrorKind::WouldBlock,
                    format!("native session turn lease is held: {error}"),
                )
            })?;
            Ok(NativeTurnLease {
                file,
                path,
                registry_key: registry_key.clone(),
            })
        })();
        if result.is_err() {
            if let Ok(mut leases) = native_turn_leases().lock() {
                leases.remove(&registry_key);
            }
        }
        // From acquisition onward every exit must explicitly unlock, even if a
        // child inherited a duplicate descriptor before a failed admission.
        let mut lease = result?;
        if !matches!(purpose, NativeTurnLeasePurpose::RestoreRecovery) {
            self.require_no_restore_intent()?;
        }
        let file = &mut lease.file;
        file.set_len(0)?;
        file.seek(SeekFrom::Start(0))?;
        writeln!(
            file,
            "{{\"pid\":{},\"acquired_at\":{}}}",
            std::process::id(),
            unix_seconds()
        )?;
        file.sync_all()?;
        Ok(lease)
    }

    fn append_locked(
        &mut self,
        kind: String,
        mut payload: Map<String, Value>,
    ) -> io::Result<NativeEvent> {
        self.require_no_restore_intent()?;
        self.refresh()?;
        if self.valid_bytes < self.disk_bytes {
            self.repair_torn_tail()?;
        }
        // Journal-boundary redaction parity with the Python oracle
        // (kern/journal.py:222 redact_event): scrub every emitted event.
        super::redaction::redact_event_fields(&kind, &mut payload);
        let event = NativeEvent {
            schema: SCHEMA.into(),
            seq: self.events.len() as u64,
            event_id: format!("ev_{}", Uuid::new_v4().simple()),
            ts: unix_seconds(),
            kind,
            payload,
            legacy: None,
            extra: Map::new(),
        };
        let mut options = OpenOptions::new();
        options.read(true).append(true);
        let mut file = open_native_regular(&self.path, &mut options)?;
        if Some(NativeFileSignature::from_file(&file)?) != self.signature {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "native journal changed before append",
            ));
        }
        let mut encoded = Vec::new();
        if self.disk_bytes > 0 && !self.prefix_terminated {
            encoded.push(b'\n');
        }
        serde_json::to_writer(&mut encoded, &event).map_err(json_error)?;
        encoded.push(b'\n');
        file.write_all(&encoded)?;
        file.sync_all()?;
        sync_parent(&self.path)?;
        self.prefix_hash.update(&encoded);
        self.ids.insert(event.event_id.clone());
        self.events.push(event.clone());
        self.valid_bytes += encoded.len() as u64;
        self.disk_bytes = self.valid_bytes;
        self.prefix_terminated = true;
        self.signature = Some(NativeFileSignature::from_file(&file)?);
        self.warnings.clear();
        Ok(event)
    }

    pub fn events(&self) -> &[NativeEvent] {
        &self.events
    }

    /// The native events file (the `events_path` mirror for the engine port's
    /// delegation surface; staging-only, like the rest of this module).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Native-only read projection. It never consults imported source objects,
    /// source paths, Python, or a second mutable state store.
    pub fn snapshot(&self) -> NativeSessionSnapshot {
        let mut metadata = Map::new();
        let mut open_turn = false;
        let mut kind_counts = BTreeMap::new();
        for event in &self.events {
            *kind_counts.entry(event.kind.clone()).or_insert(0) += 1;
            match event.kind.as_str() {
                "meta" => metadata.extend(event.payload.clone()),
                "user" => open_turn = true,
                "turn_start" if event.payload.contains_key("continued_from_turn") => {
                    open_turn = true
                }
                "turn_end" => open_turn = false,
                _ => {}
            }
        }
        NativeSessionSnapshot {
            schema: "kepik.native.snapshot/1".into(),
            event_count: self.events.len(),
            last_event_id: self.events.last().map(|event| event.event_id.clone()),
            metadata,
            open_turn,
            kind_counts,
        }
    }

    pub fn metadata(&self) -> Map<String, Value> {
        self.snapshot().metadata
    }

    pub fn turn_is_open(&self) -> bool {
        self.snapshot().open_turn
    }

    /// Stage-only content addressing. This is intentionally not a model-facing
    /// pointer substitution API; callers must verify the returned regular file.
    pub fn offload(&self, tag: &str, content: &[u8]) -> io::Result<PathBuf> {
        self.offload_with_names(tag, content, None)
    }

    pub(crate) fn offload_with_names(
        &self,
        tag: &str,
        content: &[u8],
        names: Option<&mut super::scratch::ScratchNames>,
    ) -> io::Result<PathBuf> {
        if tag.is_empty()
            || tag.len() > 100
            || !tag
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "invalid native scratch tag",
            ));
        }
        let process_lock = native_process_lock(&self.lock_path)?;
        let _process_guard = process_lock
            .lock()
            .map_err(|_| io::Error::other("native journal mutex is poisoned"))?;
        let lock = open_native_lock(&self.lock_path)?;
        lock.lock_exclusive()?;
        let _journal = open_native_regular(&self.path, OpenOptions::new().read(true))?;
        let scratch = self
            .path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("scratch");
        ensure_native_directory(&scratch)?;
        let digest = sha256_hex(content);
        let destination = scratch.join(format!("{tag}-{digest:.24}.txt"));
        if let Some(alias) = super::scratch::reusable(names, &destination, &digest[..24], content)?
        {
            return Ok(alias);
        }
        match fs::symlink_metadata(&destination) {
            Ok(metadata) if !metadata.is_file() => {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "native scratch destination is not a regular file",
                ))
            }
            Ok(_) if fs::read(&destination)? != content => {
                return Err(io::Error::new(
                    ErrorKind::AlreadyExists,
                    "native scratch content-address collision",
                ))
            }
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {
                atomic_bytes(&destination, content)?
            }
            Err(error) => return Err(error),
        }
        if fs::read(&destination)? != content {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "native scratch write verification failed",
            ));
        }
        Ok(destination)
    }

    pub fn inspect_checkpoint(&self, id: u64) -> io::Result<NativeCheckpointInspection> {
        let directory = self
            .path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("ckpt")
            .join(format!("c{id}"));
        if !fs::symlink_metadata(directory.parent().unwrap())?.is_dir()
            || !fs::symlink_metadata(&directory)?.is_dir()
        {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "native checkpoint directory is not a regular directory",
            ));
        }
        let manifest_path = directory.join("manifest.json");
        if !fs::symlink_metadata(&manifest_path)?.is_file() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "native checkpoint manifest is not a regular file",
            ));
        }
        let manifest: Value =
            serde_json::from_slice(&fs::read(&manifest_path)?).map_err(json_error)?;
        let mut audit = audit_checkpoint_manifest(&directory, &manifest)?;
        if audit
            .event_n
            .is_none_or(|position| position > self.events.len() as u64)
        {
            audit
                .invalid_entries
                .push("checkpoint boundary exceeds native journal".into());
        }
        if manifest.get("schema").and_then(Value::as_str) == Some("kepik.native.checkpoint/1") {
            let position = audit.event_n.unwrap_or_default() as usize;
            let expected = if position == 0 {
                None
            } else {
                self.events
                    .get(position - 1)
                    .map(|event| event.event_id.as_str())
            };
            if manifest.get("boundary_event_id").and_then(Value::as_str) != expected {
                audit
                    .invalid_entries
                    .push("checkpoint stable boundary differs from native journal".into());
            }
        }
        audit.snapshot_complete =
            audit.invalid_entries.is_empty() && audit.missing_blobs.is_empty();
        Ok(NativeCheckpointInspection {
            id,
            manifest,
            missing_blobs: audit.missing_blobs,
            invalid_blobs: audit.invalid_entries,
            restorable: !audit.inactive && audit.snapshot_complete,
        })
    }

    /// Create a native checkpoint without changing the event journal. The
    /// checkpoint captures a single refreshed event boundary and refuses
    /// symlinks/special files rather than following or dropping them.
    pub fn checkpoint(&mut self, files: &[PathBuf], cwd: Option<&Path>) -> io::Result<u64> {
        self.require_no_restore_intent()?;
        let checkpoint_root = self
            .path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("ckpt");
        let checkpoint_lock_path = self
            .path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(".checkpoint.lock");
        let checkpoint_process_lock = native_process_lock(&checkpoint_lock_path)?;
        let _checkpoint_process_guard = checkpoint_process_lock
            .lock()
            .map_err(|_| io::Error::other("native checkpoint mutex is poisoned"))?;
        let checkpoint_lock = open_native_lock(&checkpoint_lock_path)?;
        #[cfg(all(test, target_os = "linux"))]
        w176_fixture::before_acquire(&checkpoint_lock)?;
        checkpoint_lock.lock_exclusive()?;
        let process_lock = native_process_lock(&self.lock_path)?;
        let _process_guard = process_lock
            .lock()
            .map_err(|_| io::Error::other("native journal mutex is poisoned"))?;
        let journal_lock = open_native_lock(&self.lock_path)?;
        journal_lock.lock_exclusive()?;
        let result = (|| {
            // Restore publishes under these locks; preflight is only a fast path.
            self.require_no_restore_intent()?;
            ensure_native_directory(&checkpoint_root)?;
            self.refresh()?;
            if self.valid_bytes != self.disk_bytes || !self.warnings.is_empty() {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "cannot checkpoint a native journal with an invalid or torn tail",
                ));
            }
            let mut highest = None;
            for entry in fs::read_dir(&checkpoint_root)? {
                let entry = entry?;
                if let Some(id) = entry
                    .file_name()
                    .to_string_lossy()
                    .strip_prefix('c')
                    .and_then(|part| part.parse::<u64>().ok())
                {
                    highest = Some(highest.map_or(id, |current: u64| current.max(id)));
                }
            }
            let id = highest
                .map_or(Some(0), |value| value.checked_add(1))
                .ok_or_else(|| {
                    io::Error::new(ErrorKind::InvalidData, "native checkpoint IDs exhausted")
                })?;
            let destination = checkpoint_root.join(format!("c{id}"));
            create_private_directory(&destination)?;
            let base = match cwd {
                Some(path) => std::path::absolute(path)?,
                None => std::env::current_dir()?,
            };
            let mut manifest = NativeCheckpointManifest {
                schema: "kepik.native.checkpoint/1".into(),
                files: Vec::new(),
                missing: Vec::new(),
                blobs: BTreeMap::new(),
                modes: BTreeMap::new(),
                cwd: Some(base.to_string_lossy().into_owned()),
                event_n: self.events.len(),
                boundary_event_id: self.events.last().map(|event| event.event_id.clone()),
                inactive: false,
            };
            let mut seen = HashSet::new();
            for input in files {
                let path = if input.is_absolute() {
                    input.clone()
                } else {
                    base.join(input)
                };
                // Preserve a lexical target identity without resolving a
                // missing file; normalize dot components before deduplication.
                let stored_path = normalize_native_target(&path)?;
                let stored = stored_path.to_string_lossy().into_owned();
                let path = stored_path;
                if !seen.insert(stored.clone()) {
                    continue;
                }
                match fs::symlink_metadata(&path) {
                    Ok(metadata) if metadata.file_type().is_symlink() => {
                        return Err(io::Error::new(
                            ErrorKind::PermissionDenied,
                            "native checkpoint refuses symlink target",
                        ))
                    }
                    Ok(metadata) if metadata.is_file() => {
                        #[cfg(windows)]
                        restore_plan::verify_windows_restore_component(&path, &metadata)?;
                        let mut source = open_native_regular(&path, OpenOptions::new().read(true))?;
                        let signature = NativeFileSignature::from_file(&source)?;
                        let mut bytes = Vec::new();
                        source.read_to_end(&mut bytes)?;
                        ensure_native_snapshot(&source, signature, bytes.len() as u64)?;
                        let blob = sha256_hex(&bytes);
                        let blob_path = destination.join(&blob);
                        if !blob_path.exists() {
                            atomic_bytes(&blob_path, &bytes)?;
                        }
                        if fs::read(&blob_path)? != bytes {
                            return Err(io::Error::new(
                                ErrorKind::InvalidData,
                                "native checkpoint blob verification failed",
                            ));
                        }
                        manifest.files.push(stored.clone());
                        manifest.blobs.insert(stored.clone(), blob);
                        manifest
                            .modes
                            .insert(stored, native_file_mode(&source.metadata()?));
                    }
                    Ok(_) => {
                        return Err(io::Error::new(
                            ErrorKind::Unsupported,
                            "native checkpoint target is not a regular file",
                        ))
                    }
                    Err(error) if error.kind() == ErrorKind::NotFound => {
                        manifest.missing.push(stored)
                    }
                    Err(error) => return Err(error),
                }
            }
            atomic_json(&destination.join("manifest.json"), &manifest)?;
            sync_parent(&destination)?;
            Ok(id)
        })();
        let checkpoint_unlock = checkpoint_lock.unlock();
        let journal_unlock = journal_lock.unlock();
        match (result, checkpoint_unlock, journal_unlock) {
            (Ok(id), Ok(()), Ok(())) => Ok(id),
            // Incomplete checkpoints have no published manifest and remain
            // inspectable evidence; never erase a preexisting checkpoint.
            (Err(error), _, _) => Err(error),
            (Ok(_), Err(error), _) | (Ok(_), _, Err(error)) => Err(error),
        }
    }

    /// Fork a refreshed native prefix. Inherited event IDs, timestamps, unknown
    /// fields and WorkState identities remain stable while seq becomes dense.
    /// Live membership/queue/child-registry records are deliberately excluded.
    pub fn fork(&mut self, child_id: &str, at: Option<usize>) -> io::Result<Self> {
        validate_native_session_id(child_id)?;
        self.require_no_restore_intent()?;
        self.refresh()?;
        if self.valid_bytes != self.disk_bytes || !self.warnings.is_empty() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "cannot fork a native journal with a torn tail",
            ));
        }
        let boundary = at.unwrap_or(self.events.len());
        if boundary > self.events.len() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "native fork boundary exceeds journal",
            ));
        }
        let parent_directory = self.path.parent().ok_or_else(|| {
            io::Error::new(ErrorKind::InvalidInput, "native session has no directory")
        })?;
        let sessions = parent_directory
            .parent()
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "native session has no root"))?;
        if sessions.file_name().and_then(|name| name.to_str()) != Some("sessions") {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "native fork requires a session under an explicit sessions root",
            ));
        }
        let parent_id = parent_directory
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| {
                io::Error::new(ErrorKind::InvalidInput, "invalid native parent session ID")
            })?;
        validate_native_session_id(parent_id)?;
        let child_directory = sessions.join(child_id);
        if fs::symlink_metadata(&child_directory).is_ok() {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                "native fork destination already exists",
            ));
        }
        let prefix = &self.events[..boundary];
        let mut metadata = Map::new();
        for event in prefix.iter().filter(|event| event.kind == "meta") {
            metadata.extend(event.payload.clone());
        }
        // A branch inherits the route, never a retired account fingerprint.
        metadata.remove("connection_identity");
        let parent_cwd = metadata
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                // A zero-event fork has no metadata in its selected prefix.
                // Retain only the parent's required workspace identity, not
                // model or other later metadata, so the child remains valid.
                self.events
                    .iter()
                    .find(|event| event.kind == "meta")
                    .and_then(|event| event.payload.get("cwd"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
        metadata.insert("parent".into(), Value::String(parent_id.into()));
        if let Some(cwd) = &parent_cwd {
            metadata.insert("cwd".into(), Value::String(cwd.clone()));
        }
        metadata.insert(
            "fork_boundary_event_id".into(),
            prefix
                .last()
                .map_or(Value::Null, |event| Value::String(event.event_id.clone())),
        );
        let mut inherited = prefix
            .iter()
            .filter(|event| {
                !matches!(
                    event.kind.as_str(),
                    "meta"
                        | "mount"
                        | "steer"
                        | "subagent_spawn"
                        | "subagent_finish"
                        | "subagent_retry"
                )
            })
            .cloned()
            .collect::<Vec<_>>();
        let positions = inherited
            .iter()
            .enumerate()
            .map(|(index, event)| (event.seq, index as u64 + 1))
            .collect::<HashMap<_, _>>();
        for (index, event) in inherited.iter_mut().enumerate() {
            // Stable IDs alone do not make old positional context/WorkState
            // fields safe after excluded records are removed. Until each
            // schema has an explicit remapper, refuse before creating a child
            // rather than resolve a historical pointer to a different event.
            if positions.iter().any(|(old, new)| old != new)
                && matches!(
                    event.kind.as_str(),
                    "task"
                        | "attempt"
                        | "hypothesis"
                        | "decision"
                        | "note"
                        | "held"
                        | "wstate"
                        | "episode"
                        | "compact"
                )
                && has_branch_position(&Value::Object(event.payload.clone()))
            {
                return Err(io::Error::new(ErrorKind::Unsupported,"native fork requires an explicit positional WorkState/context remapper for this event"));
            }
            for key in ["action_id", "receipt_id"] {
                if let Some(Value::String(reference)) = event.payload.get_mut(key) {
                    if let Some(position) = reference
                        .strip_prefix("ev:")
                        .and_then(|position| position.parse::<u64>().ok())
                    {
                        let new = positions.get(&position).ok_or_else(|| {
                            io::Error::new(
                                ErrorKind::InvalidData,
                                "native fork receipt references an excluded event",
                            )
                        })?;
                        *reference = format!("ev:{new}");
                    }
                }
            }
            event.seq = index as u64 + 1;
        }
        let mut encoded = Vec::new();
        let first = NativeEvent {
            schema: SCHEMA.into(),
            seq: 0,
            event_id: format!("ev_{}", Uuid::new_v4().simple()),
            ts: unix_seconds(),
            kind: "meta".into(),
            payload: metadata,
            legacy: None,
            extra: Map::new(),
        };
        serde_json::to_writer(&mut encoded, &first).map_err(json_error)?;
        encoded.push(b'\n');
        let mut open_turn = false;
        for event in &inherited {
            match event.kind.as_str() {
                "user" => open_turn = true,
                "turn_start" if event.payload.contains_key("continued_from_turn") => {
                    open_turn = true
                }
                "turn_end" => open_turn = false,
                _ => {}
            }
            serde_json::to_writer(&mut encoded, event).map_err(json_error)?;
            encoded.push(b'\n');
        }
        if open_turn {
            let terminal = NativeEvent {
                schema: SCHEMA.into(),
                seq: inherited.len() as u64 + 1,
                event_id: format!("ev_{}", Uuid::new_v4().simple()),
                ts: unix_seconds(),
                kind: "turn_end".into(),
                payload: Map::from_iter([("reason".into(), Value::String("fork".into()))]),
                legacy: None,
                extra: Map::new(),
            };
            serde_json::to_writer(&mut encoded, &terminal).map_err(json_error)?;
            encoded.push(b'\n');
        }
        let cwd = parent_cwd.ok_or_else(|| {
            io::Error::new(
                ErrorKind::InvalidData,
                "native fork parent metadata has no cwd",
            )
        })?;
        if cwd.trim().is_empty() || !Path::new(&cwd).is_absolute() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "native fork parent cwd must be absolute",
            ));
        }
        for event in &inherited {
            if event.kind == "user"
                && event
                    .payload
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(is_trivial_native_prompt)
            {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "native fork refuses a prompt classified as temporary/test-only",
                ));
            }
        }
        create_private_directory(&child_directory)?;
        atomic_bytes(&child_directory.join("events.jsonl"), &encoded)?;
        sync_parent(&child_directory)?;
        Self::open(child_directory.join("events.jsonl"))
    }

    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    fn require_no_restore_intent(&self) -> io::Result<()> {
        let intent = self
            .path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(".restore-intent.json");
        #[cfg(all(test, target_os = "linux"))]
        w176_fixture::observe_intent_read(&intent)?;
        match fs::symlink_metadata(intent) {
            Ok(_) => Err(io::Error::new(
                ErrorKind::WouldBlock,
                "native session has a pending restore intent; explicit recovery is required",
            )),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub fn refresh(&mut self) -> io::Result<()> {
        let mut file = open_native_regular(&self.path, OpenOptions::new().read(true))?;
        let current = NativeFileSignature::from_file(&file)?;
        if self.signature == Some(current) {
            return Ok(());
        }
        let incremental = self
            .signature
            .is_some_and(|previous| previous.same_file(current))
            && current.len > self.disk_bytes
            && self.prefix_terminated;
        if !incremental {
            return self.reload_from(&mut file, current);
        }

        // Prefix hashing detects in-place edits even when a file also grows.
        // We stream old bytes (bounded memory), but parse only the new suffix.
        let mut prefix = Sha256::new();
        let mut remaining = self.valid_bytes;
        let mut buffer = [0_u8; 8192];
        while remaining > 0 {
            let size = remaining.min(buffer.len() as u64) as usize;
            file.read_exact(&mut buffer[..size])?;
            prefix.update(&buffer[..size]);
            remaining -= size as u64;
        }
        if prefix.clone().finalize() != self.prefix_hash.clone().finalize() {
            file.seek(SeekFrom::Start(0))?;
            return self.reload_from(&mut file, current);
        }
        let mut tail = Vec::new();
        (&mut file)
            .take(current.len - self.valid_bytes)
            .read_to_end(&mut tail)?;
        ensure_native_snapshot(&file, current, self.valid_bytes + tail.len() as u64)?;
        let mut ids = HashSet::new();
        let (events, warnings, valid) =
            parse_native_records(&tail, self.events.len() as u64, &mut ids)?;
        if ids.iter().any(|id| self.ids.contains(id)) {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "native append duplicates an existing event_id",
            ));
        }
        prefix.update(&tail[..valid]);
        #[cfg(test)]
        {
            self.parsed_records += events.len();
        }
        self.events.extend(events);
        self.ids.extend(ids);
        self.valid_bytes += valid as u64;
        self.disk_bytes = current.len;
        self.signature = Some(current);
        self.prefix_hash = prefix;
        self.prefix_terminated = self.valid_bytes == 0 || valid == 0 || tail[valid - 1] == b'\n';
        self.warnings = warnings;
        Ok(())
    }

    fn empty(path: PathBuf) -> Self {
        let lock_path = path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(".native-journal.lock");
        Self {
            path,
            lock_path,
            events: Vec::new(),
            valid_bytes: 0,
            disk_bytes: 0,
            warnings: Vec::new(),
            signature: None,
            ids: HashSet::new(),
            prefix_hash: Sha256::new(),
            prefix_terminated: true,
            #[cfg(test)]
            parsed_records: 0,
        }
    }

    fn reload_full(&mut self) -> io::Result<()> {
        let mut file = open_native_regular(&self.path, OpenOptions::new().read(true))?;
        let signature = NativeFileSignature::from_file(&file)?;
        self.reload_from(&mut file, signature)
    }

    fn reload_from(&mut self, file: &mut File, signature: NativeFileSignature) -> io::Result<()> {
        let mut raw = Vec::new();
        (&mut *file).take(signature.len).read_to_end(&mut raw)?;
        ensure_native_snapshot(file, signature, raw.len() as u64)?;
        let mut ids = HashSet::new();
        let (events, warnings, valid) = parse_native_records(&raw, 0, &mut ids)?;
        #[cfg(test)]
        {
            self.parsed_records += events.len();
        }
        self.valid_bytes = valid as u64;
        self.disk_bytes = raw.len() as u64;
        self.prefix_hash = Sha256::new();
        self.prefix_hash.update(&raw[..valid]);
        self.prefix_terminated = valid == 0 || raw[valid - 1] == b'\n';
        self.signature = Some(signature);
        self.ids = ids;
        self.events = events;
        self.warnings = warnings;
        Ok(())
    }

    fn repair_torn_tail(&mut self) -> io::Result<()> {
        let mut file = open_native_regular(&self.path, OpenOptions::new().read(true))?;
        let signature = NativeFileSignature::from_file(&file)?;
        if Some(signature) != self.signature {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "native journal changed before tail repair",
            ));
        }
        let mut raw = Vec::new();
        file.read_to_end(&mut raw)?;
        ensure_native_snapshot(&file, signature, raw.len() as u64)?;
        if self.valid_bytes >= raw.len() as u64 {
            return Ok(());
        }
        let parent = self.path.parent().unwrap_or_else(|| Path::new("."));
        atomic_bytes(
            &parent.join(format!("torn-native-{}.bin", unix_nanos())),
            &raw[self.valid_bytes as usize..],
        )?;
        atomic_bytes(&self.path, &raw[..self.valid_bytes as usize])?;
        self.disk_bytes = self.valid_bytes;
        self.signature = Some(NativeFileSignature::from_file(&open_native_regular(
            &self.path,
            OpenOptions::new().read(true),
        )?)?);
        Ok(())
    }
}

fn parse_native_records(
    raw: &[u8],
    start: u64,
    ids: &mut HashSet<String>,
) -> io::Result<(Vec<NativeEvent>, Vec<String>, usize)> {
    let mut events = Vec::new();
    let mut warnings = Vec::new();
    let mut valid = 0;
    for (index, line) in raw.split_inclusive(|byte| *byte == b'\n').enumerate() {
        let bytes = line.strip_suffix(b"\n").unwrap_or(line);
        let value: Value = match serde_json::from_slice(bytes) {
            Ok(value) => value,
            Err(error) if !line.ends_with(b"\n") => {
                warnings.push(format!(
                    "torn final native journal line; preserved before next append: {error}"
                ));
                break;
            }
            Err(error) => {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    format!("native event line {}: {error}", start + index as u64 + 1),
                ))
            }
        };
        let event: NativeEvent = serde_json::from_value(value).map_err(json_error)?;
        validate_native_event(&event, start + events.len() as u64, ids)?;
        events.push(event);
        valid += line.len();
    }
    Ok((events, warnings, valid))
}

fn ensure_native_snapshot(
    file: &File,
    signature: NativeFileSignature,
    bytes: u64,
) -> io::Result<()> {
    if bytes != signature.len || NativeFileSignature::from_file(file)? != signature {
        return Err(io::Error::new(
            ErrorKind::WouldBlock,
            "native journal changed while being read; retry refresh",
        ));
    }
    Ok(())
}

fn open_native_regular(path: &Path, options: &mut OpenOptions) -> io::Result<File> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "native journal/lock is not a regular file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "native journal/lock is not a regular file",
        ));
    }
    Ok(file)
}

fn native_process_lock(path: &Path) -> io::Result<Arc<Mutex<()>>> {
    type LockRegistry = Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>;
    static LOCKS: OnceLock<LockRegistry> = OnceLock::new();
    let key = native_lock_key(path)?;
    let mut locks = LOCKS
        .get_or_init(Mutex::default)
        .lock()
        .map_err(|_| io::Error::other("native lock registry is poisoned"))?;
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
        return Ok(lock);
    }
    let lock = Arc::new(Mutex::new(()));
    locks.insert(key, Arc::downgrade(&lock));
    Ok(lock)
}

fn native_lock_key(path: &Path) -> io::Result<PathBuf> {
    Ok(
        fs::canonicalize(path.parent().unwrap_or_else(|| Path::new(".")))?.join(
            path.file_name().ok_or_else(|| {
                io::Error::new(ErrorKind::InvalidInput, "native lock needs a filename")
            })?,
        ),
    )
}

fn native_turn_leases() -> &'static Mutex<HashSet<PathBuf>> {
    static LEASES: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    LEASES.get_or_init(Mutex::default)
}

fn validate_native_event(
    event: &NativeEvent,
    expected_seq: u64,
    ids: &mut HashSet<String>,
) -> io::Result<()> {
    if event.schema != SCHEMA {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("unsupported native journal schema: {}", event.schema),
        ));
    }
    if event.seq != expected_seq {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!(
                "native event sequence {} expected {expected_seq}",
                event.seq
            ),
        ));
    }
    if event.event_id.is_empty() || !ids.insert(event.event_id.clone()) {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "native event has an empty or duplicate event_id",
        ));
    }
    if event.kind.is_empty() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "native event kind is empty",
        ));
    }
    Ok(())
}

fn validate_native_session_id(id: &str) -> io::Result<()> {
    if id.is_empty()
        || id.len() > 120
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "invalid native session ID",
        ));
    }
    Ok(())
}

fn is_trivial_native_prompt(text: &str) -> bool {
    let normalized = text
        .trim()
        .to_lowercase()
        .trim_end_matches(['!', '.', ',', ' '])
        .to_owned();
    matches!(
        normalized.as_str(),
        "salut"
            | "bonjour"
            | "bonsoir"
            | "coucou"
            | "hello"
            | "hi"
            | "hey"
            | "yo"
            | "merci"
            | "thanks"
            | "ok"
            | "okay"
            | "oui"
            | "non"
            | "yes"
            | "no"
            | "ça va"
            | "ca va"
            | "cv"
            | "go"
            | "test"
            | "slt"
            | "bjr"
            | "bsr"
    ) || (normalized.len() <= 20
        && ["salut", "bonjour", "bonsoir", "hello", "hi ", "hey "]
            .iter()
            .any(|prefix| normalized.starts_with(prefix)))
}

fn has_branch_position(value: &Value) -> bool {
    match value {
        Value::Object(fields) => fields.iter().any(|(key, value)| {
            matches!(
                key.as_str(),
                "ev" | "event"
                    | "first_ev"
                    | "last_ev"
                    | "updated_ev"
                    | "event_n"
                    | "watermark"
                    | "upto_n"
                    | "start"
                    | "end"
            ) && value.is_number()
                || has_branch_position(value)
        }),
        Value::Array(values) => values.iter().any(has_branch_position),
        _ => false,
    }
}

/// Inspect a Python-era journal without writing anything.
pub fn inspect_legacy(source: impl AsRef<Path>) -> io::Result<InspectReport> {
    let source = source.as_ref();
    let raw = fs::read(source)?;
    let (events, warnings) = converted_events(&raw)?;
    let mut report = InspectReport {
        event_count: events.len(),
        warnings,
        ..InspectReport::default()
    };
    for event in events {
        if !known_legacy_kind(&event.kind) && !report.unknown_kinds.contains(&event.kind) {
            report.unknown_kinds.push(event.kind);
        }
        find_artifact_references(
            &Value::Object(event.payload),
            source.parent().unwrap_or_else(|| Path::new(".")),
            &mut report.missing_artifacts,
        );
    }
    Ok(report)
}

/// Root preflight for one-time conversion. It does not create locks, staging
/// directories, manifests, or user-state files. Existing turn locks are probed
/// read-only for the duration of the inventory.
pub fn inspect_legacy_root(source: impl AsRef<Path>) -> io::Result<RootInspection> {
    let source = fs::canonicalize(source)?;
    let _guards = source_turn_guards(&source)?;
    let fingerprint = source_tree_sha256(&source)?;
    let mut files = Vec::new();
    collect_source_files(&source, &mut files)?;
    let mut file_count = 0;
    let mut file_bytes = 0;
    let mut databases = Vec::new();
    for path in files {
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.is_file() {
            file_count += 1;
            file_bytes += metadata.len();
            if matches!(
                path.extension().and_then(|value| value.to_str()),
                Some("sqlite" | "sqlite3" | "db")
            ) {
                databases.push(inspect_database(&source, &path));
            }
        }
    }
    let mut sessions = Vec::new();
    let mut source_layout_warnings = Vec::new();
    if fs::symlink_metadata(source.join("MIGRATION.json")).is_ok() {
        source_layout_warnings.push(
            "source already contains root migration evidence; review before conversion".into(),
        );
    }
    let directory = source.join("sessions");
    if directory.is_dir() {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let id = entry.file_name().to_string_lossy().into_owned();
            if id.is_empty()
                || id.len() > 120
                || !id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            {
                source_layout_warnings.push(format!("invalid session directory name: {id}"));
                continue;
            }
            let journal = entry.path().join("events.jsonl");
            let metadata = match fs::symlink_metadata(&journal) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    source_layout_warnings.push(format!("session {id} has no journal; preserve as an artifact, not a resumable session"));
                    continue;
                }
                Err(error) => return Err(error),
            };
            if metadata.file_type().is_symlink() {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "root preflight refuses symlink journals",
                ));
            }
            let (report, journal_error) = match inspect_legacy(&journal) {
                Ok(report) => (report, None),
                Err(error) => (
                    InspectReport::default(),
                    Some(format!("journal inspection failed: {error}")),
                ),
            };
            sessions.push(RootSessionInspection {
                session_id: id,
                event_count: report.event_count,
                unknown_kinds: report.unknown_kinds,
                warnings: report.warnings,
                missing_artifacts: report.missing_artifacts,
                checkpoints: audit_checkpoints(&entry.path())?,
                pending_restore: entry.path().join(".restore-intent.json").try_exists()?,
                journal_valid: journal_error.is_none(),
                journal_error,
            });
        }
    }
    sessions.sort_by(|a, b| a.session_id.cmp(&b.session_id));
    databases.sort_by(|a, b| a.path.cmp(&b.path));
    source_layout_warnings.sort();
    let conversion_preflight_passed = source_layout_warnings.is_empty()
        && databases.iter().all(|database| database.integrity_ok)
        && sessions.iter().all(|session| {
            session.journal_valid
                && !session.pending_restore
                && session.missing_artifacts.is_empty()
                && session
                    .checkpoints
                    .iter()
                    .all(|checkpoint| checkpoint.snapshot_complete)
        });
    if source_tree_sha256(&source)? != fingerprint {
        return Err(io::Error::new(
            ErrorKind::WouldBlock,
            "source changed during root preflight",
        ));
    }
    Ok(RootInspection {
        schema: "kepik.rust.root-inspection/1".into(),
        source: source.to_string_lossy().into_owned(),
        source_tree_sha256: fingerprint,
        session_count: sessions.len(),
        file_count,
        file_bytes,
        sessions,
        databases,
        source_layout_warnings,
        state_mutated: false,
        runtime_ready: false,
        conversion_preflight_passed,
    })
}

fn audit_checkpoints(session: &Path) -> io::Result<Vec<CheckpointAudit>> {
    let directory = session.join("ckpt");
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    if fs::symlink_metadata(&directory)?.file_type().is_symlink() {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "checkpoint directory must not be a symlink",
        ));
    }
    let mut audits = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name
            .strip_prefix('c')
            .and_then(|id| id.parse::<u64>().ok())
            .is_none()
        {
            continue;
        }
        let mut audit = CheckpointAudit {
            checkpoint_id: name.clone(),
            event_n: None,
            inactive: false,
            file_count: 0,
            missing_target_count: 0,
            missing_blobs: Vec::new(),
            invalid_entries: Vec::new(),
            snapshot_complete: false,
        };
        if !entry.file_type()?.is_dir() {
            audit
                .invalid_entries
                .push("checkpoint is not a regular directory".into());
            audits.push(audit);
            continue;
        }
        let manifest_path = entry.path().join("manifest.json");
        let manifest = match read_checkpoint_manifest(&manifest_path) {
            Ok(value) => value,
            Err(error) => {
                audit
                    .invalid_entries
                    .push(format!("manifest could not be read: {error}"));
                audits.push(audit);
                continue;
            }
        };
        audit = audit_checkpoint_manifest(&entry.path(), &manifest)?;
        audit.checkpoint_id = name;
        audits.push(audit);
    }
    audits.sort_by_key(|audit| audit.checkpoint_id[1..].parse::<u64>().unwrap());
    Ok(audits)
}

fn read_checkpoint_manifest(path: &Path) -> io::Result<Value> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "manifest is not a regular file",
        ));
    }
    serde_json::from_slice(&fs::read(path)?).map_err(json_error)
}

fn audit_checkpoint_manifest(directory: &Path, manifest: &Value) -> io::Result<CheckpointAudit> {
    let mut audit = CheckpointAudit {
        checkpoint_id: String::new(),
        event_n: manifest.get("event_n").and_then(Value::as_u64),
        inactive: manifest
            .get("inactive")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        file_count: 0,
        missing_target_count: 0,
        missing_blobs: Vec::new(),
        invalid_entries: Vec::new(),
        snapshot_complete: false,
    };
    if audit.event_n.is_none() {
        audit
            .invalid_entries
            .push("missing or invalid event_n".into());
    }
    if manifest
        .get("inactive")
        .is_some_and(|value| !value.is_boolean())
    {
        audit
            .invalid_entries
            .push("inactive flag must be boolean".into());
    }
    for key in ["blobs", "modes"] {
        if manifest.get(key).is_some_and(|value| !value.is_object()) {
            audit
                .invalid_entries
                .push(format!("{key} must be an object"));
        }
    }
    let mut targets = HashSet::new();
    for key in ["files", "missing"] {
        if let Some(entries) = manifest.get(key).and_then(Value::as_array) {
            for entry in entries {
                match entry.as_str() {
                    Some(path)
                        if Path::new(path).is_absolute()
                            && !Path::new(path).components().any(|component| {
                                matches!(component, std::path::Component::ParentDir)
                            }) =>
                    {
                        if !targets.insert(path) {
                            audit.invalid_entries.push(format!(
                                "duplicate or conflicting checkpoint target: {path}"
                            ));
                        }
                    }
                    _ => audit
                        .invalid_entries
                        .push("checkpoint targets must be absolute paths without traversal".into()),
                }
            }
        }
    }
    let Some(files) = manifest.get("files").and_then(Value::as_array) else {
        audit.invalid_entries.push("files must be an array".into());
        return Ok(audit);
    };
    audit.file_count = files.len();
    if let Some(missing) = manifest.get("missing") {
        if let Some(missing) = missing.as_array() {
            audit.missing_target_count = missing.len();
        } else {
            audit
                .invalid_entries
                .push("missing targets must be an array".into());
        }
    }
    for file in files {
        let Some(path) = file.as_str() else {
            audit
                .invalid_entries
                .push("checkpoint file path is not text".into());
            continue;
        };
        if manifest
            .get("modes")
            .and_then(|modes| modes.get(path))
            .is_some_and(|mode| mode.as_u64().is_none_or(|value| value > u32::MAX as u64))
        {
            audit
                .invalid_entries
                .push(format!("invalid snapshot mode: {path}"));
        }
        if manifest
            .get("blobs")
            .and_then(|blobs| blobs.get(path))
            .is_some_and(|blob| !blob.is_string())
        {
            audit
                .invalid_entries
                .push(format!("invalid snapshot blob mapping: {path}"));
            continue;
        }
        let fallback = path.trim_start_matches('/').replace('/', "__");
        let blob = manifest
            .get("blobs")
            .and_then(|blobs| blobs.get(path))
            .and_then(Value::as_str)
            .unwrap_or(&fallback);
        if blob.is_empty()
            || blob.contains('/')
            || blob.contains('\\')
            || matches!(blob, "." | "..")
        {
            audit
                .invalid_entries
                .push(format!("invalid snapshot blob for {path}"));
            continue;
        }
        match fs::symlink_metadata(directory.join(blob)) {
            Ok(metadata) if metadata.is_file() => {
                if manifest.get("schema").and_then(Value::as_str)
                    == Some("kepik.native.checkpoint/1")
                    && sha256_hex(&fs::read(directory.join(blob))?) != blob
                {
                    audit
                        .invalid_entries
                        .push(format!("native snapshot hash differs: {path}"));
                }
            }
            Ok(_) => audit
                .invalid_entries
                .push(format!("snapshot is not a regular file: {path}")),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                audit.missing_blobs.push(path.to_owned())
            }
            Err(error) => return Err(error),
        }
    }
    audit.snapshot_complete = audit.invalid_entries.is_empty() && audit.missing_blobs.is_empty();
    Ok(audit)
}

fn inspect_database(root: &Path, path: &Path) -> DatabaseInspection {
    type SchemaFacts = (i64, Vec<String>, Vec<String>, bool);
    let mut report = DatabaseInspection {
        path: path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .into_owned(),
        role: "unknown_requires_review".into(),
        user_version: None,
        tables: Vec::new(),
        note_columns: Vec::new(),
        integrity_ok: false,
        warning: None,
    };
    let inspect = || -> Result<SchemaFacts, Box<dyn std::error::Error>> {
        let mut header = [0_u8; 16];
        File::open(path)?.read_exact(&mut header)?;
        if &header != b"SQLite format 3\0" {
            return Err("not a SQLite 3 database".into());
        }
        // immutable+read-only avoids journal recovery, WAL/SHM creation, schema
        // updates, and incidental access writes in the original root. Preflight
        // separately refuses uncheckpointed WAL before reaching this reader.
        let uri = format!(
            "file:{}?mode=ro&immutable=1",
            urlencoding::encode(&path.to_string_lossy())
        );
        let conn = rusqlite::Connection::open_with_flags(
            uri,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                | rusqlite::OpenFlags::SQLITE_OPEN_URI
                | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let version = conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))?;
        let tables = conn
            .prepare("SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name")?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        let columns = if tables.iter().any(|name| name == "notes") {
            conn.prepare("PRAGMA table_info(notes)")?
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<Result<Vec<_>, _>>()?
        } else {
            Vec::new()
        };
        let check = conn.query_row("PRAGMA quick_check(1)", [], |row| row.get::<_, String>(0))?;
        Ok((version, tables, columns, check == "ok"))
    };
    match inspect() {
        Ok((version, tables, columns, integrity_ok)) => {
            report.user_version = Some(version);
            report.tables = tables;
            report.note_columns = columns;
            report.integrity_ok = integrity_ok;
            let has_columns = |names: &[&str]| {
                names
                    .iter()
                    .all(|name| report.note_columns.iter().any(|column| column == name))
            };
            report.role = if report.tables.iter().any(|name| name == "tasks")
                && report.tables.iter().any(|name| name == "attempts")
            {
                "workstate_projection_rebuild_from_events".into()
            } else if has_columns(&["id", "topic", "text", "source", "created", "status"]) {
                "project_memory_requires_native_reader".into()
            } else if has_columns(&["id", "title", "content", "created_at"]) {
                "prototype_memory_requires_explicit_mapping".into()
            } else {
                "unknown_requires_review".into()
            };
            if !integrity_ok {
                report.warning =
                    Some("SQLite integrity check failed; preserve source for recovery".into());
            }
        }
        Err(error) => {
            report.warning = Some(format!(
                "database schema could not be inspected read-only: {error}"
            ))
        }
    }
    report
}

/// Only explicitly structured artifact pointers are inspected; arbitrary
/// strings, prose and tool workspace paths are not rewritten or interpreted.
fn find_artifact_references(value: &Value, session: &Path, missing: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                if matches!(
                    key.as_str(),
                    "source" | "content_ref" | "report_path" | "report"
                ) {
                    if let Some(text) = value
                        .as_str()
                        .filter(|text| !text.is_empty() && !text.contains("://"))
                    {
                        let path = Path::new(text);
                        // These fields sometimes contain human summaries.
                        // Treat them as artifact pointers only for known
                        // session artifact paths, never arbitrary prose.
                        let artifact = text.replace('\\', "/");
                        if artifact.contains("/scratch/")
                            || artifact.starts_with("scratch/")
                            || artifact.contains("/ckpt/")
                            || artifact.starts_with("ckpt/")
                        {
                            let resolved = if path.is_absolute() {
                                path.to_path_buf()
                            } else {
                                session.join(path)
                            };
                            if !resolved.is_file() && !missing.contains(&text.to_owned()) {
                                missing.push(text.to_owned());
                            }
                        }
                    }
                }
                find_artifact_references(value, session, missing);
            }
        }
        Value::Array(items) => {
            for item in items {
                find_artifact_references(item, session, missing);
            }
        }
        _ => {}
    }
}

// Canonical conversion roots can have a verbatim prefix while journal paths
// use ordinary drive spelling. Only remove it after the native round trip.
fn imported_path(text: &str) -> &Path {
    let path = Path::new(text);
    #[cfg(windows)]
    if let Some(local) = text.strip_prefix(r"\\?\") {
        if normalize_native_target(path).is_ok() {
            return Path::new(local);
        }
    }
    path
}

fn validate_import_suffix(relative: &Path) -> io::Result<()> {
    if relative
        .components()
        .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "import path must be relative without traversal",
        ));
    }
    #[cfg(windows)]
    if !relative.as_os_str().is_empty() {
        crate::tools::fs::windows_containment::validate_windows_relative_path(
            &relative.to_string_lossy(),
        )?;
    }
    Ok(())
}

fn remap_artifact_fields(
    fields: &mut Map<String, Value>,
    mapping: &ArtifactPathMapping,
) -> io::Result<()> {
    let source_root = imported_path(&mapping.source_root);
    let destination_root = imported_path(&mapping.destination_root);
    if !source_root.is_absolute() || !destination_root.is_absolute() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "artifact mapping roots must be absolute",
        ));
    }
    for (key, value) in fields {
        // Tool arguments and original event provenance are executable/historical
        // facts, not artifacts. Do not recursively rewrite arbitrary objects.
        if matches!(
            key.as_str(),
            "source" | "content_ref" | "report_path" | "report"
        ) {
            if let Some(text) = value.as_str() {
                let path = imported_path(text);
                if let Ok(relative) = path.strip_prefix(source_root) {
                    validate_import_suffix(relative)?;
                    let components = relative.components().collect::<Vec<_>>();
                    let session_artifact = components.len() >= 4
                        && components[0].as_os_str() == "sessions"
                        && matches!(
                            components[2].as_os_str().to_str(),
                            Some("scratch" | "ckpt" | "restore-backups")
                        );
                    if path.is_absolute() && session_artifact {
                        *value = Value::String(
                            destination_root
                                .join(relative)
                                .to_string_lossy()
                                .into_owned(),
                        );
                    }
                }
            }
        } else if matches!(
            key.as_str(),
            "meta" | "payload" | "items" | "held" | "media"
        ) {
            remap_artifact_container(value, mapping, key == "media")?;
        }
    }
    Ok(())
}

fn remap_native_event(event: &mut NativeEvent, mapping: &ArtifactPathMapping) -> io::Result<()> {
    remap_artifact_fields(&mut event.payload, mapping)?;
    if event.kind == "meta" {
        if let Some(cwd) = event.payload.get_mut("cwd") {
            if let Some(path) = cwd.as_str() {
                *cwd = Value::String(mapped_root_path(path, mapping)?);
            }
        }
    }
    Ok(())
}

/// Match the Python namespace only during import. The converted manifest keeps
/// explicit project->database mappings, so the runtime need not guess an old
/// location or call Python after a project root moves.
fn imported_project_slug(cwd: &str) -> String {
    use sha1::{Digest, Sha1};
    #[cfg(windows)]
    let cwd = if Path::new(cwd).is_absolute() {
        cwd.replace('/', "\\").to_lowercase()
    } else {
        cwd.to_owned()
    };
    #[cfg(not(windows))]
    let cwd = cwd.to_owned();
    let basename = Path::new(&cwd)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("root");
    let mut name = String::new();
    let mut separator = false;
    for ch in basename.chars() {
        if ch.is_alphanumeric() || matches!(ch, '_' | '.' | '-') {
            name.push(ch);
            separator = false;
        } else if !separator {
            name.push('-');
            separator = true;
        }
    }
    let name = name.chars().take(32).collect::<String>();
    let name = if name.is_empty() { "root" } else { &name };
    let digest = format!("{:x}", Sha1::digest(cwd.as_bytes()));
    format!("{name}-{}", &digest[..6])
}

fn project_memory_mappings(
    staging: &Path,
    source: &Path,
    destination: &Path,
    databases: &[DatabaseInspection],
) -> io::Result<Vec<ProjectMemoryMapping>> {
    let mut records = Vec::new();
    let sessions = staging.join("sessions");
    if !sessions.is_dir() {
        return Ok(records);
    }
    let mapping = ArtifactPathMapping {
        source_root: source.to_string_lossy().into_owned(),
        destination_root: destination.to_string_lossy().into_owned(),
    };
    for entry in fs::read_dir(sessions)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() || !entry.path().join("migration-source.jsonl").is_file() {
            continue;
        }
        let (events, _) =
            converted_events(&fs::read(entry.path().join("migration-source.jsonl"))?)?;
        for event in events {
            if event.kind != "meta" {
                continue;
            }
            let Some(cwd) = event.payload.get("cwd").and_then(Value::as_str) else {
                continue;
            };
            if !Path::new(cwd).is_absolute() && !cwd.starts_with('/') {
                continue;
            }
            let native_project_root = mapped_root_path(cwd, &mapping)?;
            let database_path = Path::new("memory")
                .join(imported_project_slug(cwd))
                .join("memory.sqlite3")
                .to_string_lossy()
                .into_owned();
            if databases.iter().any(|database| {
                database.path == database_path
                    && database.role == "project_memory_requires_native_reader"
            }) {
                let record = ProjectMemoryMapping {
                    source_project_root: cwd.into(),
                    native_project_root,
                    database_path,
                };
                if !records.contains(&record) {
                    records.push(record);
                }
            }
        }
    }
    records.sort_by(|a, b| {
        a.native_project_root
            .cmp(&b.native_project_root)
            .then(a.database_path.cmp(&b.database_path))
    });
    Ok(records)
}

fn remap_artifact_container(
    value: &mut Value,
    mapping: &ArtifactPathMapping,
    media: bool,
) -> io::Result<()> {
    match value {
        Value::Object(fields) => {
            if media {
                // Image payloads may carry a diagnostic `path` alongside their
                // inline bytes. Scope path remapping to this media container.
                if let Some(path) = fields.get("path").cloned() {
                    let mut pointer = Map::from_iter([("content_ref".into(), path)]);
                    remap_artifact_fields(&mut pointer, mapping)?;
                    fields.insert("path".into(), pointer.remove("content_ref").unwrap());
                }
            }
            remap_artifact_fields(fields, mapping)
        }
        Value::Array(items) => {
            for item in items {
                remap_artifact_container(item, mapping, media)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Pure, deterministic one-way mapping shared by inspect/import/verification.
/// Only an invalid JSON suffix without LF is recoverable. Empty/invalid
/// terminated records and semantic errors are never silently skipped.
fn converted_events(raw: &[u8]) -> io::Result<(Vec<NativeEvent>, Vec<MigrationWarning>)> {
    let source_sha256 = sha256_hex(raw);
    let mut events = Vec::new();
    let mut warnings = Vec::new();
    for (index, line) in raw.split_inclusive(|byte| *byte == b'\n').enumerate() {
        let complete = line.ends_with(b"\n");
        let bytes = line.strip_suffix(b"\n").unwrap_or(line);
        let value: Value = match serde_json::from_slice(bytes) {
            Ok(value) => value,
            Err(error) if !complete => {
                warnings.push(MigrationWarning {
                    source_line: index as u64 + 1,
                    kind: "torn_final_line".into(),
                    message: error.to_string(),
                });
                break;
            }
            Err(error) => {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    format!("source event line {}: {error}", index + 1),
                ));
            }
        };
        let Value::Object(mut fields) = value else {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "source event is not an object",
            ));
        };
        let original = Value::Object(fields.clone());
        let (kind, ts) = if fields.contains_key("kind") {
            let kind = fields
                .remove("kind")
                .and_then(|value| value.as_str().map(str::to_owned))
                .filter(|kind| !kind.trim().is_empty())
                .ok_or_else(|| {
                    io::Error::new(ErrorKind::InvalidData, "source event has no non-empty kind")
                })?;
            let ts = fields
                .remove("ts")
                .and_then(|value| value.as_f64())
                .unwrap_or(0.0);
            fields.remove("n");
            (kind, ts)
        } else {
            let event_type = fields
                .get("event_type")
                .and_then(Value::as_str)
                .filter(|kind| !kind.is_empty())
                .ok_or_else(|| {
                    io::Error::new(
                        ErrorKind::InvalidData,
                        "source event has no kind or recognized prototype envelope",
                    )
                })?;
            let kind = match event_type {
                "user_prompt" => "user".to_owned(),
                "assistant_turn" => "assistant".to_owned(),
                other => format!("legacy:{other}"),
            };
            warnings.push(MigrationWarning {
                source_line: index as u64 + 1,
                kind: "legacy_rust_envelope".into(),
                message: format!("converted prototype event_type={event_type}"),
            });
            let ts = original
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(parse_rfc3339_seconds)
                .unwrap_or(0.0);
            fields = match fields.remove("data").unwrap_or(Value::Null) {
                Value::Object(data) => data,
                value => Map::from_iter([("data".into(), value)]),
            };
            (kind, ts)
        };
        let seq = events.len() as u64;
        events.push(NativeEvent {
            schema: SCHEMA.into(),
            seq,
            event_id: deterministic_event_id(&source_sha256, seq),
            ts,
            kind,
            payload: fields,
            legacy: Some(original),
            extra: Map::new(),
        });
    }
    Ok((events, warnings))
}

/// Convert one legacy `events.jsonl` to a staged Rust-native journal.
///
/// This function never replaces the source. The caller decides whether and
/// when to adopt the staged directory after validation. An active source turn
/// lease refuses conversion so a busy journal cannot be frozen mid-effect.
pub fn import_legacy(
    source: impl AsRef<Path>,
    destination: impl AsRef<Path>,
) -> io::Result<MigrationManifest> {
    let source = source.as_ref();
    let _source_turn_guard = source_journal_turn_guard(source)?;
    import_with_artifact_mapping(source, destination.as_ref(), None)
}

/// Pure conversion plan: the exact bytes and manifest fields the apply phase
/// will write, computed without any filesystem mutation. `created_at` is left
/// unset (assigned at apply time); every other field — including the exact
/// native journal hash — is deterministic for identical source bytes.
struct LegacyImportPlan {
    manifest: MigrationManifest,
    encoded_events: Vec<u8>,
    source_bytes: Vec<u8>,
}

fn plan_import(
    source: &Path,
    destination: &Path,
    mapping: Option<ArtifactPathMapping>,
) -> io::Result<LegacyImportPlan> {
    if fs::symlink_metadata(destination).is_ok() {
        return Err(io::Error::new(
            ErrorKind::AlreadyExists,
            "migration destination exists",
        ));
    }
    let raw = fs::read(source)?;
    let source_sha256 = sha256_hex(&raw);
    // Validate all input before reserving or writing any destination state.
    let (mut events, warnings) = converted_events(&raw)?;
    if let Some(mapping) = &mapping {
        for event in &mut events {
            remap_native_event(event, mapping)?;
        }
    }
    let staged = destination.with_extension("staging");
    if staged.exists() {
        return Err(io::Error::new(
            ErrorKind::AlreadyExists,
            "migration staging directory already exists; preserve it for inspection or choose a new destination",
        ));
    }
    let mut encoded = Vec::new();
    for event in &events {
        serde_json::to_writer(&mut encoded, event).map_err(json_error)?;
        encoded.push(b'\n');
    }
    let manifest = MigrationManifest {
        schema: "kepik.rust.migration/1".into(),
        migration_id: format!("mig_{}", &source_sha256[..24]),
        source: source.to_string_lossy().into_owned(),
        destination: destination.to_string_lossy().into_owned(),
        source_sha256,
        native_sha256: Some(sha256_hex(&encoded)),
        source_backup: Some("migration-source.jsonl".into()),
        artifact_path_mapping: mapping,
        event_count: events.len() as u64,
        warning_count: warnings.len(),
        warnings,
        created_at: None,
    };
    Ok(LegacyImportPlan {
        manifest,
        encoded_events: encoded,
        source_bytes: raw,
    })
}

fn import_with_artifact_mapping(
    source: &Path,
    destination: &Path,
    mapping: Option<ArtifactPathMapping>,
) -> io::Result<MigrationManifest> {
    let plan = plan_import(source, destination, mapping)?;
    let staged = destination.with_extension("staging");
    if let Some(parent) = staged.parent() {
        fs::create_dir_all(parent)?;
    }
    create_private_directory(&staged)?;
    atomic_bytes(&staged.join("events.jsonl"), &plan.encoded_events)?;
    atomic_bytes(&staged.join("migration-source.jsonl"), &plan.source_bytes)?;

    let mut manifest = plan.manifest;
    manifest.created_at = Some(unix_seconds());
    let manifest_path = staged.join("migration.json");
    atomic_json(&manifest_path, &manifest)?;
    sync_parent(&manifest_path)?;
    fs::rename(&staged, destination)?;
    sync_parent(destination)?;
    Ok(manifest)
}

/// Explicitly stage one legacy journal into a quarantined native session.
///
/// Re-running this operation is safe only when the existing staged manifest
/// proves that it came from the identical source bytes; source drift is a
/// deliberate error so an operator has to choose a fresh destination rather
/// than accidentally treating a stale native copy as current state.
pub fn stage_legacy_session(
    source: impl AsRef<Path>,
    destination: impl AsRef<Path>,
) -> io::Result<StagedSession> {
    let source = source.as_ref();
    let destination = destination.as_ref();
    // Reuse and create both require a quiet source; otherwise the staged copy can
    // lag a still-writing journal while verification still looks self-consistent.
    let _source_turn_guard = source_journal_turn_guard(source)?;
    let disposition;
    let manifest = if ensure_staged_destination_directory(destination)? {
        disposition = StageDisposition::Reused;
        staged_manifest_for_reuse(source, destination)?
    } else {
        disposition = StageDisposition::Created;
        import_legacy(source, destination)?
    };
    let verification = verify_native_session(destination)?;
    if !verification.valid {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "staged native session failed verification",
        ));
    }
    Ok(StagedSession {
        disposition,
        manifest,
        verification,
    })
}

/// Prove that an existing staged destination is a real directory, not a
/// symlink or another file type. A symlinked destination would silently
/// redirect every staged write into a directory the caller never named, so
/// reuse and dry-run refuse it instead of trusting `Path::exists`.
fn ensure_staged_destination_directory(destination: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(destination) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(io::Error::new(
            ErrorKind::InvalidData,
            "staged native destination is a symlink; choose a real directory",
        )),
        Ok(metadata) if !metadata.is_dir() => Err(io::Error::new(
            ErrorKind::InvalidData,
            "staged native destination is not a regular directory",
        )),
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Read the recorded manifest of an existing staged destination and prove the
/// legacy source bytes are identical. Shared by stage apply and stage dry-run
/// so the prediction and the apply refusal cannot drift apart.
fn staged_manifest_for_reuse(source: &Path, destination: &Path) -> io::Result<MigrationManifest> {
    ensure_staged_destination_directory(destination)?;
    let manifest_path = destination.join("migration.json");
    let raw = fs::read(&manifest_path).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("native destination exists without a readable migration manifest: {error}"),
        )
    })?;
    let manifest: MigrationManifest = serde_json::from_slice(&raw).map_err(json_error)?;
    let current_sha = sha256_hex(&fs::read(source)?);
    if manifest.source_sha256 != current_sha {
        return Err(io::Error::new(
            ErrorKind::AlreadyExists,
            "legacy source changed since this native staging; choose a new destination",
        ));
    }
    Ok(manifest)
}

/// Read-only conversion prediction. `predicted_manifest` carries every
/// deterministic field the apply phase will record — including the exact
/// native journal hash — except `created_at`, which is assigned at apply
/// time. Refusals surface as the same errors apply would raise. No
/// destination, staging directory, or source lock file is ever created.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MigrationDryRun {
    pub schema: String,
    pub dry_run: bool,
    pub mutation_performed: bool,
    pub mode: String,
    pub destination_exists: bool,
    pub predicted_disposition: StageDisposition,
    pub predicted_manifest: MigrationManifest,
}

/// Dry-run of [`import_legacy`]: predict the exact staged conversion without
/// writing anything. An existing destination is refused exactly as apply
/// would refuse it.
pub fn dry_run_legacy_import(
    source: impl AsRef<Path>,
    destination: impl AsRef<Path>,
) -> io::Result<MigrationDryRun> {
    let source = source.as_ref();
    let destination = destination.as_ref();
    let _source_turn_guard = source_journal_turn_guard(source)?;
    let plan = plan_import(source, destination, None)?;
    Ok(MigrationDryRun {
        schema: "kepik.rust.migration-plan/1".into(),
        dry_run: true,
        mutation_performed: false,
        mode: "import".into(),
        destination_exists: false,
        predicted_disposition: StageDisposition::Created,
        predicted_manifest: plan.manifest,
    })
}

/// Dry-run of [`stage_legacy_session`]: predict create/reuse/refusal without
/// writing anything. A reused destination reports its recorded manifest
/// (including the original `created_at`); source drift is refused exactly as
/// apply would refuse it. Verification runs at apply time, after writes.
pub fn dry_run_legacy_stage(
    source: impl AsRef<Path>,
    destination: impl AsRef<Path>,
) -> io::Result<MigrationDryRun> {
    let source = source.as_ref();
    let destination = destination.as_ref();
    let _source_turn_guard = source_journal_turn_guard(source)?;
    if ensure_staged_destination_directory(destination)? {
        let manifest = staged_manifest_for_reuse(source, destination)?;
        return Ok(MigrationDryRun {
            schema: "kepik.rust.migration-plan/1".into(),
            dry_run: true,
            mutation_performed: false,
            mode: "stage".into(),
            destination_exists: true,
            predicted_disposition: StageDisposition::Reused,
            predicted_manifest: manifest,
        });
    }
    let plan = plan_import(source, destination, None)?;
    Ok(MigrationDryRun {
        schema: "kepik.rust.migration-plan/1".into(),
        dry_run: true,
        mutation_performed: false,
        mode: "stage".into(),
        destination_exists: false,
        predicted_disposition: StageDisposition::Created,
        predicted_manifest: plan.manifest,
    })
}

/// Verify a native session and, when it has a migration manifest, cross-check
/// its immutable legacy source evidence. This is read-only and never repairs or
/// adopts storage for the live daemon.
pub fn verify_native_session(
    destination: impl AsRef<Path>,
) -> io::Result<NativeSessionVerification> {
    let destination = destination.as_ref();
    let journal = NativeJournal::open(destination.join("events.jsonl"))?;
    let mut verification = NativeSessionVerification {
        schema: SCHEMA.into(),
        destination: destination.to_string_lossy().into_owned(),
        event_count: journal.events().len() as u64,
        migration_id: None,
        source: None,
        source_exists: None,
        source_sha256_matches: None,
        event_count_matches: None,
        native_sha256_matches: None,
        source_backup_sha256_matches: None,
        imported_events_match_source: None,
        runtime_ready: false,
        activation_performed: false,
        valid: journal.warnings().is_empty(),
        warnings: journal.warnings().to_vec(),
    };
    let manifest_path = destination.join("migration.json");
    match fs::symlink_metadata(&manifest_path) {
        Ok(metadata) if !metadata.is_file() => {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "migration manifest must be a regular file",
            ))
        }
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {
            verification.valid = false;
            verification.warnings.push(
                "migration manifest is missing; conversion evidence cannot be verified".into(),
            );
            return Ok(verification);
        }
        Err(error) => return Err(error),
    }
    let manifest: MigrationManifest =
        serde_json::from_slice(&fs::read(manifest_path)?).map_err(json_error)?;
    if manifest.schema != "kepik.rust.migration/1" {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "unsupported migration manifest schema",
        ));
    }
    verification.migration_id = Some(manifest.migration_id.clone());
    verification.source = Some(manifest.source.clone());
    verification.event_count_matches = Some(verification.event_count == manifest.event_count);
    let source = Path::new(&manifest.source);
    let source_exists = source.is_file();
    verification.source_exists = Some(source_exists);
    let source_bytes = if source_exists {
        Some(fs::read(source)?)
    } else {
        None
    };
    verification.source_sha256_matches = source_bytes
        .as_ref()
        .map(|bytes| sha256_hex(bytes) == manifest.source_sha256);
    verification.native_sha256_matches = manifest.native_sha256.as_ref().map(|expected| {
        fs::read(destination.join("events.jsonl"))
            .is_ok_and(|bytes| sha256_hex(&bytes) == *expected)
    });
    let backup_bytes = if let Some(backup) = &manifest.source_backup {
        if Path::new(backup).components().count() != 1
            || !matches!(
                Path::new(backup).components().next(),
                Some(std::path::Component::Normal(_))
            )
        {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "invalid source backup path",
            ));
        }
        let path = destination.join(backup);
        let bytes = if fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_file()) {
            fs::read(&path).ok()
        } else {
            None
        };
        verification.source_backup_sha256_matches = Some(
            bytes
                .as_ref()
                .is_some_and(|bytes| sha256_hex(bytes) == manifest.source_sha256),
        );
        bytes
    } else {
        None
    };
    let evidence = backup_bytes
        .as_ref()
        .filter(|_| verification.source_backup_sha256_matches == Some(true))
        .or_else(|| {
            source_bytes
                .as_ref()
                .filter(|_| verification.source_sha256_matches == Some(true))
        });
    verification.imported_events_match_source = evidence.map(|bytes| {
        converted_events(bytes)
            .and_then(|(mut events, warnings)| {
                if let Some(mapping) = &manifest.artifact_path_mapping {
                    for event in &mut events {
                        remap_native_event(event, mapping)?;
                    }
                }
                // Compare the serialized native values, including unknown fields,
                // deterministic IDs, original events and warning provenance.
                let expected: Vec<NativeEvent> =
                    serde_json::from_slice(&serde_json::to_vec(&events).map_err(json_error)?)
                        .map_err(json_error)?;
                Ok(expected == journal.events()
                    && manifest.warning_count == warnings.len()
                    && manifest.warnings == warnings)
            })
            .unwrap_or(false)
    });
    verification.valid = verification.valid
        && verification.event_count_matches == Some(true)
        && verification.source_sha256_matches != Some(false)
        && verification.native_sha256_matches != Some(false)
        && verification.source_backup_sha256_matches != Some(false)
        && verification.imported_events_match_source == Some(true);
    if verification.event_count_matches == Some(false) {
        verification
            .warnings
            .push("native event count differs from migration manifest".into());
    }
    if verification.native_sha256_matches == Some(false) {
        verification
            .warnings
            .push("native journal hash differs from migration manifest".into());
    }
    if verification.source_backup_sha256_matches == Some(false) {
        verification
            .warnings
            .push("immutable migration source backup is missing or changed".into());
    }
    if verification.imported_events_match_source == Some(false) {
        verification
            .warnings
            .push("converted event content differs from source evidence".into());
    }
    if verification.source_exists == Some(false)
        && verification.source_backup_sha256_matches != Some(true)
    {
        verification
            .warnings
            .push("migration source is unavailable for hash verification".into());
    } else if verification.source_sha256_matches == Some(false) {
        verification
            .warnings
            .push("migration source hash differs from manifest".into());
    }
    Ok(verification)
}

/// Migrate the complete personal Kepik root into a new Rust-native root.
///
/// The source is never removed or modified. Existing native destinations are
/// refused. Known runtime locks and settled SQLite sidecars are skipped;
/// nonempty WAL files block conversion because they may contain user data.
/// Databases are copied, not schema-converted, until their port gate is ready.
pub fn migrate_root(
    source: impl AsRef<Path>,
    destination: impl AsRef<Path>,
) -> io::Result<RootMigrationManifest> {
    let source = source.as_ref();
    let destination = destination.as_ref();
    if !source.is_dir() {
        return Err(io::Error::new(
            ErrorKind::NotFound,
            "source Kepik root is not a directory",
        ));
    }
    if fs::symlink_metadata(destination).is_ok() {
        return Err(io::Error::new(
            ErrorKind::AlreadyExists,
            "native Kepik root already exists",
        ));
    }
    let source = &fs::canonicalize(source)?;
    if fs::symlink_metadata(source.join("MIGRATION.json")).is_ok() {
        return Err(io::Error::new(ErrorKind::AlreadyExists,
            "source root contains MIGRATION.json; choose an unconverted source or review the conflicting evidence"));
    }
    let resolved_destination = resolve_new_destination(destination)?;
    if resolved_destination.starts_with(source) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "migration destination must be outside the source root",
        ));
    }
    let source_fingerprint = source_tree_sha256(source)?;
    let _source_turn_guards = source_turn_guards(source)?;
    if source.join("sessions").is_dir() {
        for entry in fs::read_dir(source.join("sessions"))? {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && entry.path().join(".restore-intent.json").try_exists()?
            {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "source has a pending restore intent; settle its recovery before conversion",
                ));
            }
        }
    }

    let staging = destination.with_extension("staging");
    if staging.exists() {
        return Err(io::Error::new(
            ErrorKind::AlreadyExists,
            "root migration staging directory already exists; preserve it for inspection or choose a new destination",
        ));
    }
    if let Some(parent) = staging.parent() {
        fs::create_dir_all(parent)?;
    }
    create_private_directory(&staging)?;

    let mut stats = CopyStats {
        root_mapping: Some(ArtifactPathMapping {
            source_root: source.to_string_lossy().into_owned(),
            destination_root: resolved_destination.to_string_lossy().into_owned(),
        }),
        ..CopyStats::default()
    };
    let mut skipped = Vec::new();
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "sessions" {
            continue;
        }
        copy_entry(
            &entry.path(),
            &staging.join(&name),
            &mut stats,
            &mut skipped,
        )?;
    }

    let source_sessions = source.join("sessions");
    let destination_sessions = staging.join("sessions");
    let mut session_count = 0;
    let mut session_warnings = Vec::new();
    if source_sessions
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.file_type().is_symlink())
    {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "migration refuses a symlink sessions root",
        ));
    }
    if source_sessions.is_dir() {
        fs::create_dir_all(&destination_sessions)?;
        for entry in fs::read_dir(&source_sessions)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                copy_entry(
                    &entry.path(),
                    &destination_sessions.join(entry.file_name()),
                    &mut stats,
                    &mut skipped,
                )?;
                continue;
            }
            let src_session = entry.path();
            let session_id = entry.file_name().to_string_lossy().into_owned();
            if session_id.is_empty()
                || session_id.len() > 120
                || !session_id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "invalid source session directory name",
                ));
            }
            let dst_session = destination_sessions.join(entry.file_name());
            let src_events = src_session.join("events.jsonl");
            if src_events
                .symlink_metadata()
                .is_ok_and(|metadata| metadata.file_type().is_symlink())
            {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "migration refuses a symlink session journal",
                ));
            }
            if src_events.is_file() {
                let manifest = import_with_artifact_mapping(
                    &src_events,
                    &dst_session,
                    Some(ArtifactPathMapping {
                        source_root: source.to_string_lossy().into_owned(),
                        destination_root: resolved_destination.to_string_lossy().into_owned(),
                    }),
                )?;
                session_count += 1;
                session_warnings.extend(manifest.warnings);
                for child in fs::read_dir(&src_session)? {
                    let child = child?;
                    if child.file_name() == "events.jsonl" {
                        continue;
                    }
                    if dst_session
                        .join(child.file_name())
                        .symlink_metadata()
                        .is_ok()
                    {
                        return Err(io::Error::new(
                            ErrorKind::AlreadyExists,
                            "source session artifact conflicts with generated migration evidence",
                        ));
                    }
                    copy_entry(
                        &child.path(),
                        &dst_session.join(child.file_name()),
                        &mut stats,
                        &mut skipped,
                    )?;
                }
            } else {
                copy_entry(&src_session, &dst_session, &mut stats, &mut skipped)?;
            }
        }
    }

    let checkpoint_mappings = convert_checkpoint_manifests(
        &staging,
        &ArtifactPathMapping {
            source_root: source.to_string_lossy().into_owned(),
            destination_root: resolved_destination.to_string_lossy().into_owned(),
        },
    )?;
    if source_tree_sha256(source)? != source_fingerprint {
        return Err(io::Error::new(
            ErrorKind::WouldBlock,
            "source root changed while conversion was being staged",
        ));
    }
    let artifacts = artifact_inventory(&staging)?;
    let databases = artifacts
        .iter()
        .filter(|artifact| artifact.sha256.is_some())
        .filter(|artifact| {
            matches!(
                Path::new(&artifact.path)
                    .extension()
                    .and_then(|value| value.to_str()),
                Some("sqlite" | "sqlite3" | "db")
            )
        })
        .map(|artifact| inspect_database(&staging, &staging.join(&artifact.path)))
        .collect::<Vec<_>>();
    let project_memory_mappings =
        project_memory_mappings(&staging, source, &resolved_destination, &databases)?;
    let manifest = RootMigrationManifest {
        schema: "kepik.rust.root-migration/1".into(),
        migration_id: format!("mig_root_{}", &source_fingerprint[..24]),
        source: source.to_string_lossy().into_owned(),
        destination: destination.to_string_lossy().into_owned(),
        source_tree_sha256: Some(source_fingerprint),
        session_count,
        copied_files: stats.files,
        copied_bytes: stats.bytes,
        skipped_runtime_files: skipped,
        session_warnings,
        artifacts,
        artifact_inventory_schema: Some("kepik.migration-artifacts/1".into()),
        checkpoint_mappings,
        databases,
        project_memory_mappings,
        created_at: unix_seconds(),
    };
    atomic_json(&staging.join("MIGRATION.json"), &manifest)?;
    fs::rename(&staging, destination)?;
    sync_parent(destination)?;
    Ok(manifest)
}

/// Explicit, idempotent staging for a complete Kepik root. The legacy root is
/// never modified. Reuse is permitted only when the manifest's source-tree
/// fingerprint still matches, preventing a stale staged copy from quietly
/// becoming an authority after any source state changed.
pub fn stage_legacy_root(
    source: impl AsRef<Path>,
    destination: impl AsRef<Path>,
) -> io::Result<StagedRoot> {
    let source = source.as_ref();
    let destination = destination.as_ref();
    let disposition;
    let manifest = if ensure_staged_destination_directory(destination)? {
        let manifest_path = destination.join("MIGRATION.json");
        let manifest: RootMigrationManifest =
            serde_json::from_slice(&fs::read(&manifest_path)?).map_err(json_error)?;
        let Some(expected) = &manifest.source_tree_sha256 else {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                "native root exists without a source-tree fingerprint; choose a new destination",
            ));
        };
        if &source_tree_sha256(source)? != expected {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                "legacy root changed since native staging; choose a new destination",
            ));
        }
        disposition = StageDisposition::Reused;
        manifest
    } else {
        disposition = StageDisposition::Created;
        migrate_root(source, destination)?
    };
    let verification = verify_native_root(destination)?;
    if !verification.valid {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "staged native root failed verification",
        ));
    }
    Ok(StagedRoot {
        disposition,
        manifest,
        verification,
    })
}

/// Verify a staged root without repairing, migrating, or changing runtime
/// selection. Session validation is strict and source evidence is checked when
/// it remains available.
pub fn verify_native_root(destination: impl AsRef<Path>) -> io::Result<NativeRootVerification> {
    let destination = destination.as_ref();
    if !fs::symlink_metadata(destination.join("MIGRATION.json"))?.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "root migration manifest must be a regular file",
        ));
    }
    let manifest: RootMigrationManifest =
        serde_json::from_slice(&fs::read(destination.join("MIGRATION.json"))?)
            .map_err(json_error)?;
    let mut warnings = Vec::new();
    let before_inventory = artifact_inventory(destination)?;
    if manifest.schema != "kepik.rust.root-migration/1" {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "unsupported root migration manifest",
        ));
    }
    if manifest.artifact_inventory_schema.as_deref() != Some("kepik.migration-artifacts/1") {
        warnings
            .push("root migration has no artifact inventory; copied data is not qualified".into());
    } else if before_inventory != manifest.artifacts {
        warnings.push(
            "staged root artifact contents, modes, or symlink targets differ from manifest".into(),
        );
    }
    for checkpoint in &manifest.checkpoint_mappings {
        let verify_mapping = || -> io::Result<bool> {
            let manifest_path = checked_relative_path(destination, &checkpoint.manifest_path)?;
            let original_path =
                checked_relative_path(destination, &checkpoint.original_manifest_path)?;
            let original = fs::read(original_path)?;
            let converted = fs::read(manifest_path)?;
            let expected = remap_checkpoint_manifest(
                serde_json::from_slice(&original).map_err(json_error)?,
                &checkpoint.mapping,
            )?;
            Ok(sha256_hex(&original) == checkpoint.source_sha256
                && sha256_hex(&converted) == checkpoint.converted_sha256
                && serde_json::from_slice::<Value>(&converted).map_err(json_error)? == expected)
        };
        if !verify_mapping().unwrap_or(false) {
            warnings.push(format!(
                "checkpoint conversion evidence differs: {}",
                checkpoint.manifest_path
            ));
        }
    }
    let mut databases = Vec::new();
    for expected in &manifest.databases {
        match checked_relative_path(destination, &expected.path) {
            Ok(path) => {
                let actual = inspect_database(destination, &path);
                if &actual != expected {
                    warnings.push(format!(
                        "database schema/integrity inventory differs: {}",
                        expected.path
                    ));
                }
                if !actual.integrity_ok {
                    warnings.push(format!(
                        "database failed read-only integrity qualification: {}",
                        expected.path
                    ));
                }
                databases.push(actual);
            }
            Err(_) => warnings.push(format!(
                "database inventory path is missing or unsafe: {}",
                expected.path
            )),
        }
    }
    let expected_projects = project_memory_mappings(
        destination,
        Path::new(&manifest.source),
        Path::new(&manifest.destination),
        &databases,
    )?;
    if expected_projects != manifest.project_memory_mappings {
        warnings.push(
            "project memory namespace mappings differ from copied session/database evidence".into(),
        );
    }
    let mut sessions = Vec::new();
    let sessions_dir = destination.join("sessions");
    if sessions_dir.is_dir() {
        for entry in fs::read_dir(&sessions_dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() && entry.path().join("events.jsonl").is_file() {
                match verify_native_session(entry.path()) {
                    Ok(verification) => sessions.push(verification),
                    Err(error) => warnings.push(format!(
                        "session {} verification failed: {error}",
                        entry.file_name().to_string_lossy()
                    )),
                }
            }
        }
    }
    sessions.sort_by(|left, right| left.destination.cmp(&right.destination));
    let source = Path::new(&manifest.source);
    let source_exists = source.is_dir();
    let source_tree_sha256_matches = source_exists.then(|| {
        manifest
            .source_tree_sha256
            .as_ref()
            .is_some_and(|expected| {
                source_tree_sha256(source).is_ok_and(|actual| actual == *expected)
            })
    });
    if source_exists && source_tree_sha256_matches == Some(false) {
        warnings.push("legacy root fingerprint differs from migration manifest".into());
    }
    if !source_exists
        && manifest.artifact_inventory_schema.as_deref() != Some("kepik.migration-artifacts/1")
    {
        warnings.push("legacy root is unavailable for fingerprint verification".into());
    }
    let actual_session_count = sessions.len();
    if artifact_inventory(destination)? != before_inventory {
        warnings.push(
            "converted root changed during verification; retry on a quiescent staged copy".into(),
        );
    }
    let valid = actual_session_count == manifest.session_count
        && sessions.iter().all(|session| session.valid)
        && warnings.is_empty();
    Ok(NativeRootVerification {
        schema: "kepik.rust.root-verification/1".into(),
        destination: destination.to_string_lossy().into_owned(),
        migration_id: manifest.migration_id,
        expected_session_count: manifest.session_count,
        actual_session_count,
        source: Some(manifest.source),
        source_exists: Some(source_exists),
        source_tree_sha256_matches,
        valid,
        runtime_ready: false,
        activation_performed: false,
        sessions,
        databases,
        warnings,
    })
}

#[derive(Default)]
struct CopyStats {
    files: u64,
    bytes: u64,
    #[cfg_attr(windows, allow(dead_code))]
    root_mapping: Option<ArtifactPathMapping>,
}

fn checked_relative_path(root: &Path, relative: &str) -> io::Result<PathBuf> {
    let path = Path::new(relative);
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "migration evidence path must be relative without traversal",
        ));
    }
    let joined = root.join(path);
    let resolved = fs::canonicalize(&joined)?;
    if !resolved.starts_with(fs::canonicalize(root)?) {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "migration evidence path escapes root",
        ));
    }
    Ok(joined)
}

fn mapped_root_path(text: &str, mapping: &ArtifactPathMapping) -> io::Result<String> {
    // A POSIX checkpoint is metadata on Windows. Do not interpret its root
    // as the current drive, or use Windows separators when rewriting it.
    #[cfg(windows)]
    if text.starts_with('/')
        && !text.starts_with("//")
        && mapping.source_root.starts_with('/')
        && mapping.destination_root.starts_with('/')
    {
        let source = mapping.source_root.trim_end_matches('/');
        if text == source {
            return Ok(mapping.destination_root.clone());
        }
        if let Some(suffix) = text.strip_prefix(source).and_then(|s| s.strip_prefix('/')) {
            validate_import_suffix(Path::new(suffix))?;
            return Ok(format!(
                "{}/{}",
                mapping.destination_root.trim_end_matches('/'),
                suffix
            ));
        }
        return Ok(text.to_owned());
    }
    let path = imported_path(text);
    if !path.is_absolute() {
        return Ok(text.to_owned());
    }
    let Ok(relative) = path.strip_prefix(imported_path(&mapping.source_root)) else {
        return Ok(text.to_owned());
    };
    validate_import_suffix(relative)?;
    Ok(imported_path(&mapping.destination_root)
        .join(relative)
        .to_string_lossy()
        .into_owned())
}

fn remap_checkpoint_manifest(mut value: Value, mapping: &ArtifactPathMapping) -> io::Result<Value> {
    if !value.is_object() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "checkpoint manifest must be an object",
        ));
    }
    // Early Python checkpoints used path-encoded blob filenames instead of a
    // blobs map. Make that mapping explicit BEFORE changing target paths so a
    // new-root reader never guesses a different filename from a remapped path.
    let files = value
        .get("files")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            io::Error::new(ErrorKind::InvalidData, "checkpoint files must be an array")
        })?;
    let mut blobs = match value.get("blobs") {
        Some(Value::Object(blobs)) => blobs.clone(),
        None => Map::new(),
        _ => {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "checkpoint blobs must be an object",
            ))
        }
    };
    for file in files {
        let path = file.as_str().ok_or_else(|| {
            io::Error::new(ErrorKind::InvalidData, "checkpoint path must be text")
        })?;
        blobs
            .entry(path)
            .or_insert_with(|| Value::String(path.trim_start_matches('/').replace('/', "__")));
    }
    value["blobs"] = Value::Object(blobs);
    for key in ["files", "missing"] {
        if let Some(paths) = value.get_mut(key) {
            let paths = paths.as_array_mut().ok_or_else(|| {
                io::Error::new(ErrorKind::InvalidData, "checkpoint targets must be arrays")
            })?;
            for path in paths {
                let text = path.as_str().ok_or_else(|| {
                    io::Error::new(ErrorKind::InvalidData, "checkpoint target is not text")
                })?;
                *path = Value::String(mapped_root_path(text, mapping)?);
            }
        }
    }
    for key in ["blobs", "modes"] {
        if let Some(entries) = value.get_mut(key) {
            let original = entries.as_object().ok_or_else(|| {
                io::Error::new(
                    ErrorKind::InvalidData,
                    "checkpoint path map must be an object",
                )
            })?;
            let mut mapped = Map::new();
            for (path, value) in original {
                let key = mapped_root_path(path, mapping)?;
                if mapped.insert(key, value.clone()).is_some() {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "checkpoint target mapping collision",
                    ));
                }
            }
            *entries = Value::Object(mapped);
        }
    }
    if let Some(cwd) = value.get_mut("cwd") {
        if let Some(text) = cwd.as_str() {
            *cwd = Value::String(mapped_root_path(text, mapping)?);
        }
    }
    Ok(value)
}

fn convert_checkpoint_manifests(
    root: &Path,
    mapping: &ArtifactPathMapping,
) -> io::Result<Vec<CheckpointConversion>> {
    let mut records = Vec::new();
    let directory = root.join("sessions");
    if !directory.is_dir() {
        return Ok(records);
    }
    for session in fs::read_dir(directory)? {
        let session = session?;
        if !session.file_type()?.is_dir() {
            continue;
        }
        let checkpoints = session.path().join("ckpt");
        if !checkpoints.try_exists()? {
            continue;
        }
        if !fs::symlink_metadata(&checkpoints)?.is_dir() {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "checkpoint root must be a regular directory",
            ));
        }
        for checkpoint in fs::read_dir(checkpoints)? {
            let checkpoint = checkpoint?;
            let name = checkpoint.file_name().to_string_lossy().into_owned();
            if name
                .strip_prefix('c')
                .and_then(|n| n.parse::<u64>().ok())
                .is_none()
            {
                continue;
            }
            if !checkpoint.file_type()?.is_dir() {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "checkpoint must be a regular directory",
                ));
            }
            let manifest = checkpoint.path().join("manifest.json");
            if !fs::symlink_metadata(&manifest)?.is_file() {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "checkpoint manifest must be a regular file",
                ));
            }
            let original = fs::read(&manifest)?;
            let mapped = remap_checkpoint_manifest(
                serde_json::from_slice(&original).map_err(json_error)?,
                mapping,
            )?;
            let source = checkpoint.path().join("migration-source-manifest.json");
            if fs::symlink_metadata(&source).is_ok() {
                return Err(io::Error::new(
                    ErrorKind::AlreadyExists,
                    "checkpoint conversion backup already exists",
                ));
            }
            atomic_bytes(&source, &original)?;
            let converted = serde_json::to_vec(&mapped).map_err(json_error)?;
            atomic_bytes(&manifest, &converted)?;
            records.push(CheckpointConversion {
                manifest_path: manifest
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                original_manifest_path: source
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                source_sha256: sha256_hex(&original),
                converted_sha256: sha256_hex(&converted),
                mapping: mapping.clone(),
            });
        }
    }
    records.sort_by(|a, b| a.manifest_path.cmp(&b.manifest_path));
    Ok(records)
}

fn copy_entry(
    source: &Path,
    destination: &Path,
    stats: &mut CopyStats,
    skipped: &mut Vec<String>,
) -> io::Result<()> {
    if is_runtime_artifact(source)? {
        skipped.push(source.to_string_lossy().into_owned());
        return Ok(());
    }
    let metadata = fs::symlink_metadata(source)?;
    if metadata.file_type().is_symlink() {
        #[cfg(unix)]
        {
            let mut target = fs::read_link(source)?;
            if let Some(mapping) = &stats.root_mapping {
                if target.is_absolute() {
                    if let Ok(relative) = target.strip_prefix(&mapping.source_root) {
                        if relative
                            .components()
                            .any(|part| matches!(part, std::path::Component::ParentDir))
                        {
                            return Err(io::Error::new(
                                ErrorKind::InvalidData,
                                "internal symlink has parent traversal",
                            ));
                        }
                        target = Path::new(&mapping.destination_root).join(relative);
                    }
                }
            }
            std::os::unix::fs::symlink(target, destination)?;
        }
        #[cfg(not(unix))]
        {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "symlink preservation is not qualified on this platform; source was kept",
            ));
        }
    } else if metadata.is_dir() {
        fs::create_dir_all(destination)?;
        for child in fs::read_dir(source)? {
            let child = child?;
            copy_entry(
                &child.path(),
                &destination.join(child.file_name()),
                stats,
                skipped,
            )?;
        }
        fs::set_permissions(destination, metadata.permissions())?;
        sync_parent(destination)?;
    } else if metadata.is_file() {
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(source, destination)?;
        if sha256_hex(&fs::read(source)?) != sha256_hex(&fs::read(destination)?) {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "copied artifact bytes differ from source",
            ));
        }
        #[cfg(not(windows))]
        File::open(destination)?.sync_all()?;
        #[cfg(windows)]
        sync_copied_artifact(destination)?;
        sync_parent(destination)?;
        stats.files += 1;
        stats.bytes += metadata.len();
    } else {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!(
                "migration refuses unsupported source artifact: {}",
                source.display()
            ),
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn sync_copied_artifact(destination: &Path) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x100;

    // CopyFile preserves the read-only attribute. FlushFileBuffers needs a
    // writable handle, so restore that attribute on the copy before flushing.
    let mut options = OpenOptions::new();
    options
        .write(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    let file = if fs::symlink_metadata(destination)?.permissions().readonly() {
        let attributes = open_native_regular(
            destination,
            OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT),
        )?;
        let original = attributes.metadata()?.permissions();
        let mut writable = original.clone();
        #[allow(clippy::permissions_set_readonly_false)]
        writable.set_readonly(false);
        attributes.set_permissions(writable)?;
        let opened = open_native_regular(destination, &mut options);
        attributes.set_permissions(original)?;
        opened?
    } else {
        open_native_regular(destination, &mut options)?
    };
    file.sync_all()
}

fn source_tree_sha256(root: &Path) -> io::Result<String> {
    if !root.is_dir() {
        return Err(io::Error::new(
            ErrorKind::NotFound,
            "source Kepik root is not a directory",
        ));
    }
    let mut files = Vec::new();
    collect_source_files(root, &mut files)?;
    files.sort();
    let mut digest = Sha256::new();
    for path in files {
        let relative = path
            .strip_prefix(root)
            .expect("collected file belongs to source root")
            .to_string_lossy();
        digest.update(relative.as_bytes());
        digest.update([0]);
        let metadata = fs::symlink_metadata(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            digest.update(metadata.permissions().mode().to_le_bytes());
        }
        if metadata.file_type().is_symlink() {
            digest.update(b"symlink\0");
            digest.update(fs::read_link(&path)?.to_string_lossy().as_bytes());
        } else if metadata.is_dir() {
            digest.update(b"directory\0");
        } else {
            digest.update(b"file\0");
            digest.update(fs::read(path)?);
        }
        digest.update([0]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn collect_source_files(path: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let path = entry.path();
        if is_runtime_artifact(&path)? {
            continue;
        }
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.is_dir() {
            files.push(path.clone());
            collect_source_files(&path, files)?;
        } else if metadata.is_file() || metadata.file_type().is_symlink() {
            files.push(path);
        } else {
            return Err(io::Error::new(ErrorKind::Unsupported,
                "source contains a socket, device, or other unsupported artifact; no conversion was published"));
        }
    }
    Ok(())
}

fn is_runtime_artifact(path: &Path) -> io::Result<bool> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if matches!(
        name.as_ref(),
        ".journal.lock"
            | ".turn.lock"
            | ".checkpoint.lock"
            | ".native-journal.lock"
            | ".migration.lock"
            | "work.sqlite3.lock"
            | "health.json.lock"
    ) {
        return Ok(true);
    }
    if let Some(base) = name.strip_suffix("-wal") {
        if path.with_file_name(base).is_file() {
            if fs::metadata(path)?.len() > 0 {
                return Err(io::Error::new(ErrorKind::WouldBlock,
                    "SQLite WAL may contain uncheckpointed user data; stop the writer and checkpoint before migration"));
            }
            return Ok(true);
        }
    }
    if let Some(base) = name.strip_suffix("-shm") {
        if path.with_file_name(base).is_file() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn resolve_new_destination(path: &Path) -> io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut existing = absolute.as_path();
    let mut suffix = Vec::new();
    while !existing.try_exists()? {
        suffix.push(
            existing
                .file_name()
                .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "invalid destination"))?,
        );
        existing = existing
            .parent()
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "invalid destination parent"))?;
    }
    let mut result = fs::canonicalize(existing)?;
    for component in suffix.into_iter().rev() {
        result.push(component);
    }
    Ok(result)
}

/// Open an existing sibling `.turn.lock` for one legacy journal without creating
/// files. A held exclusive lease refuses conversion; absence is allowed because
/// the source is not claiming a turn.
fn source_journal_turn_guard(source_journal: &Path) -> io::Result<Option<File>> {
    let Some(session_dir) = source_journal.parent() else {
        return Ok(None);
    };
    let lease = session_dir.join(".turn.lock");
    let file = match File::open(&lease) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    FileExt::try_lock_shared(&file).map_err(|error| {
        io::Error::new(
            ErrorKind::WouldBlock,
            format!("source session is busy; stop its turn before conversion: {error}"),
        )
    })?;
    Ok(Some(file))
}

/// Hold existing turn-lock probes for the conversion window. This deliberately
/// opens read-only and never creates a source directory or lock file.
fn source_turn_guards(root: &Path) -> io::Result<Vec<File>> {
    let sessions = root.join("sessions");
    if !sessions.try_exists()? {
        return Ok(Vec::new());
    }
    if fs::symlink_metadata(&sessions)?.file_type().is_symlink() {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "migration refuses a symlink sessions root",
        ));
    }
    let mut guards = Vec::new();
    for entry in fs::read_dir(sessions)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        if let Some(guard) = source_journal_turn_guard(&entry.path().join("events.jsonl"))? {
            guards.push(guard);
        }
    }
    Ok(guards)
}

fn artifact_inventory(root: &Path) -> io::Result<Vec<MigrationArtifact>> {
    fn collect(
        root: &Path,
        directory: &Path,
        artifacts: &mut Vec<MigrationArtifact>,
    ) -> io::Result<()> {
        for entry in fs::read_dir(directory)? {
            let path = entry?.path();
            if path == root.join("MIGRATION.json") || is_runtime_artifact(&path)? {
                continue;
            }
            let metadata = fs::symlink_metadata(&path)?;
            let directory = metadata.is_dir();
            let link = metadata.file_type().is_symlink();
            if !link && !metadata.is_file() && !directory {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "unsupported migration artifact type",
                ));
            }
            #[cfg(unix)]
            let mode = {
                use std::os::unix::fs::PermissionsExt;
                Some(metadata.permissions().mode())
            };
            #[cfg(not(unix))]
            let mode = None;
            artifacts.push(MigrationArtifact {
                path: path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                sha256: if link || directory {
                    None
                } else {
                    Some(sha256_hex(&fs::read(&path)?))
                },
                symlink_target: if link {
                    Some(fs::read_link(&path)?.to_string_lossy().into_owned())
                } else {
                    None
                },
                mode,
            });
            if directory {
                collect(root, &path, artifacts)?;
            }
        }
        Ok(())
    }
    let mut artifacts = Vec::new();
    collect(root, root, &mut artifacts)?;
    artifacts.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(artifacts)
}

fn known_legacy_kind(kind: &str) -> bool {
    matches!(
        kind,
        "meta"
            | "user"
            | "objective"
            | "assistant"
            | "action"
            | "tool_result"
            | "turn_end"
            | "note"
            | "nudge"
            | "constraint_fired"
            | "todo"
            | "task"
            | "attempt"
            | "hypothesis"
            | "decision"
            | "held"
            | "wstate"
            | "episode"
            | "compact"
            | "fold_abort"
            | "context_metrics"
            | "context_degraded"
            | "steer"
            | "mount"
            | "subagent_spawn"
            | "subagent_finish"
            | "subagent_retry"
            | "approve_decision"
            | "hygiene"
            | "review"
            | "title"
            | "checkpoint"
            | "sync"
            | "error"
            // DeepThink run kinds emitted by kern/engine/deepthink.py and
            // DeepThink vNext telemetry/epistemic rows. They are preserved like
            // any other kind; listing them keeps inspection diagnostics truthful
            // instead of flagging normal journals.
            | "dt_phase"
            | "dt_candidate"
            | "dt_probe"
            | "dt_lemma"
            | "dt_verify"
            | "dt_score"
            | "dt_route"
            | "dt_diversify"
            | "dt_critique"
            | "dt_revise"
            | "dt_budget"
            | "dt_scratch"
            | "dt_nullspace"
            | "dt_falsifier"
    )
}

fn parse_rfc3339_seconds(value: &str) -> Option<f64> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|time| {
            time.timestamp() as f64 + f64::from(time.timestamp_subsec_nanos()) / 1_000_000_000.0
        })
}

fn atomic_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(json_error)?;
    atomic_bytes(path, &bytes)
}

fn create_private_directory(path: &Path) -> io::Result<()> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn ensure_native_directory(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(io::Error::new(
            ErrorKind::InvalidData,
            "native storage directory is not a regular directory",
        )),
        Err(error) if error.kind() == ErrorKind::NotFound => match create_private_directory(path) {
            Ok(()) => sync_parent(path),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                if fs::symlink_metadata(path)?.is_dir() {
                    Ok(())
                } else {
                    Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "native storage directory was substituted",
                    ))
                }
            }
            Err(error) => Err(error),
        },
        Err(error) => Err(error),
    }
}

fn native_file_mode(metadata: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode()
    }
    #[cfg(not(unix))]
    {
        if metadata.permissions().readonly() {
            0o100444
        } else {
            0o100644
        }
    }
}

// Canonical Windows paths use a verbatim prefix, while a checkpoint may
// name a file that does not exist yet. Give both the same local drive
// spelling, but only where removing the prefix cannot change its meaning.
#[cfg(windows)]
fn normalize_native_target(path: &Path) -> io::Result<PathBuf> {
    use crate::tools::fs::windows_containment::validate_windows_relative_path;

    let invalid = || io::Error::new(ErrorKind::PermissionDenied, "invalid native Windows target");
    let raw = path.to_str().ok_or_else(invalid)?;
    let local = raw.strip_prefix(r"\\?\").unwrap_or(raw);
    let [drive, b':', b'\\' | b'/', ..] = local.as_bytes() else {
        return Err(invalid());
    };
    if !drive.is_ascii_alphabetic() {
        return Err(invalid());
    }
    let mut target = PathBuf::from(format!("{}:\\", char::from(drive.to_ascii_uppercase())));
    if !local[3..].is_empty() {
        target.extend(validate_windows_relative_path(&local[3..])?);
    }
    if raw != local && target.as_os_str() != std::ffi::OsStr::new(local) {
        return Err(invalid());
    }
    Ok(target)
}

#[cfg(not(windows))]
fn normalize_native_target(path: &Path) -> io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    Ok(normalized)
}

fn sync_parent(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        File::open(parent)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn deterministic_event_id(source_sha256: &str, seq: u64) -> String {
    let mut digest = Sha256::new();
    digest.update(source_sha256.as_bytes());
    digest.update(seq.to_le_bytes());
    let digest = digest.finalize();
    let hex = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("ev_{hex}")
}

fn open_native_lock(path: &Path) -> io::Result<File> {
    // Do not recreate a removed session or follow a substituted lock. The
    // process lock is acquired before this file lock on every append.
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.is_file() => {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "native journal lock is not a regular file",
            ))
        }
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "native journal lock is not a regular file",
        ));
    }
    Ok(file)
}

fn atomic_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = path.with_file_name(format!(
        ".{}.{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        unix_nanos()
    ));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        sync_parent(path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unix_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |duration| duration.as_secs_f64())
}

fn json_error(error: serde_json::Error) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};
    use std::thread;
    use tempfile::tempdir;

    #[test]
    fn append_redacts_secrets_at_the_journal_boundary() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal
            .append(
                "assistant",
                Map::from_iter([(
                    "text".into(),
                    Value::String("leak sk-abcdefghijklmnop1234".into()),
                )]),
            )
            .unwrap();
        let assistant = journal
            .events()
            .iter()
            .find(|event| event.kind == "assistant")
            .unwrap();
        assert_eq!(assistant.payload["text"], "leak [redacted-by-kepik]");
    }

    #[test]
    fn append_tool_result_text_keeps_file_truth_but_removes_secret_spans() {
        if crate::storage::redaction::tool_text_redaction_enabled() {
            return; // env-dependent; the default-off policy is what we pin here
        }
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal
            .append(
                "tool_result",
                Map::from_iter([(
                    "text".into(),
                    Value::String("file sk-abcdefghijklmnop1234 [secret]x[/secret]".into()),
                )]),
            )
            .unwrap();
        let result = journal
            .events()
            .iter()
            .find(|event| event.kind == "tool_result")
            .unwrap();
        let text = result.payload["text"].as_str().unwrap();
        assert!(text.contains("sk-abcdefghijklmnop1234"));
        assert!(text.contains("[redacted:secret-marked-by-user]"));
        assert!(!text.contains("[secret]"));
    }

    #[test]
    fn native_journal_roundtrips_stable_ids_and_payload() {
        let root = tempdir().unwrap();
        let path = root.path().join("session").join("events.jsonl");
        let mut journal = NativeJournal::create(&path).unwrap();
        let event = journal
            .append(
                "user",
                Map::from_iter([("text".into(), Value::String("hi".into()))]),
            )
            .unwrap();
        let reopened = NativeJournal::open(&path).unwrap();
        assert_eq!(reopened.events()[0].schema, event.schema);
        assert_eq!(reopened.events()[0].seq, event.seq);
        assert_eq!(reopened.events()[0].event_id, event.event_id);
        assert_eq!(reopened.events()[0].kind, event.kind);
        assert_eq!(reopened.events()[0].payload, event.payload);
        assert_eq!(reopened.events()[0].schema, "kepik.rust.session/1");
    }

    #[test]
    fn import_is_native_and_does_not_modify_source() {
        let root = tempdir().unwrap();
        let source = root.path().join("legacy.jsonl");
        fs::write(
            &source,
            br#"{"n":0,"ts":1,"kind":"user","text":"hello","future":{"kept":true}}
{"n":1,"ts":2,"kind":"assistant","text":"answer"}
"#,
        )
        .unwrap();
        let before = fs::read(&source).unwrap();
        let destination = root.path().join("native");
        let manifest = import_legacy(&source, &destination).unwrap();
        assert_eq!(fs::read(&source).unwrap(), before);
        assert_eq!(manifest.event_count, 2);
        let native = NativeJournal::open(destination.join("events.jsonl")).unwrap();
        assert_eq!(native.events()[0].kind, "user");
        assert_eq!(native.events()[0].payload["future"]["kept"], true);
        assert!(native.events()[0].legacy.is_some());
    }

    #[test]
    fn verification_detects_modified_payload_even_when_event_count_and_ids_match() {
        let root = tempdir().unwrap();
        let source = root.path().join("source.jsonl");
        fs::write(
            &source,
            b"{\"n\":0,\"ts\":1,\"kind\":\"user\",\"text\":\"original\"}\n",
        )
        .unwrap();
        let destination = root.path().join("staged");
        stage_legacy_session(&source, &destination).unwrap();
        let native_path = destination.join("events.jsonl");
        let mut event: Value = serde_json::from_slice(&fs::read(&native_path).unwrap()).unwrap();
        event["payload"]["text"] = Value::String("changed".into());
        fs::write(&native_path, format!("{event}\n")).unwrap();
        let before = fs::read(&native_path).unwrap();
        let verification = verify_native_session(&destination).unwrap();
        assert!(!verification.valid);
        assert_eq!(verification.event_count_matches, Some(true));
        assert_eq!(verification.native_sha256_matches, Some(false));
        assert_eq!(verification.imported_events_match_source, Some(false));
        assert_eq!(fs::read(&native_path).unwrap(), before);

        // A hash field alone is not proof that the converter preserved meaning.
        let manifest_path = destination.join("migration.json");
        let mut manifest: MigrationManifest =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        manifest.native_sha256 = Some(sha256_hex(&before));
        atomic_json(&manifest_path, &manifest).unwrap();
        let verification = verify_native_session(&destination).unwrap();
        assert_eq!(verification.native_sha256_matches, Some(true));
        assert_eq!(verification.imported_events_match_source, Some(false));
        assert!(!verification.valid);
    }

    #[test]
    fn missing_conversion_manifest_never_becomes_a_successful_migration_verification() {
        let root = tempdir().unwrap();
        let source = root.path().join("source.jsonl");
        fs::write(&source, b"{\"kind\":\"user\",\"text\":\"keep\"}\n").unwrap();
        let destination = root.path().join("native");
        stage_legacy_session(&source, &destination).unwrap();
        fs::remove_file(destination.join("migration.json")).unwrap();
        let verified = verify_native_session(&destination).unwrap();
        assert!(!verified.valid);
        assert!(verified
            .warnings
            .iter()
            .any(|warning| warning.contains("manifest is missing")));
        assert_eq!(
            NativeJournal::open(destination.join("events.jsonl"))
                .unwrap()
                .events()
                .len(),
            1
        );
    }

    #[test]
    fn staged_conversion_can_verify_from_immutable_backup_when_original_path_moves() {
        let root = tempdir().unwrap();
        let source = root.path().join("source.jsonl");
        let bytes =
            b"{\"n\":0,\"ts\":1,\"kind\":\"user\",\"text\":\"keep\",\"future\":{\"x\":true}}\n";
        fs::write(&source, bytes).unwrap();
        let destination = root.path().join("native");
        let staged = stage_legacy_session(&source, &destination).unwrap();
        assert_eq!(staged.verification.imported_events_match_source, Some(true));
        assert_eq!(
            fs::read(destination.join("migration-source.jsonl")).unwrap(),
            bytes
        );
        fs::rename(&source, root.path().join("source-moved.jsonl")).unwrap();
        let verification = verify_native_session(&destination).unwrap();
        assert_eq!(verification.source_exists, Some(false));
        assert_eq!(verification.source_backup_sha256_matches, Some(true));
        assert_eq!(verification.imported_events_match_source, Some(true));
        assert!(verification.valid);
        fs::write(
            destination.join("migration-source.jsonl"),
            b"changed backup",
        )
        .unwrap();
        assert!(!verify_native_session(&destination).unwrap().valid);
    }

    #[test]
    fn inspect_and_import_reject_terminated_blank_and_semantically_invalid_records() {
        let root = tempdir().unwrap();
        let source = root.path().join("source.jsonl");
        for (index, bytes) in [
            b"\n".as_slice(),
            b"{}".as_slice(),
            b"[]".as_slice(),
            b"{\"kind\":\"\"}\n".as_slice(),
            b"{\"kind\":false}".as_slice(),
            b"{\"kind\":\"user\"}\n\n{\"kind\":\"assistant\"}\n".as_slice(),
        ]
        .into_iter()
        .enumerate()
        {
            fs::write(&source, bytes).unwrap();
            assert_eq!(
                inspect_legacy(&source).unwrap_err().kind(),
                ErrorKind::InvalidData
            );
            let destination = root.path().join(format!("invalid-{index}"));
            assert_eq!(
                import_legacy(&source, &destination).unwrap_err().kind(),
                ErrorKind::InvalidData
            );
            assert!(!destination.exists());
            assert!(!destination.with_extension("staging").exists());
            assert_eq!(fs::read(&source).unwrap(), bytes);
        }
    }

    #[test]
    fn empty_conversion_creates_a_verifiable_empty_native_journal() {
        let root = tempdir().unwrap();
        let source = root.path().join("empty.jsonl");
        fs::write(&source, b"").unwrap();
        let destination = root.path().join("native");
        let staged = stage_legacy_session(&source, &destination).unwrap();
        assert_eq!(staged.manifest.event_count, 0);
        assert!(staged.verification.valid);
        assert!(destination.join("events.jsonl").is_file());
        assert_eq!(fs::read(&source).unwrap(), b"");
    }

    #[test]
    fn native_append_separates_complete_final_record_without_lf() {
        let root = tempdir().unwrap();
        let path = root.path().join("events.jsonl");
        let mut journal = NativeJournal::create(&path).unwrap();
        journal.append("user", Map::new()).unwrap();
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, bytes.strip_suffix(b"\n").unwrap()).unwrap();
        let mut journal = NativeJournal::open(&path).unwrap();
        journal.append("assistant", Map::new()).unwrap();
        assert_eq!(NativeJournal::open(&path).unwrap().events().len(), 2);
    }

    #[test]
    fn native_refresh_preserves_last_good_projection_on_terminated_corruption() {
        let root = tempdir().unwrap();
        let path = root.path().join("events.jsonl");
        let mut journal = NativeJournal::create(&path).unwrap();
        journal.append("user", Map::new()).unwrap();
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"\n")
            .unwrap();
        assert_eq!(
            journal.refresh().unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(journal.events().len(), 1);
        assert_eq!(journal.events()[0].kind, "user");
    }

    fn native_fixture(seq: u64, id: &str, text: &str) -> Vec<u8> {
        let event = serde_json::json!({"schema":SCHEMA,"seq":seq,"event_id":id,"ts":1.0,
            "kind":"user","payload":{"text":text},"future":{"keep":true}});
        format!("{event}\n").into_bytes()
    }

    #[test]
    fn native_refresh_parses_only_foreign_suffix_and_skips_unchanged_files() {
        let root = tempdir().unwrap();
        let path = root.path().join("events.jsonl");
        fs::write(&path, native_fixture(0, "ev_0", "first")).unwrap();
        let mut journal = NativeJournal::open(&path).unwrap();
        assert_eq!(journal.parsed_records, 1);
        journal.refresh().unwrap();
        assert_eq!(journal.parsed_records, 1);
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&native_fixture(1, "ev_1", "second"))
            .unwrap();
        let before = fs::read(&path).unwrap();
        journal.refresh().unwrap();
        assert_eq!(
            journal.parsed_records, 2,
            "only the new event may be parsed"
        );
        assert_eq!(journal.events()[1].extra["future"]["keep"], true);
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(
            !root.path().join(".native-journal.lock").exists(),
            "read refresh must not create locks"
        );
    }

    #[test]
    fn native_refresh_retries_torn_suffix_and_append_clears_repair_warnings() {
        let root = tempdir().unwrap();
        let path = root.path().join("events.jsonl");
        let first = native_fixture(0, "ev_0", "first");
        let second = native_fixture(1, "ev_1", "second");
        let mut raw = first.clone();
        raw.extend_from_slice(&second[..second.len() / 2]);
        fs::write(&path, &raw).unwrap();
        let mut journal = NativeJournal::open(&path).unwrap();
        assert_eq!(journal.events().len(), 1);
        assert_eq!(journal.warnings().len(), 1);
        journal.refresh().unwrap();
        assert_eq!(journal.parsed_records, 1);
        assert_eq!(fs::read(&path).unwrap(), raw);
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&second[second.len() / 2..])
            .unwrap();
        journal.refresh().unwrap();
        assert_eq!(journal.events().len(), 2);
        assert_eq!(journal.parsed_records, 2);
        assert!(journal.warnings().is_empty());
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{\"schema\":")
            .unwrap();
        journal.refresh().unwrap();
        journal.append("assistant", Map::new()).unwrap();
        assert!(journal.warnings().is_empty());
        assert_eq!(NativeJournal::open(&path).unwrap().events().len(), 3);
    }

    #[test]
    fn native_refresh_detects_prefix_edit_even_when_file_grows_in_place() {
        let root = tempdir().unwrap();
        let path = root.path().join("events.jsonl");
        fs::write(&path, native_fixture(0, "ev_0", "old")).unwrap();
        let mut journal = NativeJournal::open(&path).unwrap();
        let mut raw = native_fixture(0, "ev_0", "new");
        raw.extend_from_slice(&native_fixture(1, "ev_1", "next"));
        fs::write(&path, &raw).unwrap();
        journal.refresh().unwrap();
        assert_eq!(journal.events()[0].payload["text"], "new");
        assert_eq!(journal.events().len(), 2);
        assert_eq!(
            journal.parsed_records, 3,
            "changed prefix requires a full parse"
        );
    }

    #[test]
    fn native_refresh_detects_a_replacement_with_the_same_length_and_modification_time() {
        let root = tempdir().unwrap();
        let path = root.path().join("events.jsonl");
        fs::write(&path, native_fixture(0, "ev_0", "north")).unwrap();
        let mut journal = NativeJournal::open(&path).unwrap();
        let original = fs::metadata(&path).unwrap();
        let next = root.path().join("replacement");
        fs::write(&next, native_fixture(0, "ev_1", "south")).unwrap();
        File::options()
            .write(true)
            .open(&next)
            .unwrap()
            .set_modified(original.modified().unwrap())
            .unwrap();
        fs::rename(&next, &path).unwrap();
        let replaced = fs::metadata(&path).unwrap();
        assert_eq!(original.len(), replaced.len());
        assert_eq!(original.modified().unwrap(), replaced.modified().unwrap());
        journal.refresh().unwrap();
        assert_eq!(journal.events()[0].event_id, "ev_1");
    }

    #[test]
    fn native_refresh_reloads_replacements_truncation_and_unterminated_records() {
        let root = tempdir().unwrap();
        let path = root.path().join("events.jsonl");
        fs::write(&path, native_fixture(0, "ev_0", "old")).unwrap();
        let mut journal = NativeJournal::open(&path).unwrap();
        atomic_bytes(&path, &native_fixture(0, "ev_9", "replacement")).unwrap();
        journal.refresh().unwrap();
        assert_eq!(journal.events()[0].event_id, "ev_9");
        fs::write(&path, []).unwrap();
        journal.refresh().unwrap();
        assert!(journal.events().is_empty());
        let raw = native_fixture(0, "ev_10", "no-lf");
        fs::write(&path, raw.strip_suffix(b"\n").unwrap()).unwrap();
        journal.refresh().unwrap();
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"\n")
            .unwrap();
        journal.refresh().unwrap();
        assert_eq!(
            journal.events().len(),
            1,
            "completing LF must not duplicate a parsed event"
        );
        journal.append("assistant", Map::new()).unwrap();
        assert_eq!(NativeJournal::open(&path).unwrap().events().len(), 2);
    }

    #[test]
    fn invalid_native_suffix_never_publishes_partial_projection_or_repairs_bytes() {
        let root = tempdir().unwrap();
        let path = root.path().join("events.jsonl");
        let first = native_fixture(0, "ev_0", "first");
        for bad in [
            native_fixture(2, "ev_gap", "gap"),
            native_fixture(1, "ev_0", "duplicate"),
            b"broken\n".to_vec(),
        ] {
            fs::write(&path, &first).unwrap();
            let mut journal = NativeJournal::open(&path).unwrap();
            OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap()
                .write_all(&bad)
                .unwrap();
            let before = fs::read(&path).unwrap();
            assert_eq!(
                journal.refresh().unwrap_err().kind(),
                ErrorKind::InvalidData
            );
            assert_eq!(journal.events().len(), 1);
            assert_eq!(
                journal.append("assistant", Map::new()).unwrap_err().kind(),
                ErrorKind::InvalidData
            );
            assert_eq!(fs::read(&path).unwrap(), before);
        }
    }

    #[test]
    fn complete_invalid_native_object_without_lf_is_not_a_repairable_torn_tail() {
        let root = tempdir().unwrap();
        let path = root.path().join("events.jsonl");
        for raw in [
            b"{}".as_slice(),
            b"[]".as_slice(),
            b"{\"schema\":\"kepik.rust.session/1\"}".as_slice(),
        ] {
            fs::write(&path, raw).unwrap();
            assert_eq!(
                NativeJournal::open(&path).err().unwrap().kind(),
                ErrorKind::InvalidData
            );
            assert_eq!(fs::read(&path).unwrap(), raw);
        }
    }

    #[test]
    fn deleted_native_journal_is_not_recreated_by_existing_handle() {
        let root = tempdir().unwrap();
        let path = root.path().join("events.jsonl");
        fs::write(&path, native_fixture(0, "ev_0", "first")).unwrap();
        let mut journal = NativeJournal::open(&path).unwrap();
        fs::rename(&path, root.path().join("saved.jsonl")).unwrap();
        assert_eq!(journal.refresh().unwrap_err().kind(), ErrorKind::NotFound);
        assert_eq!(journal.events().len(), 1);
        assert_eq!(
            journal.append("assistant", Map::new()).unwrap_err().kind(),
            ErrorKind::NotFound
        );
        assert!(!path.exists());
        assert_eq!(journal.events()[0].event_id, "ev_0");
    }

    #[cfg(unix)]
    #[test]
    fn existing_native_handle_refuses_substituted_journal_and_lock_symlinks() {
        use std::os::unix::fs::symlink;
        let root = tempdir().unwrap();
        let path = root.path().join("events.jsonl");
        fs::write(&path, native_fixture(0, "ev_0", "first")).unwrap();
        let mut journal = NativeJournal::open(&path).unwrap();
        let outside = root.path().join("outside.jsonl");
        fs::rename(&path, &outside).unwrap();
        symlink(&outside, &path).unwrap();
        assert_eq!(
            journal.refresh().unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(
            journal.append("assistant", Map::new()).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(journal.events().len(), 1);
        fs::remove_file(&path).unwrap();
        fs::rename(&outside, &path).unwrap();
        let lock = root.path().join(".native-journal.lock");
        fs::remove_file(&lock).unwrap();
        fs::write(&outside, b"keep lock target").unwrap();
        symlink(&outside, &lock).unwrap();
        assert_eq!(
            journal.append("assistant", Map::new()).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(fs::read(&outside).unwrap(), b"keep lock target");
        assert_eq!(fs::read(&path).unwrap(), native_fixture(0, "ev_0", "first"));
    }

    #[test]
    fn native_process_mutex_registry_unifies_path_aliases_and_releases_idle_entries() {
        let root = tempdir().unwrap();
        let path = root.path().join(".native-journal.lock");
        let first = native_process_lock(&path).unwrap();
        let second = native_process_lock(&root.path().join("./.native-journal.lock")).unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        let weak = Arc::downgrade(&first);
        drop(first);
        drop(second);
        assert!(weak.upgrade().is_none());
        assert!(
            !path.exists(),
            "registry lookup does not create a filesystem lock"
        );
    }

    #[test]
    fn native_turn_lease_is_exclusive_across_handles_and_releases_cleanly() {
        let root = tempdir().unwrap();
        let path = root.path().join("session/events.jsonl");
        NativeJournal::create(&path).unwrap();
        let first = NativeJournal::open(&path).unwrap();
        let second = NativeJournal::open(&path).unwrap();
        let lease = first.try_acquire_turn_lease().unwrap();
        assert!(lease.path().is_file());
        assert_eq!(
            second.try_acquire_turn_lease().unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        // A Windows byte-range lock excludes reads through a second handle.
        let mut record = String::new();
        let mut owner = &lease.file;
        owner.rewind().unwrap();
        owner.read_to_string(&mut record).unwrap();
        assert!(record.contains("acquired_at"));
        let lease_path = lease.path().to_owned();
        drop(lease);
        assert_eq!(fs::read_to_string(lease_path).unwrap(), record);
        let next = second.try_acquire_turn_lease().unwrap();
        drop(next);
    }

    #[cfg(unix)]
    #[test]
    fn native_turn_lease_refuses_a_symlink_without_changing_its_target() {
        use std::os::unix::fs::symlink;
        let root = tempdir().unwrap();
        let path = root.path().join("session/events.jsonl");
        NativeJournal::create(&path).unwrap();
        let outside = root.path().join("outside-lock");
        fs::write(&outside, b"do not overwrite").unwrap();
        symlink(&outside, path.parent().unwrap().join(".turn.lock")).unwrap();
        assert_eq!(
            NativeJournal::open(&path)
                .unwrap()
                .try_acquire_turn_lease()
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(fs::read(&outside).unwrap(), b"do not overwrite");
    }

    #[test]
    fn play_opens_a_native_turn() {
        let root = tempdir().unwrap();
        let path = root.path().join("session/events.jsonl");
        let mut journal = NativeJournal::create(&path).unwrap();
        journal.append("turn_start", Map::new()).unwrap();
        assert!(!journal.turn_is_open());
        let link = Map::from_iter([("continued_from_turn".into(), Value::String("a".into()))]);
        journal.append("turn_start", link).unwrap();
        assert!(journal.turn_is_open());
        journal.append("turn_end", Map::new()).unwrap();
        assert!(!journal.turn_is_open());
    }

    #[test]
    fn native_metadata_snapshot_scratch_and_checkpoint_inspection_are_staged_and_safe() {
        let root = tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let path = root.path().join("session/events.jsonl");
        let mut journal = NativeJournal::create(&path).unwrap();
        journal
            .append(
                "meta",
                Map::from_iter([
                    ("cwd".into(), serde_json::json!(workspace)),
                    ("model".into(), Value::String("first".into())),
                ]),
            )
            .unwrap();
        journal
            .append(
                "meta",
                Map::from_iter([
                    ("model".into(), Value::String("updated".into())),
                    ("future".into(), Value::Bool(true)),
                ]),
            )
            .unwrap();
        journal.append("user", Map::new()).unwrap();
        assert!(journal.turn_is_open());
        assert_eq!(journal.metadata()["model"], "updated");
        assert_eq!(journal.metadata()["future"], true);
        let one = journal.offload("body", b"content").unwrap();
        let two = journal.offload("other", b"content").unwrap();
        assert_eq!(
            one, two,
            "same digest must reuse lexicographically first verified path"
        );
        let checkpoint = path.parent().unwrap().join("ckpt/c4");
        fs::create_dir_all(&checkpoint).unwrap();
        let target = workspace.join("a").to_str().unwrap().to_owned();
        let manifest = serde_json::json!({
            "files":[target], "missing":[], "blobs":{(target.clone()):"blob"},
            "modes":{(target.clone()):33188}, "event_n":3, "inactive":false, "future":{"kept":true}
        });
        fs::write(checkpoint.join("manifest.json"), manifest.to_string()).unwrap();
        fs::write(checkpoint.join("blob"), b"snapshot").unwrap();
        let inspection = journal.inspect_checkpoint(4).unwrap();
        assert!(inspection.restorable);
        assert_eq!(inspection.manifest["future"]["kept"], true);
        fs::remove_file(checkpoint.join("blob")).unwrap();
        let inspection = journal.inspect_checkpoint(4).unwrap();
        assert!(!inspection.restorable);
        assert_eq!(inspection.missing_blobs, vec![target]);
    }

    #[test]
    fn native_checkpoint_records_stable_boundary_modes_missing_and_verified_blobs() {
        let root = tempdir().unwrap();
        let path = root.path().join("session/events.jsonl");
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("a"), b"snapshot").unwrap();
        let mut journal = NativeJournal::create(&path).unwrap();
        let event = journal.append("user", Map::new()).unwrap();
        let before = fs::read(&path).unwrap();
        let id = journal
            .checkpoint(
                &[
                    PathBuf::from("a"),
                    PathBuf::from("a"),
                    PathBuf::from("missing"),
                ],
                Some(&workspace),
            )
            .unwrap();
        assert_eq!(id, 0);
        let inspection = journal.inspect_checkpoint(id).unwrap();
        assert!(inspection.restorable);
        assert_eq!(inspection.manifest["schema"], "kepik.native.checkpoint/1");
        assert_eq!(inspection.manifest["event_n"], 1);
        assert_eq!(inspection.manifest["boundary_event_id"], event.event_id);
        assert_eq!(inspection.manifest["files"].as_array().unwrap().len(), 1);
        assert_eq!(inspection.manifest["missing"].as_array().unwrap().len(), 1);
        let key = workspace.join("a").to_string_lossy().into_owned();
        assert!(inspection.manifest["modes"][&key].as_u64().unwrap() > 0);
        let blob = inspection.manifest["blobs"][&key].as_str().unwrap();
        assert_eq!(blob, sha256_hex(b"snapshot"));
        assert_eq!(
            fs::read(&path).unwrap(),
            before,
            "checkpoint never appends journal events"
        );
        fs::write(
            path.parent().unwrap().join("ckpt/c0").join(blob),
            b"corrupted",
        )
        .unwrap();
        assert!(!journal.inspect_checkpoint(0).unwrap().restorable);
    }

    #[test]
    fn native_checkpoint_inspection_refuses_malformed_targets_and_stable_boundary_drift() {
        let root = tempdir().unwrap();
        let path = root.path().join("session/events.jsonl");
        let mut journal = NativeJournal::create(&path).unwrap();
        journal.append("user", Map::new()).unwrap();
        journal.checkpoint(&[], Some(root.path())).unwrap();
        let manifest_path = path.parent().unwrap().join("ckpt/c0/manifest.json");
        let original: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        for (key, value) in [
            ("boundary_event_id", Value::String("wrong".into())),
            ("inactive", Value::String("false".into())),
            ("missing", serde_json::json!(["relative"])),
            ("modes", Value::Null),
        ] {
            let mut changed = original.clone();
            changed[key] = value;
            fs::write(&manifest_path, changed.to_string()).unwrap();
            assert!(
                !journal.inspect_checkpoint(0).unwrap().restorable,
                "invalid field {key}"
            );
        }
    }

    #[test]
    fn native_checkpoint_refuses_torn_tail_and_allocates_monotone_ids_across_handles() {
        let root = tempdir().unwrap();
        let path = root.path().join("session/events.jsonl");
        let mut first = NativeJournal::create(&path).unwrap();
        first.append("user", Map::new()).unwrap();
        let mut second = NativeJournal::open(&path).unwrap();
        assert_eq!(first.checkpoint(&[], Some(root.path())).unwrap(), 0);
        assert_eq!(second.checkpoint(&[], Some(root.path())).unwrap(), 1);
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{\"schema\":")
            .unwrap();
        let before = fs::read(&path).unwrap();
        assert_eq!(
            second
                .checkpoint(&[], Some(root.path()))
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(!path.parent().unwrap().join("ckpt/c2").exists());
    }

    #[test]
    fn native_session_create_open_distinguish_missing_existing_and_invalid_names() {
        let root = tempdir().unwrap();
        let home = root.path().join("native");
        assert_eq!(
            NativeJournal::open_session(&home, "missing")
                .err()
                .unwrap()
                .kind(),
            ErrorKind::NotFound
        );
        assert!(!home.exists());
        for id in ["", "../escape", "a/b", "a.b"] {
            assert_eq!(
                NativeJournal::create_session(&home, id, Map::new())
                    .err()
                    .unwrap()
                    .kind(),
                ErrorKind::InvalidInput
            );
        }
        assert!(!home.exists());
        let journal = NativeJournal::create_session(
            &home,
            "session-1",
            Map::from_iter([("model".into(), Value::String("native".into()))]),
        )
        .unwrap();
        assert_eq!(journal.metadata()["model"], "native");
        assert_eq!(
            NativeJournal::create_session(&home, "session-1", Map::new())
                .err()
                .unwrap()
                .kind(),
            ErrorKind::AlreadyExists
        );
        assert_eq!(
            NativeJournal::open_session(&home, "session-1")
                .unwrap()
                .events()
                .len(),
            1
        );
    }

    #[test]
    fn native_fork_preserves_event_identity_dense_seq_receipts_and_prefix_metadata() {
        let root = tempdir().unwrap();
        let mut parent = NativeJournal::create_session(
            root.path(),
            "parent",
            Map::from_iter([
                (
                    "cwd".into(),
                    serde_json::json!(root.path().join("workspace")),
                ),
                ("model".into(), Value::String("first".into())),
                ("connection".into(), Value::String("chatgpt".into())),
                ("connection_identity".into(), Value::String("legacy".into())),
            ]),
        )
        .unwrap();
        parent
            .append(
                "user",
                Map::from_iter([("text".into(), Value::String("keep".into()))]),
            )
            .unwrap();
        parent
            .append(
                "steer",
                Map::from_iter([("text".into(), Value::String("do not inherit".into()))]),
            )
            .unwrap();
        let action = parent
            .append(
                "action",
                Map::from_iter([("call_id".into(), Value::String("c1".into()))]),
            )
            .unwrap();
        let result = parent
            .append(
                "tool_result",
                Map::from_iter([
                    ("call_id".into(), Value::String("c1".into())),
                    (
                        "action_id".into(),
                        Value::String(format!("ev:{}", action.seq)),
                    ),
                ]),
            )
            .unwrap();
        let boundary = parent.events().len();
        parent
            .append(
                "meta",
                Map::from_iter([("model".into(), Value::String("future".into()))]),
            )
            .unwrap();
        parent.append("subagent_spawn", Map::new()).unwrap();
        let before = fs::read(&parent.path).unwrap();
        let child = parent.fork("child", Some(boundary)).unwrap();
        assert_eq!(child.metadata()["connection"], "chatgpt");
        assert!(!child.events()[0]
            .payload
            .contains_key("connection_identity"));
        assert_eq!(
            child.metadata()["model"],
            "first",
            "future metadata cannot leak into a prefix fork"
        );
        assert_eq!(child.metadata()["parent"], "parent");
        assert!(child
            .events()
            .iter()
            .enumerate()
            .all(|(index, event)| event.seq == index as u64));
        assert!(!child
            .events()
            .iter()
            .any(|event| matches!(event.kind.as_str(), "steer" | "subagent_spawn")));
        let inherited_action = child
            .events()
            .iter()
            .find(|event| event.event_id == action.event_id)
            .unwrap();
        let inherited_result = child
            .events()
            .iter()
            .find(|event| event.event_id == result.event_id)
            .unwrap();
        assert_eq!(
            inherited_result.payload["action_id"],
            format!("ev:{}", inherited_action.seq)
        );
        assert!(!child.turn_is_open());
        assert_eq!(child.events().last().unwrap().payload["reason"], "fork");
        assert_eq!(fs::read(&parent.path).unwrap(), before);
        assert_eq!(
            parent.fork("child", None).err().unwrap().kind(),
            ErrorKind::AlreadyExists
        );
        assert_eq!(
            parent.fork("outside", Some(999)).err().unwrap().kind(),
            ErrorKind::InvalidInput
        );
        assert!(!root.path().join("sessions/outside").exists());
    }

    #[test]
    fn native_pending_restore_intent_blocks_new_mutation_and_turn_ownership() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "parent", Map::new()).unwrap();
        let before = fs::read(&journal.path).unwrap();
        let intent = journal.path.parent().unwrap().join(".restore-intent.json");
        fs::write(&intent, b"preserve unresolved restore").unwrap();
        assert_eq!(
            journal.append("user", Map::new()).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(
            journal
                .checkpoint(&[], Some(root.path()))
                .unwrap_err()
                .kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(
            journal.fork("child", None).err().unwrap().kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(
            journal.try_acquire_turn_lease().unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        journal.refresh().unwrap();
        assert_eq!(fs::read(&journal.path).unwrap(), before);
        assert_eq!(fs::read(&intent).unwrap(), b"preserve unresolved restore");
        assert!(!root.path().join("sessions/child").exists());
        assert!(!journal.path.parent().unwrap().join("ckpt").exists());
    }

    #[test]
    fn native_fork_refuses_unsafe_positional_workstate_before_creating_child() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "parent", Map::new()).unwrap();
        journal.append("user", Map::new()).unwrap();
        journal.append("steer", Map::new()).unwrap();
        journal
            .append(
                "held",
                serde_json::json!({"path":"a","watermark":3,"wseq":42})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        let before = fs::read(&journal.path).unwrap();
        assert_eq!(
            journal.fork("child", None).err().unwrap().kind(),
            ErrorKind::Unsupported
        );
        assert!(!root.path().join("sessions/child").exists());
        assert_eq!(fs::read(&journal.path).unwrap(), before);
    }

    #[test]
    fn native_fork_refuses_test_prompt_and_missing_absolute_cwd_before_child_creation() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(
            root.path(),
            "parent",
            Map::from_iter([(
                "cwd".into(),
                serde_json::json!(root.path().join("workspace/project")),
            )]),
        )
        .unwrap();
        journal
            .append(
                "user",
                Map::from_iter([("text".into(), Value::String("hello world".into()))]),
            )
            .unwrap();
        let before = fs::read(&journal.path).unwrap();
        assert_eq!(
            journal.fork("child", None).err().unwrap().kind(),
            ErrorKind::PermissionDenied
        );
        assert!(!root.path().join("sessions/child").exists());
        assert_eq!(fs::read(&journal.path).unwrap(), before);
        let mut bad = NativeJournal::create_session(
            root.path(),
            "bad",
            Map::from_iter([("cwd".into(), Value::String("relative".into()))]),
        )
        .unwrap();
        bad.append(
            "user",
            Map::from_iter([("text".into(), Value::String("real task".into()))]),
        )
        .unwrap();
        assert_eq!(
            bad.fork("bad-child", None).err().unwrap().kind(),
            ErrorKind::InvalidData
        );
        assert!(!root.path().join("sessions/bad-child").exists());
    }

    #[cfg(unix)]
    #[test]
    fn native_artifact_directories_refuse_symlink_redirection() {
        use std::os::unix::fs::symlink;
        let root = tempdir().unwrap();
        let path = root.path().join("session/events.jsonl");
        let mut journal = NativeJournal::create(&path).unwrap();
        let outside = root.path().join("outside");
        fs::create_dir(&outside).unwrap();
        symlink(&outside, path.parent().unwrap().join("scratch")).unwrap();
        assert_eq!(
            journal.offload("body", b"content").unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        symlink(&outside, path.parent().unwrap().join("ckpt")).unwrap();
        assert_eq!(
            journal
                .checkpoint(&[], Some(root.path()))
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidData
        );
        assert!(fs::read_dir(&outside).unwrap().next().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn native_scratch_and_checkpoint_inspection_refuse_symlinked_evidence() {
        use std::os::unix::fs::symlink;
        let root = tempdir().unwrap();
        let path = root.path().join("session/events.jsonl");
        let journal = NativeJournal::create(&path).unwrap();
        let scratch = path.parent().unwrap().join("scratch");
        fs::create_dir(&scratch).unwrap();
        let outside = root.path().join("outside");
        fs::write(&outside, b"outside").unwrap();
        let digest = sha256_hex(b"body");
        symlink(
            &outside,
            scratch.join(format!("body-{}.txt", &digest[..24])),
        )
        .unwrap();
        assert_eq!(
            journal.offload("body", b"body").unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        let checkpoint = path.parent().unwrap().join("ckpt/c0");
        fs::create_dir_all(&checkpoint).unwrap();
        symlink(&outside, checkpoint.join("manifest.json")).unwrap();
        assert_eq!(
            journal.inspect_checkpoint(0).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(fs::read(&outside).unwrap(), b"outside");
    }

    #[test]
    fn concurrent_writers_allocate_dense_unique_sequences() {
        let root = tempdir().unwrap();
        let path = root.path().join("session/events.jsonl");
        NativeJournal::create(&path).unwrap();
        let barrier = Arc::new(Barrier::new(3));
        let mut handles = Vec::new();
        for writer in 0..2 {
            let path = path.clone();
            let barrier = barrier.clone();
            handles.push(thread::spawn(move || {
                let mut journal = NativeJournal::open(path).unwrap();
                barrier.wait();
                for item in 0..25 {
                    journal
                        .append(
                            "test",
                            Map::from_iter([
                                ("writer".into(), Value::from(writer)),
                                ("item".into(), Value::from(item)),
                            ]),
                        )
                        .unwrap();
                }
            }));
        }
        barrier.wait();
        for handle in handles {
            handle.join().unwrap();
        }
        let journal = NativeJournal::open(&path).unwrap();
        assert_eq!(journal.events().len(), 50);
        let ids = journal
            .events()
            .iter()
            .map(|event| event.event_id.as_str())
            .collect::<HashSet<_>>();
        assert_eq!(ids.len(), 50);
        assert!(journal
            .events()
            .iter()
            .enumerate()
            .all(|(index, event)| event.seq == index as u64));
    }

    #[test]
    fn rejects_sequence_gaps_and_duplicate_ids() {
        let root = tempdir().unwrap();
        let path = root.path().join("events.jsonl");
        let event = |seq, id: &str| {
            serde_json::json!({
                "schema": SCHEMA,
                "seq": seq,
                "event_id": id,
                "ts": 1.0,
                "kind": "test",
                "payload": {},
            })
        };
        fs::write(
            &path,
            format!("{}\n{}\n", event(0, "same"), event(2, "same")),
        )
        .unwrap();
        let error = NativeJournal::open(&path).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
    }

    #[test]
    fn unknown_envelope_fields_survive_refresh() {
        let root = tempdir().unwrap();
        let path = root.path().join("events.jsonl");
        fs::write(
            &path,
            concat!(
                "{\"schema\":\"kepik.rust.session/1\",\"seq\":0,\"event_id\":\"ev_0\",",
                "\"ts\":1.0,\"kind\":\"future\",\"payload\":{},\"future_field\":{\"kept\":true}}\n"
            ),
        )
        .unwrap();
        let mut journal = NativeJournal::open(&path).unwrap();
        assert_eq!(journal.events()[0].extra["future_field"]["kept"], true);
        journal.refresh().unwrap();
        assert_eq!(journal.events()[0].extra["future_field"]["kept"], true);
    }

    #[test]
    fn torn_tail_is_archived_before_append() {
        let root = tempdir().unwrap();
        let path = root.path().join("session/events.jsonl");
        let mut journal = NativeJournal::create(&path).unwrap();
        journal.append("first", Map::new()).unwrap();
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{\"schema\":")
            .unwrap();
        let mut reopened = NativeJournal::open(&path).unwrap();
        assert_eq!(reopened.warnings().len(), 1);
        reopened.append("second", Map::new()).unwrap();
        let verified = NativeJournal::open(&path).unwrap();
        assert_eq!(verified.events().len(), 2);
        assert!(fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .any(|entry| entry
                .file_name()
                .to_string_lossy()
                .starts_with("torn-native-")));
    }

    #[test]
    fn imports_have_deterministic_event_and_migration_ids() {
        let root = tempdir().unwrap();
        let source = root.path().join("legacy.jsonl");
        fs::write(
            &source,
            b"{\"n\":0,\"ts\":1,\"kind\":\"user\",\"text\":\"same\"}\n",
        )
        .unwrap();
        let first = root.path().join("first");
        let second = root.path().join("second");
        let first_manifest = import_legacy(&source, &first).unwrap();
        let second_manifest = import_legacy(&source, &second).unwrap();
        assert_eq!(first_manifest.migration_id, second_manifest.migration_id);
        let first_events = NativeJournal::open(first.join("events.jsonl")).unwrap();
        let second_events = NativeJournal::open(second.join("events.jsonl")).unwrap();
        assert_eq!(
            first_events.events()[0].event_id,
            second_events.events()[0].event_id
        );
    }

    #[test]
    fn dry_run_import_predicts_exact_apply_manifest_and_writes_nothing() {
        let root = tempdir().unwrap();
        let source = root.path().join("legacy.jsonl");
        fs::write(
            &source,
            br#"{"n":0,"ts":1,"kind":"user","text":"hello","future":{"kept":true}}
{"n":1,"ts":2,"kind":"assistant","text":"answer"}
"#,
        )
        .unwrap();
        let source_before = fs::read(&source).unwrap();
        let destination = root.path().join("native");
        let plan = dry_run_legacy_import(&source, &destination).unwrap();
        assert_eq!(plan.schema, "kepik.rust.migration-plan/1");
        assert!(plan.dry_run);
        assert!(!plan.mutation_performed);
        assert_eq!(plan.mode, "import");
        assert!(!plan.destination_exists);
        assert_eq!(plan.predicted_disposition, StageDisposition::Created);
        assert!(plan.predicted_manifest.created_at.is_none());
        // Nothing was created: no destination, no staging directory.
        assert!(!destination.exists());
        assert!(!root.path().join("native.staging").exists());
        assert_eq!(fs::read(&source).unwrap(), source_before);

        let applied = import_legacy(&source, &destination).unwrap();
        let mut predicted = plan.predicted_manifest.clone();
        predicted.created_at = applied.created_at;
        assert_eq!(predicted, applied);
        // The predicted native hash is EXACT, not approximate.
        assert_eq!(
            applied.native_sha256,
            Some(sha256_hex(
                &fs::read(destination.join("events.jsonl")).unwrap()
            ))
        );
        assert_eq!(fs::read(&source).unwrap(), source_before);
    }

    #[test]
    fn dry_run_import_refuses_existing_destination_like_apply() {
        let root = tempdir().unwrap();
        let source = root.path().join("legacy.jsonl");
        fs::write(&source, b"{\"n\":0,\"ts\":1,\"kind\":\"user\"}\n").unwrap();
        let destination = root.path().join("native");
        fs::create_dir(&destination).unwrap();
        let dry_error = dry_run_legacy_import(&source, &destination).unwrap_err();
        let apply_error = import_legacy(&source, &destination).unwrap_err();
        assert_eq!(dry_error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(dry_error.to_string(), apply_error.to_string());
        assert!(destination.is_dir());
        assert!(fs::read_dir(&destination).unwrap().next().is_none());
    }

    #[test]
    fn dry_run_stage_predicts_reuse_without_mutation() {
        let root = tempdir().unwrap();
        let source = root.path().join("legacy.jsonl");
        fs::write(&source, b"{\"n\":0,\"ts\":1,\"kind\":\"user\"}\n").unwrap();
        let destination = root.path().join("native");
        let staged = stage_legacy_session(&source, &destination).unwrap();
        let manifest_before = fs::read(destination.join("migration.json")).unwrap();
        let journal_before = fs::read(destination.join("events.jsonl")).unwrap();
        let entries_before: Vec<_> = fs::read_dir(&destination)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        let plan = dry_run_legacy_stage(&source, &destination).unwrap();
        assert_eq!(plan.mode, "stage");
        assert!(plan.destination_exists);
        assert_eq!(plan.predicted_disposition, StageDisposition::Reused);
        assert_eq!(plan.predicted_manifest, staged.manifest);
        assert!(!plan.mutation_performed);
        assert_eq!(
            fs::read(destination.join("migration.json")).unwrap(),
            manifest_before
        );
        assert_eq!(
            fs::read(destination.join("events.jsonl")).unwrap(),
            journal_before
        );
        let entries_after: Vec<_> = fs::read_dir(&destination)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(entries_before, entries_after);
    }

    #[test]
    fn dry_run_stage_predicts_source_drift_refusal() {
        let root = tempdir().unwrap();
        let source = root.path().join("legacy.jsonl");
        fs::write(&source, b"{\"n\":0,\"ts\":1,\"kind\":\"user\"}\n").unwrap();
        let destination = root.path().join("native");
        stage_legacy_session(&source, &destination).unwrap();
        fs::write(
            &source,
            b"{\"n\":0,\"ts\":1,\"kind\":\"user\",\"text\":\"drift\"}\n",
        )
        .unwrap();
        let dry_error = dry_run_legacy_stage(&source, &destination).unwrap_err();
        let apply_error = stage_legacy_session(&source, &destination).unwrap_err();
        assert_eq!(dry_error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(dry_error.to_string(), apply_error.to_string());
    }

    #[test]
    fn dry_run_stage_reuse_prediction_defers_verification_to_apply() {
        // Documented boundary: the reuse prediction checks the manifest and
        // source fingerprint only. Journal verification runs at apply time,
        // so a corrupted destination with intact evidence predicts "reused"
        // while apply refuses. This pins that intentional split.
        let root = tempdir().unwrap();
        let source = root.path().join("legacy.jsonl");
        fs::write(&source, b"{\"n\":0,\"ts\":1,\"kind\":\"user\"}\n").unwrap();
        let destination = root.path().join("native");
        stage_legacy_session(&source, &destination).unwrap();
        let native = destination.join("events.jsonl");
        let mut event: Value = serde_json::from_slice(
            fs::read(&native)
                .unwrap()
                .split_inclusive(|b| *b == b'\n')
                .next()
                .unwrap(),
        )
        .unwrap();
        event["payload"]["text"] = Value::String("corrupted".into());
        fs::write(&native, format!("{event}\n")).unwrap();

        let plan = dry_run_legacy_stage(&source, &destination).unwrap();
        assert_eq!(plan.predicted_disposition, StageDisposition::Reused);
        assert!(!plan.mutation_performed);
        let apply_error = stage_legacy_session(&source, &destination).unwrap_err();
        assert_eq!(apply_error.kind(), ErrorKind::InvalidData);
        assert_eq!(
            apply_error.to_string(),
            "staged native session failed verification"
        );
    }

    #[test]
    fn dry_run_import_is_deterministic() {
        let root = tempdir().unwrap();
        let source = root.path().join("legacy.jsonl");
        fs::write(
            &source,
            b"{\"n\":0,\"ts\":1,\"kind\":\"user\",\"text\":\"same\"}\n",
        )
        .unwrap();
        let destination = root.path().join("native");
        let first = dry_run_legacy_import(&source, &destination).unwrap();
        let second = dry_run_legacy_import(&source, &destination).unwrap();
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&second).unwrap()
        );
        assert!(!destination.exists());
    }

    #[test]
    fn dry_run_never_creates_source_turn_lock() {
        let root = tempdir().unwrap();
        let session = root.path().join("session");
        fs::create_dir(&session).unwrap();
        let source = session.join("events.jsonl");
        fs::write(&source, b"{\"n\":0,\"ts\":1,\"kind\":\"user\"}\n").unwrap();
        let destination = root.path().join("native");
        dry_run_legacy_import(&source, &destination).unwrap();
        dry_run_legacy_stage(&source, &destination).unwrap();
        assert!(!session.join(".turn.lock").exists());
        let entries: Vec<_> = fs::read_dir(&session)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(entries, vec![std::ffi::OsString::from("events.jsonl")]);
    }

    #[test]
    fn dry_run_import_predicts_torn_line_warnings() {
        let root = tempdir().unwrap();
        let source = root.path().join("legacy.jsonl");
        fs::write(
            &source,
            b"{\"n\":0,\"ts\":1,\"kind\":\"user\"}\n{\"n\":1,\"ts\":2,\"kind\":\"assis",
        )
        .unwrap();
        let destination = root.path().join("native");
        let plan = dry_run_legacy_import(&source, &destination).unwrap();
        assert_eq!(plan.predicted_manifest.event_count, 1);
        assert_eq!(plan.predicted_manifest.warning_count, 1);
        assert_eq!(plan.predicted_manifest.warnings[0].kind, "torn_final_line");
        let applied = import_legacy(&source, &destination).unwrap();
        assert_eq!(plan.predicted_manifest.warnings, applied.warnings);
        assert_eq!(plan.predicted_manifest.native_sha256, applied.native_sha256);
    }

    #[test]
    fn staged_adoption_is_idempotent_only_for_identical_source_bytes() {
        let root = tempdir().unwrap();
        let source = root.path().join("legacy.jsonl");
        fs::write(
            &source,
            b"{\"n\":0,\"ts\":1,\"kind\":\"user\",\"text\":\"hello\"}\n",
        )
        .unwrap();
        let destination = root.path().join("staged");
        let first = stage_legacy_session(&source, &destination).unwrap();
        assert_eq!(first.disposition, StageDisposition::Created);
        assert!(first.verification.valid);
        let second = stage_legacy_session(&source, &destination).unwrap();
        assert_eq!(second.disposition, StageDisposition::Reused);
        assert_eq!(second.manifest.migration_id, first.manifest.migration_id);

        fs::write(
            &source,
            b"{\"n\":0,\"ts\":1,\"kind\":\"user\",\"text\":\"changed\"}\n",
        )
        .unwrap();
        let error = stage_legacy_session(&source, &destination).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert!(error.to_string().contains("changed"));
    }

    #[test]
    fn verification_detects_source_drift_without_modifying_native_copy() {
        let root = tempdir().unwrap();
        let source = root.path().join("legacy.jsonl");
        fs::write(
            &source,
            b"{\"n\":0,\"ts\":1,\"kind\":\"user\",\"text\":\"hello\"}\n",
        )
        .unwrap();
        let destination = root.path().join("staged");
        stage_legacy_session(&source, &destination).unwrap();
        let before = fs::read(destination.join("events.jsonl")).unwrap();

        fs::write(
            &source,
            b"{\"n\":0,\"ts\":1,\"kind\":\"user\",\"text\":\"changed\"}\n",
        )
        .unwrap();
        let verification = verify_native_session(&destination).unwrap();
        assert!(!verification.valid);
        assert_eq!(verification.source_sha256_matches, Some(false));
        assert_eq!(fs::read(destination.join("events.jsonl")).unwrap(), before);
    }

    #[test]
    fn staged_root_is_idempotent_and_detects_source_tree_drift() {
        let root = tempdir().unwrap();
        let source = root.path().join("legacy-root");
        let session = source.join("sessions/s1");
        fs::create_dir_all(&session).unwrap();
        fs::write(
            session.join("events.jsonl"),
            b"{\"n\":0,\"ts\":1,\"kind\":\"user\",\"text\":\"hello\"}\n",
        )
        .unwrap();
        fs::write(source.join("settings.json"), b"{\"theme\":\"dark\"}\n").unwrap();
        let destination = root.path().join("native-root");

        let first = stage_legacy_root(&source, &destination).unwrap();
        assert_eq!(first.disposition, StageDisposition::Created);
        assert!(first.verification.valid);
        assert_eq!(first.verification.actual_session_count, 1);

        let second = stage_legacy_root(&source, &destination).unwrap();
        assert_eq!(second.disposition, StageDisposition::Reused);
        assert_eq!(second.manifest.migration_id, first.manifest.migration_id);

        fs::write(source.join("settings.json"), b"{\"theme\":\"light\"}\n").unwrap();
        let verification = verify_native_root(&destination).unwrap();
        assert!(!verification.valid);
        assert_eq!(verification.source_tree_sha256_matches, Some(false));
        let error = stage_legacy_root(&source, &destination).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    }

    #[cfg(windows)]
    #[test]
    fn root_conversion_syncs_readonly_copies_without_changing_the_source() {
        let root = tempdir().unwrap();
        let source = root.path().join("source");
        let destination = root.path().join("native");
        fs::create_dir(&source).unwrap();
        let original = source.join("notes.txt");
        fs::write(&original, b"immutable").unwrap();
        let writable = fs::metadata(&original).unwrap().permissions();
        let mut readonly = writable.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&original, readonly).unwrap();
        migrate_root(&source, &destination).unwrap();
        assert!(verify_native_root(&destination).unwrap().valid);
        for path in [original, destination.join("notes.txt")] {
            assert_eq!(fs::read(&path).unwrap(), b"immutable");
            assert!(fs::metadata(&path).unwrap().permissions().readonly());
            fs::set_permissions(path, writable.clone()).unwrap();
        }
    }

    #[test]
    fn root_conversion_preserves_user_lockfiles_tmp_files_and_detects_artifact_tampering() {
        let root = tempdir().unwrap();
        let source = root.path().join("source");
        let session = source.join("sessions/s1");
        let workspace = source.join("workspace/project");
        fs::create_dir_all(&session).unwrap();
        fs::create_dir_all(&workspace).unwrap();
        fs::write(
            session.join("events.jsonl"),
            b"{\"n\":0,\"kind\":\"user\",\"text\":\"keep\"}\n",
        )
        .unwrap();
        fs::write(session.join(".journal.lock"), b"runtime").unwrap();
        fs::write(workspace.join("Cargo.lock"), b"user lockfile").unwrap();
        fs::write(workspace.join("notes.tmp"), b"user draft").unwrap();
        let destination = root.path().join("native");
        let manifest = migrate_root(&source, &destination).unwrap();
        assert_eq!(
            fs::read(destination.join("workspace/project/Cargo.lock")).unwrap(),
            b"user lockfile"
        );
        assert_eq!(
            fs::read(destination.join("workspace/project/notes.tmp")).unwrap(),
            b"user draft"
        );
        assert!(!destination.join("sessions/s1/.journal.lock").exists());
        assert!(manifest
            .artifacts
            .iter()
            .any(|artifact| artifact.path.ends_with("Cargo.lock")));
        assert!(verify_native_root(&destination).unwrap().valid);
        fs::write(destination.join("workspace/project/notes.tmp"), b"altered").unwrap();
        let verified = verify_native_root(&destination).unwrap();
        assert!(!verified.valid);
        assert!(verified
            .warnings
            .iter()
            .any(|warning| warning.contains("artifact")));
        assert_eq!(
            fs::read(workspace.join("notes.tmp")).unwrap(),
            b"user draft"
        );
    }

    #[test]
    fn root_conversion_refuses_uncheckpointed_wal_and_nested_destination_before_writes() {
        let root = tempdir().unwrap();
        let source = root.path().join("source");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("memory.sqlite3"), b"database").unwrap();
        fs::write(source.join("memory.sqlite3-wal"), b"pending user data").unwrap();
        let destination = root.path().join("native");
        assert_eq!(
            migrate_root(&source, &destination).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        assert!(!destination.exists());
        assert!(!destination.with_extension("staging").exists());
        assert_eq!(
            fs::read(source.join("memory.sqlite3-wal")).unwrap(),
            b"pending user data"
        );
        let nested = source.join("new/subtree/native");
        assert_eq!(
            migrate_root(&source, &nested).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        assert!(!source.join("new").exists());
    }

    #[cfg(unix)]
    #[test]
    fn root_conversion_records_symlink_target_without_following_it() {
        use std::os::unix::fs::symlink;
        let root = tempdir().unwrap();
        let source = root.path().join("source");
        fs::create_dir_all(&source).unwrap();
        symlink("missing-original-target", source.join("pointer")).unwrap();
        let destination = root.path().join("native");
        migrate_root(&source, &destination).unwrap();
        assert!(verify_native_root(&destination).unwrap().valid);
        fs::remove_file(destination.join("pointer")).unwrap();
        symlink("different-target", destination.join("pointer")).unwrap();
        assert!(!verify_native_root(&destination).unwrap().valid);
    }

    #[cfg(unix)]
    #[test]
    fn root_conversion_remaps_internal_absolute_symlink_but_preserves_external_links() {
        use std::os::unix::fs::symlink;
        let root = tempdir().unwrap();
        let source = root.path().join("source");
        fs::create_dir_all(source.join("workspace")).unwrap();
        fs::write(source.join("workspace/body"), b"retained").unwrap();
        let external = root.path().join("external");
        fs::write(&external, b"external").unwrap();
        symlink(
            source.join("workspace/body"),
            source.join("absolute-pointer"),
        )
        .unwrap();
        symlink("workspace/body", source.join("relative-pointer")).unwrap();
        symlink(&external, source.join("external-pointer")).unwrap();
        let destination = root.path().join("native");
        migrate_root(&source, &destination).unwrap();
        assert_eq!(
            fs::read_link(destination.join("absolute-pointer")).unwrap(),
            destination.join("workspace/body")
        );
        assert_eq!(
            fs::read_link(destination.join("relative-pointer")).unwrap(),
            PathBuf::from("workspace/body")
        );
        assert_eq!(
            fs::read_link(destination.join("external-pointer")).unwrap(),
            external
        );
        fs::rename(&source, root.path().join("original-backup")).unwrap();
        assert_eq!(
            fs::read(destination.join("absolute-pointer")).unwrap(),
            b"retained"
        );
        assert_eq!(
            fs::read(destination.join("relative-pointer")).unwrap(),
            b"retained"
        );
        assert!(verify_native_root(&destination).unwrap().valid);
    }

    #[test]
    fn root_conversion_maps_checkpoint_targets_and_preserves_original_manifests_and_blobs() {
        let root = tempdir().unwrap();
        let source = root.path().join("source");
        let checkpoint = source.join("sessions/s1/ckpt/c7");
        fs::create_dir_all(&checkpoint).unwrap();
        fs::create_dir_all(source.join("workspace")).unwrap();
        fs::write(
            source.join("sessions/s1/events.jsonl"),
            b"{\"n\":0,\"kind\":\"user\",\"text\":\"keep\"}\n",
        )
        .unwrap();
        let internal = source
            .join("workspace/target.txt")
            .to_string_lossy()
            .into_owned();
        let absent = source
            .join("workspace/new.txt")
            .to_string_lossy()
            .into_owned();
        let external = root
            .path()
            .join("external-target.txt")
            .to_string_lossy()
            .into_owned();
        let mut blobs = Map::new();
        blobs.insert(internal.clone(), Value::String("internal-blob".into()));
        blobs.insert(external.clone(), Value::String("external-blob".into()));
        let mut modes = Map::new();
        modes.insert(internal.clone(), Value::from(0o100640));
        modes.insert(external.clone(), Value::from(0o100600));
        let original = serde_json::json!({"files":[internal,external],"missing":[absent],
            "blobs":blobs,"modes":modes,"cwd":source.join("workspace"),
            "event_n":1,"inactive":true,"future":{"kept":true}});
        let original_bytes = serde_json::to_vec(&original).unwrap();
        fs::write(checkpoint.join("manifest.json"), &original_bytes).unwrap();
        fs::write(checkpoint.join("internal-blob"), b"internal snapshot").unwrap();
        fs::write(checkpoint.join("external-blob"), b"external snapshot").unwrap();
        let destination = root.path().join("native");
        let manifest = migrate_root(&source, &destination).unwrap();
        assert_eq!(manifest.checkpoint_mappings.len(), 1);
        let converted = destination.join("sessions/s1/ckpt/c7");
        let mapped: Value =
            serde_json::from_slice(&fs::read(converted.join("manifest.json")).unwrap()).unwrap();
        let mapped_path = destination
            .join("workspace/target.txt")
            .to_string_lossy()
            .into_owned();
        assert_eq!(mapped["files"][0], mapped_path);
        assert_eq!(mapped["files"][1], external);
        assert_eq!(mapped["blobs"][&mapped_path], "internal-blob");
        assert_eq!(mapped["modes"][&mapped_path], 0o100640);
        assert_eq!(mapped["inactive"], true);
        assert_eq!(mapped["event_n"], 1);
        assert_eq!(mapped["future"]["kept"], true);
        assert_eq!(
            fs::read(converted.join("migration-source-manifest.json")).unwrap(),
            original_bytes
        );
        assert_eq!(
            fs::read(checkpoint.join("manifest.json")).unwrap(),
            original_bytes
        );
        assert_eq!(
            fs::read(converted.join("internal-blob")).unwrap(),
            b"internal snapshot"
        );
        assert!(verify_native_root(&destination).unwrap().valid);
        fs::rename(&source, root.path().join("original-backup")).unwrap();
        assert!(verify_native_root(&destination).unwrap().valid);
    }

    #[test]
    fn imported_project_slug_matches_ascii_namespace_and_unknown_mapping_is_rejected() {
        use sha1::{Digest, Sha1};
        let cwd = "/workspace/project name";
        let digest = format!("{:x}", Sha1::digest(cwd.as_bytes()));
        assert_eq!(
            imported_project_slug(cwd),
            format!("project-name-{}", &digest[..6])
        );
        let root = tempdir().unwrap();
        let source = root.path().join("source");
        fs::create_dir(&source).unwrap();
        let destination = root.path().join("native");
        migrate_root(&source, &destination).unwrap();
        let manifest_path = destination.join("MIGRATION.json");
        let mut manifest: RootMigrationManifest =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        manifest.project_memory_mappings.push(ProjectMemoryMapping {
            source_project_root: "/source/project".into(),
            native_project_root: "/unrelated/project".into(),
            database_path: "memory/other/memory.sqlite3".into(),
        });
        atomic_json(&manifest_path, &manifest).unwrap();
        let verification = verify_native_root(&destination).unwrap();
        assert!(!verification.valid);
        assert!(verification
            .warnings
            .iter()
            .any(|warning| warning.contains("namespace mappings")));
    }

    #[test]
    fn checkpoint_conversion_materializes_old_blob_names_before_path_mapping() {
        let mapping = ArtifactPathMapping {
            source_root: "/old-root".into(),
            destination_root: "/new-root".into(),
        };
        let original =
            serde_json::json!({"files":["/old-root/workspace/a"],"missing":[],"event_n":0});
        let converted = remap_checkpoint_manifest(original, &mapping).unwrap();
        assert_eq!(converted["files"][0], "/new-root/workspace/a");
        assert_eq!(
            converted["blobs"]["/new-root/workspace/a"],
            "old-root__workspace__a"
        );
        assert_eq!(
            mapped_root_path("/old-root-name/a", &mapping).unwrap(),
            "/old-root-name/a"
        );
        assert!(mapped_root_path("/old-root/../outside", &mapping).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn imported_windows_paths_match_only_safe_local_drive_spellings() {
        let mapping = ArtifactPathMapping {
            source_root: r"\\?\C:\old-root".into(),
            destination_root: r"\\?\C:\new-root".into(),
        };
        for path in [r"C:\old-root\file", r"\\?\C:\old-root\file"] {
            assert_eq!(
                mapped_root_path(path, &mapping).unwrap(),
                r"C:\new-root\file"
            );
        }
        for path in [r"C:\old-root\..\escape", r"C:\old-root\D:\escape"] {
            assert!(mapped_root_path(path, &mapping).is_err());
        }
        for path in [
            r"D:\old-root\file",
            "/old-root/file",
            r"C:\old-root-more\file",
        ] {
            assert_eq!(mapped_root_path(path, &mapping).unwrap(), path);
        }
        assert_eq!(
            imported_project_slug("C:/Mixed/Project"),
            imported_project_slug(r"c:\mixed\project")
        );
    }

    #[test]
    fn empty_root_conversion_has_an_explicit_verifiable_inventory() {
        let root = tempdir().unwrap();
        let source = root.path().join("empty");
        fs::create_dir_all(&source).unwrap();
        let destination = root.path().join("native");
        let staged = stage_legacy_root(&source, &destination).unwrap();
        assert!(staged.manifest.artifacts.is_empty());
        assert!(staged.verification.valid);
        assert!(!staged.verification.runtime_ready);
        assert!(!staged.verification.activation_performed);
    }

    #[test]
    fn inspection_reports_missing_structured_artifacts_without_mutation() {
        let root = tempdir().unwrap();
        fs::create_dir_all(root.path().join("scratch")).unwrap();
        fs::write(root.path().join("scratch/present.txt"), b"kept").unwrap();
        let source = root.path().join("events.jsonl");
        let bytes = concat!(
            "{\"n\":0,\"kind\":\"tool_result\",\"content_ref\":\"scratch/present.txt\"}\n",
            "{\"n\":1,\"kind\":\"episode\",\"source\":\"scratch/missing.json\"}\n",
            "{\"n\":2,\"kind\":\"future\",\"nested\":{\"report_path\":\"scratch/report.txt\"},\"text\":\"scratch/prose-not-a-pointer.txt\"}\n"
        ).as_bytes();
        fs::write(&source, bytes).unwrap();
        let inspected = inspect_legacy(&source).unwrap();
        assert_eq!(
            inspected.missing_artifacts,
            vec!["scratch/missing.json", "scratch/report.txt"]
        );
        assert_eq!(fs::read(&source).unwrap(), bytes);
        assert!(!root.path().join("scratch/missing.json").exists());
    }

    #[test]
    fn inspection_recognizes_every_deepthink_legacy_kind() {
        let root = tempdir().unwrap();
        let source = root.path().join("events.jsonl");
        let kinds = [
            "dt_phase",
            "dt_candidate",
            "dt_probe",
            "dt_lemma",
            "dt_verify",
            "dt_score",
            "dt_route",
            "dt_diversify",
            "dt_critique",
            "dt_revise",
        ];
        let mut lines = String::new();
        for (index, kind) in kinds.iter().enumerate() {
            lines.push_str(&format!("{{\"n\":{index},\"kind\":\"{kind}\"}}\n"));
        }
        lines.push_str("{\"n\":10,\"kind\":\"future_kind\"}\n");
        fs::write(&source, lines).unwrap();
        let inspected = inspect_legacy(&source).unwrap();
        // Only the genuinely unknown kind is reported; every DeepThink kind is
        // recognized without changing the events.
        assert_eq!(inspected.unknown_kinds, vec!["future_kind"]);
        assert_eq!(inspected.event_count, 11);
    }

    #[test]
    fn root_conversion_remaps_only_structured_artifact_pointers_and_retains_original_events() {
        let root = tempdir().unwrap();
        let source = root.path().join("source");
        let session = source.join("sessions/s1");
        fs::create_dir_all(session.join("scratch")).unwrap();
        let artifact = session.join("scratch").join("body.txt");
        fs::write(&artifact, b"retained body").unwrap();
        let original = serde_json::json!({"n":0,"kind":"tool_result","content_ref":artifact,
            "meta":{"report_path":artifact},"items":[{"content_ref":artifact}],
            "media":[{"type":"image","path":artifact,"data":"opaque"}],"text":format!("read {}",artifact.display()),
            "arguments":{"source":artifact}});
        let bytes = format!("{original}\n");
        fs::write(session.join("events.jsonl"), &bytes).unwrap();
        let destination = root.path().join("native");
        migrate_root(&source, &destination).unwrap();
        let native = NativeJournal::open(destination.join("sessions/s1/events.jsonl")).unwrap();
        let event = &native.events()[0];
        let new_artifact = destination
            .join("sessions/s1")
            .join("scratch")
            .join("body.txt");
        assert_eq!(
            event.payload["content_ref"],
            new_artifact.to_string_lossy().as_ref()
        );
        assert_eq!(
            event.payload["meta"]["report_path"],
            new_artifact.to_string_lossy().as_ref()
        );
        assert_eq!(
            event.payload["items"][0]["content_ref"],
            new_artifact.to_string_lossy().as_ref()
        );
        assert_eq!(
            event.payload["media"][0]["path"],
            new_artifact.to_string_lossy().as_ref()
        );
        assert_eq!(event.payload["media"][0]["data"], "opaque");
        assert_eq!(
            event.payload["arguments"]["source"],
            original["arguments"]["source"]
        );
        assert_eq!(event.payload["text"], original["text"]);
        assert_eq!(event.legacy.as_ref(), Some(&original));
        assert_eq!(
            fs::read(session.join("events.jsonl")).unwrap(),
            bytes.as_bytes()
        );
        assert!(verify_native_root(&destination).unwrap().valid);
        fs::rename(&source, root.path().join("original-backup")).unwrap();
        assert_eq!(fs::read(new_artifact).unwrap(), b"retained body");
        assert!(verify_native_root(&destination).unwrap().valid);
    }

    #[cfg(unix)]
    #[test]
    fn converted_source_backup_and_staging_root_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempdir().unwrap();
        let source = root.path().join("source.jsonl");
        fs::write(
            &source,
            b"{\"kind\":\"user\",\"text\":\"private conversation\"}\n",
        )
        .unwrap();
        let destination = root.path().join("native");
        stage_legacy_session(&source, &destination).unwrap();
        assert_eq!(
            fs::metadata(&destination).unwrap().permissions().mode() & 0o777,
            0o700
        );
        for name in ["migration-source.jsonl", "events.jsonl", "migration.json"] {
            assert_eq!(
                fs::metadata(destination.join(name))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn root_conversion_preserves_and_verifies_empty_directories() {
        let root = tempdir().unwrap();
        let source = root.path().join("source");
        fs::create_dir_all(source.join("workspace/empty")).unwrap();
        let destination = root.path().join("native");
        migrate_root(&source, &destination).unwrap();
        assert!(destination.join("workspace/empty").is_dir());
        assert!(verify_native_root(&destination).unwrap().valid);
        fs::remove_dir(destination.join("workspace/empty")).unwrap();
        assert!(!verify_native_root(&destination).unwrap().valid);
    }

    #[test]
    fn source_fingerprint_changes_when_empty_directory_structure_changes() {
        let root = tempdir().unwrap();
        let before = source_tree_sha256(root.path()).unwrap();
        fs::create_dir(root.path().join("empty")).unwrap();
        assert_ne!(source_tree_sha256(root.path()).unwrap(), before);
    }

    #[test]
    fn root_preflight_inventories_memory_schema_read_only_without_note_content() {
        let root = tempdir().unwrap();
        let memory = root.path().join("memory/project");
        fs::create_dir_all(&memory).unwrap();
        let path = memory.join("memory.sqlite3");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch("CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT,text TEXT,source TEXT,created REAL,status TEXT); CREATE TABLE links(src TEXT,dst TEXT); PRAGMA user_version=7;").unwrap();
            conn.execute("INSERT INTO notes VALUES('n','topic','private body must not be reported','user',1,'active')", []).unwrap();
        }
        let before = fs::read(&path).unwrap();
        let report = inspect_legacy_root(root.path()).unwrap();
        assert_eq!(report.databases.len(), 1);
        let database = &report.databases[0];
        assert_eq!(database.role, "project_memory_requires_native_reader");
        assert_eq!(database.user_version, Some(7));
        assert!(database.integrity_ok, "{:?}", database.warning);
        assert!(!serde_json::to_string(&report)
            .unwrap()
            .contains("private body"));
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(!memory.join("memory.sqlite3-wal").exists());
        assert!(!memory.join("memory.sqlite3-shm").exists());
        assert!(!root.path().join("sessions").exists());
    }

    #[test]
    fn root_preflight_reports_checkpoint_holes_and_pending_restore_without_applying_anything() {
        let root = tempdir().unwrap();
        let session = root.path().join("sessions/s1");
        let checkpoint = session.join("ckpt/c0");
        fs::create_dir_all(&checkpoint).unwrap();
        fs::write(
            session.join("events.jsonl"),
            b"{\"kind\":\"user\",\"text\":\"keep\"}\n",
        )
        .unwrap();
        fs::write(
            session.join(".restore-intent.json"),
            b"{\"operation_id\":\"pending\"}",
        )
        .unwrap();
        let manifest = serde_json::json!({"files":["/workspace/a"],"missing":["/workspace/new"],"blobs":{"/workspace/a":"missing-blob"},"event_n":1});
        fs::write(checkpoint.join("manifest.json"), manifest.to_string()).unwrap();
        let before = source_tree_sha256(root.path()).unwrap();
        let report = inspect_legacy_root(root.path()).unwrap();
        assert!(report.sessions[0].pending_restore);
        assert_eq!(report.sessions[0].checkpoints.len(), 1);
        let audit = &report.sessions[0].checkpoints[0];
        assert_eq!(audit.event_n, Some(1));
        assert_eq!(audit.file_count, 1);
        assert_eq!(audit.missing_target_count, 1);
        assert_eq!(audit.missing_blobs, vec!["/workspace/a"]);
        assert!(!audit.snapshot_complete);
        assert_eq!(source_tree_sha256(root.path()).unwrap(), before);
        assert!(!session.join(".turn.lock").exists());
        let destination = root
            .path()
            .parent()
            .unwrap()
            .join(format!("refused-{}", unix_nanos()));
        assert_eq!(
            migrate_root(root.path(), &destination).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        assert!(!destination.exists());
    }

    #[cfg(unix)]
    #[test]
    fn root_conversion_refuses_special_files_before_creating_staging() {
        use std::os::unix::net::UnixListener;
        let root = tempdir().unwrap();
        let source = root.path().join("source");
        fs::create_dir(&source).unwrap();
        let _socket = UnixListener::bind(source.join("service.sock")).unwrap();
        let destination = root.path().join("native");
        assert_eq!(
            migrate_root(&source, &destination).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        assert!(!destination.exists());
        assert!(!destination.with_extension("staging").exists());
    }

    #[cfg(unix)]
    #[test]
    fn conversion_verification_refuses_symlink_source_evidence_and_native_journals() {
        use std::os::unix::fs::symlink;
        let root = tempdir().unwrap();
        let source = root.path().join("source.jsonl");
        fs::write(&source, b"{\"kind\":\"user\",\"text\":\"preserve\"}\n").unwrap();
        let destination = root.path().join("native");
        stage_legacy_session(&source, &destination).unwrap();
        let backup = destination.join("migration-source.jsonl");
        fs::remove_file(&backup).unwrap();
        symlink(&source, &backup).unwrap();
        let verification = verify_native_session(&destination).unwrap();
        assert!(!verification.valid);
        assert_eq!(verification.source_backup_sha256_matches, Some(false));
        let native = destination.join("events.jsonl");
        let moved = root.path().join("outside-native.jsonl");
        fs::rename(&native, &moved).unwrap();
        symlink(&moved, &native).unwrap();
        assert_eq!(
            verify_native_session(&destination).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }

    #[cfg(unix)]
    #[test]
    fn root_conversion_rejects_symlink_session_journal_without_following_it() {
        use std::os::unix::fs::symlink;
        let root = tempdir().unwrap();
        let source = root.path().join("source");
        fs::create_dir_all(source.join("sessions/s1")).unwrap();
        let outside = root.path().join("outside.jsonl");
        fs::write(&outside, b"{\"kind\":\"user\"}\n").unwrap();
        symlink(&outside, source.join("sessions/s1/events.jsonl")).unwrap();
        let destination = root.path().join("native");
        assert_eq!(
            migrate_root(&source, &destination).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        assert!(!destination.exists());
        assert_eq!(fs::read(outside).unwrap(), b"{\"kind\":\"user\"}\n");
    }

    #[test]
    fn standalone_import_refuses_active_source_turn_without_creating_destination() {
        let root = tempdir().unwrap();
        let source_root = root.path().join("source");
        let mut journal = crate::Journal::new(&source_root, "busy-standalone").unwrap();
        journal
            .emit("user", serde_json::json!({"text": "working"}))
            .unwrap();
        let lease = journal.try_acquire_turn_lease().unwrap();
        let before = fs::read(journal.events_path()).unwrap();
        let lock_path = lease.path().to_owned();
        let lock_before = lease.locked_bytes().unwrap();
        let destination = root.path().join("native-session");
        assert_eq!(
            import_legacy(journal.events_path(), &destination)
                .unwrap_err()
                .kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(
            stage_legacy_session(journal.events_path(), &destination)
                .unwrap_err()
                .kind(),
            ErrorKind::WouldBlock
        );
        assert!(!destination.exists());
        assert!(!destination.with_extension("staging").exists());
        assert_eq!(fs::read(journal.events_path()).unwrap(), before);
        assert_eq!(lease.locked_bytes().unwrap(), lock_before);
        drop(lease);
        assert_eq!(fs::read(lock_path).unwrap(), lock_before);
        assert!(
            stage_legacy_session(journal.events_path(), &destination)
                .unwrap()
                .verification
                .valid
        );
    }

    #[test]
    fn root_conversion_refuses_active_source_turn_without_creating_or_changing_source_files() {
        let root = tempdir().unwrap();
        let source = root.path().join("source");
        let mut journal = crate::Journal::new(&source, "busy").unwrap();
        journal
            .emit("user", serde_json::json!({"text":"working"}))
            .unwrap();
        let lease = journal.try_acquire_turn_lease().unwrap();
        let before = fs::read(journal.events_path()).unwrap();
        let lock_path = lease.path().to_owned();
        let lock_before = lease.locked_bytes().unwrap();
        let destination = root.path().join("native");
        assert_eq!(
            migrate_root(&source, &destination).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        assert!(!destination.exists());
        assert!(!destination.with_extension("staging").exists());
        assert_eq!(fs::read(journal.events_path()).unwrap(), before);
        assert_eq!(lease.locked_bytes().unwrap(), lock_before);
        drop(lease);
        assert_eq!(fs::read(lock_path).unwrap(), lock_before);
        assert!(
            stage_legacy_root(&source, &destination)
                .unwrap()
                .verification
                .valid
        );
    }

    #[test]
    fn interrupted_staging_is_never_deleted_by_a_retry() {
        let root = tempdir().unwrap();
        let source = root.path().join("legacy.jsonl");
        fs::write(
            &source,
            b"{\"n\":0,\"ts\":1,\"kind\":\"user\",\"text\":\"hello\"}\n",
        )
        .unwrap();
        let destination = root.path().join("native");
        let staging = destination.with_extension("staging");
        fs::create_dir_all(&staging).unwrap();
        let marker = staging.join("operator-evidence.txt");
        fs::write(&marker, b"keep this").unwrap();
        let error = import_legacy(&source, &destination).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(fs::read(marker).unwrap(), b"keep this");
    }
}

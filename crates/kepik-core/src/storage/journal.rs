//! Python-compatible, append-only session journal.
//!
//! `events.jsonl` is deliberately represented as an open-world JSON object per
//! line. Kern adds fields over time, so a closed Rust enum would silently lose
//! data and make a Rust-written session unreadable by Python.

use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, Write};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const SESSION_ID_MAX: usize = 120;

#[derive(Debug, Clone, PartialEq)]
pub struct JournalEvent {
    pub fields: Map<String, Value>,
}

impl JournalEvent {
    fn for_write(n: usize, kind: &str, mut fields: Map<String, Value>) -> Self {
        // Journal-boundary redaction parity with the Python oracle
        // (kern/journal.py:222 redact_event): scrub every emitted event.
        super::redaction::redact_event_fields(kind, &mut fields);
        let mut event = Map::new();
        event.insert("n".into(), Value::from(n as u64));
        event.insert("ts".into(), Value::from(unix_seconds()));
        event.insert("kind".into(), Value::String(kind.to_owned()));
        for (key, value) in fields {
            if key != "n" && key != "ts" && key != "kind" {
                event.insert(key, value);
            }
        }
        Self { fields: event }
    }

    pub fn kind(&self) -> Option<&str> {
        self.fields.get("kind").and_then(Value::as_str)
    }

    pub fn n(&self) -> Option<u64> {
        self.fields.get("n").and_then(Value::as_u64)
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.fields.get(key)
    }

    pub fn to_value(&self) -> Value {
        Value::Object(self.fields.clone())
    }

    pub fn raw_fields(&self) -> &serde_json::Map<String, Value> {
        &self.fields
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileSignature {
    len: u64,
    modified_ns: u128,
    #[cfg(windows)]
    identity: Option<(u32, u64)>,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
}

impl FileSignature {
    fn from_file(file: &File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "journal is not a regular file",
            ));
        }
        let signature = Self::from_metadata(&metadata);
        #[cfg(windows)]
        let signature = Self {
            identity: crate::tools::windows_file_identity(file),
            ..signature
        };
        Ok(signature)
    }

    fn from_metadata(metadata: &fs::Metadata) -> Self {
        Self {
            #[cfg(windows)]
            identity: None,
            len: metadata.len(),
            modified_ns: metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |duration| duration.as_nanos()),
            #[cfg(unix)]
            device: metadata.dev(),
            #[cfg(unix)]
            inode: metadata.ino(),
        }
    }
}

#[derive(Debug)]
pub struct Journal {
    session_dir: PathBuf,
    events_path: PathBuf,
    lock_path: PathBuf,
    events: Vec<JournalEvent>,
    valid_bytes: u64,
    disk_bytes: u64,
    read_offset: u64,
    signature: Option<FileSignature>,
    warnings: Vec<String>,
    /// SHA-256 of the committed readable prefix (`raw[..valid_bytes]`). The
    /// incremental refresh path re-hashes the prefix before absorbing a tail,
    /// so an in-place rewrite that preserves length and timestamps is caught
    /// instead of silently serving stale events.
    prefix_hash: Sha256,
}

#[derive(Debug)]
pub struct TurnLease {
    file: File,
    path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointManifest {
    pub files: Vec<String>,
    pub missing: Vec<String>,
    pub blobs: std::collections::BTreeMap<String, String>,
    pub modes: std::collections::BTreeMap<String, u32>,
    pub cwd: Option<String>,
    pub event_n: usize,
    #[serde(default)]
    pub inactive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointInspection {
    pub id: u64,
    pub manifest: CheckpointManifest,
    pub missing_blobs: Vec<String>,
    pub invalid_blobs: Vec<String>,
    pub restorable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RestoreStep {
    missing: bool,
    blob: Option<String>,
    mode: Option<u32>,
    sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RestoreEntry {
    target: String,
    before_missing: bool,
    before_blob: Option<String>,
    before_mode: Option<u32>,
    before_sha256: Option<String>,
    steps: Vec<RestoreStep>,
    completed_steps: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RestoreIntent {
    schema: String,
    operation_id: String,
    workspace_root: String,
    checkpoint_id: u64,
    cut_event_n: usize,
    entries: Vec<RestoreEntry>,
    journal_committed: bool,
    #[serde(default)]
    source_sha256: Option<String>,
    #[serde(default = "rewind_reason")]
    reason: String,
}

fn rewind_reason() -> String {
    "rewind".into()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RestoreBackupManifest {
    operation_id: String,
    entries: Vec<RestoreBackupEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RestoreBackupEntry {
    target: String,
    missing: bool,
    blob: Option<String>,
    mode: Option<u32>,
    sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    pub operation_id: String,
    pub checkpoint_id: u64,
    pub cut_event_n: usize,
    pub restored: Vec<String>,
    pub deleted: Vec<String>,
    pub archived_events: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreRecovery {
    None,
    Pending {
        operation_id: String,
        completed_steps: usize,
        total_steps: usize,
    },
    Finalized {
        operation_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoReport {
    pub dropped: usize,
    pub removed_text: String,
    pub removed_media: Option<Value>,
    pub removed_was_steered: bool,
    pub restored: Vec<String>,
    pub deleted_created: Vec<String>,
    pub unrestorable: Vec<String>,
    pub commands: Vec<String>,
    pub spawns: Vec<String>,
    pub notes: Vec<String>,
}

impl TurnLease {
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(test)]
    pub(crate) fn locked_bytes(&self) -> io::Result<Vec<u8>> {
        // Windows locks exclude reads through a second handle, even in this process.
        let mut reader = &self.file;
        reader.rewind()?;
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

impl Drop for TurnLease {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

impl Journal {
    /// Open or create a session directory.
    ///
    /// This keeps the prototype API working. New production code should use
    /// [`Self::create_session`] or [`Self::open_existing`] to make the
    /// create/open distinction explicit.
    pub fn new(kepik_home: impl AsRef<Path>, session_id: &str) -> io::Result<Self> {
        validate_session_id(session_id)?;
        let session_dir = kepik_home.as_ref().join("sessions").join(session_id);
        create_dir_all_durable(&session_dir)?;
        sync_parent(&session_dir)?;
        Self::load(session_dir)
    }

    pub fn create_session(
        kepik_home: impl AsRef<Path>,
        session_id: &str,
        cwd: &Path,
        parent: Option<&str>,
        model: &str,
    ) -> io::Result<Self> {
        let mut journal = Self::new(kepik_home, session_id)?;
        if journal.events.is_empty() {
            let mut fields = Map::new();
            fields.insert(
                "cwd".into(),
                Value::String(cwd.to_string_lossy().into_owned()),
            );
            fields.insert(
                "parent".into(),
                parent.map_or(Value::Null, |value| Value::String(value.to_owned())),
            );
            fields.insert("model".into(), Value::String(model.to_owned()));
            journal.emit("meta", Value::Object(fields))?;
        }
        Ok(journal)
    }

    pub fn open_existing(kepik_home: impl AsRef<Path>, session_id: &str) -> io::Result<Self> {
        Self::load(Self::existing_dir(kepik_home.as_ref(), session_id)?)
    }

    fn existing_dir(kepik_home: &Path, session_id: &str) -> io::Result<PathBuf> {
        validate_session_id(session_id)?;
        let session_dir = kepik_home.join("sessions").join(session_id);
        if !session_dir.is_dir() {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                format!("session does not exist: {session_id}"),
            ));
        }
        Ok(session_dir)
    }

    /// Check the current history and append under one writer lock. The predicate
    /// must not perform I/O on this journal or try to acquire another lock.
    pub fn emit_if(
        kepik_home: impl AsRef<Path>,
        session_id: &str,
        kind: &str,
        fields: Value,
        predicate: impl FnOnce(&[JournalEvent]) -> bool,
    ) -> io::Result<bool> {
        let dir = Self::existing_dir(kepik_home.as_ref(), session_id)?;
        let lock = event_lock(&dir.join(".journal.lock"), kind)?;
        with_writer_lock(lock, || {
            let mut journal = Self::load(dir)?;
            if !predicate(journal.events()) {
                return Ok(false);
            }
            journal.emit_locked(kind, fields, true)?;
            Ok(true)
        })
    }

    fn load(session_dir: PathBuf) -> io::Result<Self> {
        let events_path = session_dir.join("events.jsonl");
        let lock_path = session_dir.join(".journal.lock");
        let mut journal = Self {
            session_dir,
            events_path,
            lock_path,
            events: Vec::new(),
            valid_bytes: 0,
            disk_bytes: 0,
            read_offset: 0,
            signature: None,
            warnings: Vec::new(),
            prefix_hash: Sha256::new(),
        };
        journal.reload_full()?;
        Ok(journal)
    }

    /// Append a flat Python-shaped event. `fields` must be an object; a
    /// non-object is retained under `data` rather than discarded.
    pub fn emit(&mut self, kind: &str, fields: Value) -> io::Result<JournalEvent> {
        self.emit_with_sync(kind, fields, true)
    }

    /// Append a volatile crash-tail hint (such as `stream_text` or
    /// `stream_thinking`) under `.journal.lock`, maintaining the valid JSONL
    /// sequence and in-memory `prefix_hash`, without calling `file.sync_all()`
    /// or `sync_parent()`.
    pub fn emit_volatile(&mut self, kind: &str, fields: Value) -> io::Result<JournalEvent> {
        self.emit_with_sync(kind, fields, false)
    }

    fn emit_with_sync(
        &mut self,
        kind: &str,
        fields: Value,
        durable_sync: bool,
    ) -> io::Result<JournalEvent> {
        let lock = event_lock(&self.lock_path, kind)?;
        with_writer_lock(lock, || self.emit_locked(kind, fields, durable_sync))
    }

    fn emit_locked(
        &mut self,
        kind: &str,
        fields: Value,
        durable_sync: bool,
    ) -> io::Result<JournalEvent> {
        if self.session_dir.join(".restore-intent.json").try_exists()? {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "session has a pending restore intent; explicit recovery is required",
            ));
        }
        self.absorb_or_reload_for_writer(true)?;
        if self.valid_bytes < self.disk_bytes {
            self.repair_torn_tail()?;
        }

        let fields = match fields {
            Value::Object(fields) => fields,
            value => {
                let mut fields = Map::new();
                fields.insert("data".into(), value);
                fields
            }
        };
        // An imported journal can have gaps. A number below its last row
        // would make this event look older than the history before it.
        let last = self.events.last().and_then(JournalEvent::n);
        let next = last.map_or(0, |n| n.saturating_add(1) as usize);
        let event = JournalEvent::for_write(next.max(self.events.len()), kind, fields);

        #[cfg(test)]
        tests::run_race_hook("append_open", &self.events_path);
        let encoded = serde_json::to_vec(&event.fields).map_err(json_error)?;
        let mut options = OpenOptions::new();
        options.read(true).append(true);
        if self.signature.is_none() {
            options.create_new(true);
        }
        #[cfg(unix)]
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        let mut file = options.open(&self.events_path).map_err(|error| {
            if matches!(error.kind(), ErrorKind::AlreadyExists | ErrorKind::NotFound) {
                journal_changed()
            } else {
                error
            }
        })?;
        let opened_signature = FileSignature::from_file(&file)?;
        if self
            .signature
            .is_some_and(|expected| expected != opened_signature)
            || (self.signature.is_none() && opened_signature.len != 0)
        {
            return Err(journal_changed());
        }
        ensure_signature(&self.events_path, opened_signature)?;
        let mut record = Vec::with_capacity(encoded.len() + 2);
        if opened_signature.len > 0 {
            file.seek(std::io::SeekFrom::End(-1))?;
            let mut last = [0_u8; 1];
            file.read_exact(&mut last)?;
            if last[0] != b'\n' {
                record.push(b'\n');
            }
        }
        record.extend_from_slice(&encoded);
        record.push(b'\n');
        // The separator and record form one append: a partial write leaves
        // only a recoverable unterminated final record, never a blank line.
        if FileSignature::from_file(&file)? != opened_signature {
            return Err(journal_changed());
        }
        ensure_signature(&self.events_path, opened_signature)?;
        file.write_all(&record)?;
        if durable_sync {
            file.sync_all()?;
            sync_parent(&self.events_path)?;
        } else {
            file.flush()?;
        }
        let signature = FileSignature::from_file(&file)?;
        if signature.len != opened_signature.len + record.len() as u64 {
            return Err(journal_changed());
        }
        ensure_signature(&self.events_path, signature)?;

        self.events.push(event.clone());
        self.valid_bytes = signature.len;
        self.disk_bytes = signature.len;
        self.read_offset = signature.len;
        self.signature = Some(signature);
        self.prefix_hash.update(&record);
        self.warnings.clear();
        Ok(event)
    }

    pub fn read_all(&self) -> io::Result<Vec<JournalEvent>> {
        Ok(self.events.clone())
    }

    /// Borrow the active projection for receipt lookups without duplicating
    /// every previous conversation message and tool payload.
    pub fn events(&self) -> &[JournalEvent] {
        &self.events
    }

    /// Consume the loaded projection without deep-cloning its events during
    /// a read-only scan. This performs no disk I/O or implicit refresh.
    pub fn into_events(self) -> Vec<JournalEvent> {
        self.events
    }

    /// Refresh the in-memory projection before serving a read. This is the
    /// public read-side counterpart to the writer's foreign-append absorption.
    pub fn refresh(&mut self) -> io::Result<()> {
        // A read may absorb a complete foreign append, but it never repairs or
        // truncates a torn tail. Only a subsequent writer archives and repairs
        // the suffix under the journal lock.
        self.absorb_or_reload_for_writer(false)?;
        Ok(())
    }

    /// Keep cooperating writers out of the receipt snapshot. Only the lock
    /// file may be created here, never a missing session or a repaired tail.
    pub(crate) fn refresh_for_receipt(&mut self) -> io::Result<()> {
        let lock = open_lock_in_existing_dir(&self.lock_path)?;
        with_writer_lock(lock, || self.refresh())
    }

    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    pub fn session_dir(&self) -> &Path {
        &self.session_dir
    }

    pub fn events_path(&self) -> &Path {
        &self.events_path
    }

    pub fn event_count(&self) -> usize {
        self.events.len()
    }

    /// Acquire exclusive ownership of this session's foreground turn.
    /// The lock is process-wide and released when the returned guard drops.
    pub fn try_acquire_turn_lease(&self) -> io::Result<TurnLease> {
        let path = self.session_dir.join(".turn.lock");
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)?;
        file.try_lock_exclusive().map_err(|error| {
            io::Error::new(
                ErrorKind::WouldBlock,
                format!("session turn lease is held: {error}"),
            )
        })?;
        file.set_len(0)?;
        writeln!(
            file,
            "{{\"pid\":{},\"acquired_at\":{}}}",
            std::process::id(),
            unix_seconds()
        )?;
        file.sync_all()?;
        Ok(TurnLease { file, path })
    }

    pub fn meta(&self) -> Map<String, Value> {
        Self::prefix_meta(&self.events)
    }

    fn prefix_meta(events: &[JournalEvent]) -> Map<String, Value> {
        let mut meta = Map::new();
        for event in events {
            if event.kind() == Some("meta") {
                for (key, value) in &event.fields {
                    // Retired account fingerprints stay in original events only.
                    if !matches!(key.as_str(), "n" | "ts" | "kind" | "connection_identity") {
                        if key == "connection"
                            && value.is_null()
                            && event.get("model_switch") == Some(&Value::Bool(true))
                        {
                            meta.remove(key);
                        } else if key != "model_switch" {
                            meta.insert(key.clone(), value.clone());
                        }
                    }
                }
            }
        }
        meta
    }

    /// Only the first durable record can declare dialogue without a project.
    /// Only an explicit paired model switch can replace a pinned route.
    /// No later event can grant directory access.
    pub fn is_folderless(&self) -> io::Result<bool> {
        let mut chat = None;
        for (index, event) in self.events.iter().enumerate() {
            if event.kind() != Some("meta") {
                continue;
            }
            if event.get("folderless").is_some() {
                if index != 0
                    || event.get("folderless") != Some(&Value::Bool(true))
                    || event.get("cwd") != Some(&Value::Null)
                {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "Invalid chat scope.",
                    ));
                }
                chat = Some(event);
            } else if let Some(first) = chat {
                if event.get("model_switch") == Some(&Value::Bool(true)) {
                    if event.get("cwd").is_some()
                        || !event
                            .get("model")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.trim().is_empty())
                        || !event.get("connection").is_some_and(|v| {
                            v.is_null() || v.as_str().is_some_and(|s| !s.is_empty())
                        })
                    {
                        return Err(io::Error::new(
                            ErrorKind::InvalidData,
                            "Invalid model switch.",
                        ));
                    }
                    chat = Some(event);
                    continue;
                }
                let changed = |key| event.get(key).is_some_and(|v| first.get(key) != Some(v));
                if event.get("cwd").is_some()
                    || changed("connection")
                    || (first.get("connection").is_some_and(|v| !v.is_null()) && changed("model"))
                {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "Chat scope changed.",
                    ));
                }
            } else if event.get("cwd") == Some(&Value::Null) {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "Chat scope changed.",
                ));
            }
        }
        Ok(chat.is_some())
    }

    /// A message opens a turn, and so does Play, which continues a stopped
    /// turn without a new message.
    pub fn turn_is_open(&self) -> bool {
        self.events
            .iter()
            .rev()
            .find_map(|event| match event.kind() {
                Some("turn_end") => Some(false),
                Some("user") => Some(true),
                Some("turn_start") => event
                    .get("continued_from_turn")
                    .and_then(Value::as_str)
                    .map(|_| true),
                _ => None,
            })
            .unwrap_or(false)
    }

    pub fn offload(&self, tag: &str, content: &str) -> io::Result<PathBuf> {
        self.offload_with_names(tag, content, None)
    }

    pub(crate) fn offload_with_names(
        &self,
        tag: &str,
        content: &str,
        names: Option<&mut super::scratch::ScratchNames>,
    ) -> io::Result<PathBuf> {
        if tag.is_empty()
            || tag.len() > 100
            || !tag
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c))
        {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "invalid scratch tag",
            ));
        }
        let digest = sha256_hex(content.as_bytes());
        let scratch = self.session_dir.join("scratch");
        fs::create_dir_all(&scratch)?;
        let path = scratch.join(format!("{tag}-{}.txt", &digest[..24]));
        if let Some(alias) =
            super::scratch::reusable(names, &path, &digest[..24], content.as_bytes())?
        {
            return Ok(alias);
        }
        if path.exists() {
            if fs::read(&path)? != content.as_bytes() {
                return Err(io::Error::new(
                    ErrorKind::AlreadyExists,
                    "scratch content-address collision",
                ));
            }
        } else {
            atomic_write(&path, content.as_bytes())?;
        }
        Ok(path)
    }

    /// Snapshot regular files into a checkpoint under this session. This API
    /// is evidence-only: it does not apply snapshots or rewrite the journal.
    pub fn checkpoint(&mut self, files: &[PathBuf], cwd: Option<&Path>) -> io::Result<u64> {
        let checkpoint_root = self.session_dir.join("ckpt");
        ensure_checkpoint_directory(&checkpoint_root)?;
        let checkpoint_lock = open_lock(&self.session_dir.join(".checkpoint.lock"))?;
        checkpoint_lock.lock_exclusive()?;

        // Follow the documented checkpoint -> journal lock order and pin the
        // event boundary from a fresh canonical read before taking snapshots.
        let journal_lock = open_lock(&self.lock_path)?;
        journal_lock.lock_exclusive()?;
        let reload = self.reload_full();
        let event_n = if reload.is_ok() {
            if self.valid_bytes < self.disk_bytes {
                Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "cannot checkpoint a journal with a torn tail",
                ))
            } else {
                Ok(self.events.len())
            }
        } else {
            reload.map(|_| 0)
        };
        let journal_unlock = journal_lock.unlock();
        let event_n = match (event_n, journal_unlock) {
            (Ok(event_n), Ok(())) => event_n,
            (Err(error), _) => {
                let _ = checkpoint_lock.unlock();
                return Err(error);
            }
            (Ok(_), Err(error)) => {
                let _ = checkpoint_lock.unlock();
                return Err(error);
            }
        };

        let result = (|| {
            let mut highest = None;
            for entry in fs::read_dir(&checkpoint_root)? {
                let entry = entry?;
                let name = entry.file_name();
                if let Some(id) = name
                    .to_string_lossy()
                    .strip_prefix('c')
                    .and_then(|part| part.parse::<u64>().ok())
                {
                    highest = Some(highest.map_or(id, |current: u64| current.max(id)));
                }
            }
            let id = highest.map_or(0, |value| value + 1);
            let destination = checkpoint_root.join(format!("c{id}"));
            fs::create_dir(&destination)?;

            let snapshot_result = (|| {
                let cwd = match cwd {
                    Some(path) => path.to_path_buf(),
                    None => std::env::current_dir()?,
                };
                let mut manifest = CheckpointManifest {
                    files: Vec::new(),
                    missing: Vec::new(),
                    blobs: std::collections::BTreeMap::new(),
                    modes: std::collections::BTreeMap::new(),
                    cwd: Some(cwd.to_string_lossy().into_owned()),
                    event_n,
                    inactive: false,
                };
                let mut seen = std::collections::HashSet::new();
                for input in files {
                    let path = if input.is_absolute() {
                        input.clone()
                    } else {
                        cwd.join(input)
                    };
                    let stored_path = normalize_absolute_path(&path)?;
                    if !seen.insert(stored_path.clone()) {
                        continue;
                    }
                    let link_metadata = match fs::symlink_metadata(&path) {
                        Ok(metadata) => Some(metadata),
                        Err(error) if error.kind() == ErrorKind::NotFound => None,
                        Err(error) => return Err(error),
                    };
                    if let Some(link_metadata) = link_metadata {
                        if link_metadata.file_type().is_symlink() {
                            return Err(io::Error::new(
                                ErrorKind::PermissionDenied,
                                format!("checkpoint refuses symlink target: {}", path.display()),
                            ));
                        }
                    }
                    if path.is_file() {
                        let metadata = fs::metadata(&path)?;
                        let resolved = fs::canonicalize(&path)?;
                        let blob = checkpoint_path_key(&resolved.to_string_lossy());
                        atomic_write(&destination.join(&blob), &fs::read(&path)?)?;
                        manifest.files.push(stored_path.clone());
                        manifest.blobs.insert(stored_path.clone(), blob);
                        manifest.modes.insert(stored_path, file_mode(&metadata));
                    } else if !path.exists() {
                        manifest.missing.push(stored_path);
                    }
                }
                let encoded = serde_json::to_vec(&manifest).map_err(json_error)?;
                atomic_write(&destination.join("manifest.json"), &encoded)?;
                sync_parent(&destination)?;
                Ok(id)
            })();
            if snapshot_result.is_err() {
                let _ = fs::remove_dir_all(&destination);
            }
            snapshot_result
        })();

        let unlock_result = checkpoint_lock.unlock();
        match (result, unlock_result) {
            (Ok(id), Ok(())) => Ok(id),
            (Err(error), _) => Err(error),
            (Ok(_), Err(error)) => Err(error),
        }
    }

    pub fn inspect_checkpoint(&self, id: u64) -> io::Result<CheckpointInspection> {
        let checkpoint_root = self.session_dir.join("ckpt");
        ensure_existing_directory(&checkpoint_root)?;
        let checkpoint_dir = checkpoint_root.join(format!("c{id}"));
        ensure_existing_directory(&checkpoint_dir)?;
        let manifest_path = checkpoint_dir.join("manifest.json");
        let manifest = read_regular_file(&manifest_path)?;
        let manifest: CheckpointManifest = serde_json::from_slice(&manifest).map_err(json_error)?;
        let directory = manifest_path.parent().ok_or_else(|| {
            io::Error::new(ErrorKind::InvalidData, "checkpoint manifest has no parent")
        })?;
        let mut missing_blobs = Vec::new();
        let mut invalid_blobs = Vec::new();
        for path in &manifest.files {
            let Some(blob) = manifest.blobs.get(path) else {
                invalid_blobs.push(path.clone());
                continue;
            };
            if blob.is_empty()
                || blob.contains('/')
                || blob.contains('\\')
                || blob == "."
                || blob == ".."
                || blob.len() != 64
                || !blob.bytes().all(|byte| byte.is_ascii_hexdigit())
            {
                invalid_blobs.push(path.clone());
                continue;
            }
            match fs::symlink_metadata(directory.join(blob)) {
                Ok(metadata) if metadata.is_file() => {}
                Ok(_) => invalid_blobs.push(path.clone()),
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    missing_blobs.push(path.clone())
                }
                Err(error) => return Err(error),
            }
        }
        let restorable = !manifest.inactive && missing_blobs.is_empty() && invalid_blobs.is_empty();
        Ok(CheckpointInspection {
            id,
            manifest,
            missing_blobs,
            invalid_blobs,
            restorable,
        })
    }

    pub fn last_checkpoint(&self) -> io::Result<Option<u64>> {
        let Some(root) = readable_checkpoint_root(&self.session_dir)? else {
            return Ok(None);
        };
        let Ok(entries) = fs::read_dir(root) else {
            return Ok(None);
        };
        let mut active = Vec::new();
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(id) = name
                .to_string_lossy()
                .strip_prefix('c')
                .and_then(|part| part.parse::<u64>().ok())
            else {
                continue;
            };
            match self.inspect_checkpoint(id) {
                Ok(checkpoint) if !checkpoint.manifest.inactive => active.push(id),
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(active.into_iter().max())
    }

    pub fn active_checkpoints(&self) -> io::Result<Vec<CheckpointInspection>> {
        let Some(root) = readable_checkpoint_root(&self.session_dir)? else {
            return Ok(Vec::new());
        };
        let Ok(entries) = fs::read_dir(root) else {
            return Ok(Vec::new());
        };
        let mut checkpoints = Vec::new();
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(id) = name
                .to_string_lossy()
                .strip_prefix('c')
                .and_then(|part| part.parse::<u64>().ok())
            else {
                continue;
            };
            match self.inspect_checkpoint(id) {
                Ok(checkpoint) if !checkpoint.manifest.inactive => checkpoints.push(checkpoint),
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        checkpoints.sort_by_key(|checkpoint| (checkpoint.manifest.event_n, checkpoint.id));
        Ok(checkpoints)
    }

    /// Restore a checkpoint through a crash-visible intent protocol. This is
    /// deliberately not used by the daemon yet; callers must hold the session
    /// turn lease and provide the project root explicitly.
    pub fn restore_checkpoint(
        &mut self,
        id: u64,
        workspace_root: &Path,
    ) -> io::Result<RestoreReport> {
        let lease = self.try_acquire_turn_lease()?;
        if let Some(intent) = self.pending_restore_intent()? {
            let operation_id = intent
                .get("operation_id")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            drop(lease);
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                format!("restore operation is pending: {operation_id}"),
            ));
        }
        let result = self.restore_checkpoint_locked(id, workspace_root, None);
        drop(lease);
        result
    }

    pub fn pending_restore_intent(&self) -> io::Result<Option<Value>> {
        let path = self.session_dir.join(".restore-intent.json");
        match fs::read(&path) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes).map_err(json_error)?)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Explicitly inspect and, when all external steps are already proven,
    /// finish a previously interrupted restore. This never replays a file
    /// mutation whose completion is ambiguous.
    pub fn recover_restore_intent(&mut self) -> io::Result<RestoreRecovery> {
        let _lease = self.try_acquire_turn_lease()?;
        let Some(value) = self.pending_restore_intent()? else {
            return Ok(RestoreRecovery::None);
        };
        let intent: RestoreIntent = serde_json::from_value(value).map_err(json_error)?;
        if intent.schema != "kepik.restore-intent/1" {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "unsupported restore intent schema",
            ));
        }
        validate_session_id(&intent.operation_id)?;
        if !matches!(intent.reason.as_str(), "undo" | "rewind") {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "invalid restore reason",
            ));
        }
        let workspace_root = fs::canonicalize(&intent.workspace_root)
            .map_err(|error| with_context(error, "restore intent workspace root is unavailable"))?;
        for entry in &intent.entries {
            ensure_within_workspace(&workspace_root, Path::new(&entry.target))?;
            if entry.steps.len() != 1 || entry.completed_steps > 1 {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "unsupported restore intent step count",
                ));
            }
            if let Some(blob) = entry.steps[0].blob.as_deref() {
                if blob.is_empty()
                    || blob.contains('/')
                    || blob.contains('\\')
                    || blob == "."
                    || blob == ".."
                {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "restore intent blob path is invalid",
                    ));
                }
            }
        }
        let completed_steps = intent
            .entries
            .iter()
            .map(|entry| entry.completed_steps)
            .sum::<usize>();
        let total_steps = intent
            .entries
            .iter()
            .map(|entry| entry.steps.len())
            .sum::<usize>();
        if completed_steps != total_steps {
            return Ok(RestoreRecovery::Pending {
                operation_id: intent.operation_id,
                completed_steps,
                total_steps,
            });
        }

        let result = (|| {
            let checkpoint_dir = self
                .session_dir
                .join("ckpt")
                .join(format!("c{}", intent.checkpoint_id));
            let mut locks = Vec::new();
            let mut targets = intent
                .entries
                .iter()
                .map(|entry| &entry.target)
                .collect::<Vec<_>>();
            targets.sort();
            targets.dedup();
            for target in targets {
                let lock = open_lock(&self.path_lock_path(Path::new(target)))?;
                lock.lock_exclusive()?;
                locks.push(lock);
            }
            for entry in &intent.entries {
                let target = Path::new(&entry.target);
                ensure_within_workspace(&workspace_root, target)?;
                let step = entry.steps.first().ok_or_else(|| {
                    io::Error::new(ErrorKind::InvalidData, "restore intent has no step")
                })?;
                if step.missing {
                    if !capture_file_state(target)?.missing {
                        return Ok(RestoreRecovery::Pending {
                            operation_id: intent.operation_id.clone(),
                            completed_steps,
                            total_steps,
                        });
                    }
                } else {
                    let blob = step.blob.as_ref().ok_or_else(|| {
                        io::Error::new(ErrorKind::InvalidData, "restore intent step has no blob")
                    })?;
                    let expected = fs::read(checkpoint_dir.join(blob))?;
                    let current = capture_file_state(target)?;
                    if step.sha256.as_deref() != Some(sha256_hex(&expected).as_str())
                        || current.sha256 != step.sha256
                        || step.mode.is_some_and(|mode| current.mode != Some(mode))
                    {
                        return Ok(RestoreRecovery::Pending {
                            operation_id: intent.operation_id.clone(),
                            completed_steps,
                            total_steps,
                        });
                    }
                }
            }
            self.finish_restore_journal(&intent)?;
            fs::remove_file(self.session_dir.join(".restore-intent.json"))?;
            sync_parent(&self.events_path)?;
            Ok(RestoreRecovery::Finalized {
                operation_id: intent.operation_id,
            })
        })();
        result
    }

    fn finish_restore_journal(&mut self, intent: &RestoreIntent) -> io::Result<usize> {
        let checkpoint_lock = open_lock(&self.session_dir.join(".checkpoint.lock"))?;
        checkpoint_lock.lock_exclusive()?;
        let journal_lock = open_lock(&self.lock_path)?;
        journal_lock.lock_exclusive()?;
        self.reload_full()?;
        let already_marked = self.events.iter().any(|event| {
            event.kind() == Some("turn_end")
                && event.get("operation_id").and_then(Value::as_str) == Some(&intent.operation_id)
                && event.get("reason").and_then(Value::as_str) == Some(&intent.reason)
        });
        if already_marked {
            return Ok(0);
        }
        if self.valid_bytes != self.disk_bytes || intent.cut_event_n > self.events.len() {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "journal changed during restore",
            ));
        }
        let raw = fs::read(&self.events_path).or_else(|error| {
            if error.kind() == ErrorKind::NotFound {
                Ok(Vec::new())
            } else {
                Err(error)
            }
        })?;
        let archive = self
            .session_dir
            .join(format!("{}-{}.jsonl", intent.reason, intent.operation_id));
        let source = intent.source_sha256.as_ref().ok_or_else(|| {
            io::Error::new(
                ErrorKind::WouldBlock,
                "legacy restore intent has no source journal hash; manual review is required",
            )
        })?;
        if sha256_hex(&raw) != *source {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "journal identity changed during restore",
            ));
        }
        let tail = &self.events[intent.cut_event_n..];
        let archived_events = tail.len();
        let archive_bytes = encode_events(tail)?;
        if archive.try_exists()? {
            if fs::read(&archive)? != archive_bytes {
                return Err(io::Error::new(
                    ErrorKind::AlreadyExists,
                    "restore archive must not be overwritten",
                ));
            }
        } else if !tail.is_empty() {
            atomic_write(&archive, &archive_bytes)?;
        }
        // Branch checkpoints must be inactive before publishing a reusable cut.
        // Preserve a checkpoint exactly at an undo boundary for chained undo.
        let arch_min = intent.cut_event_n + usize::from(intent.reason == "undo");
        for entry in fs::read_dir(self.session_dir.join("ckpt"))? {
            let path = entry?.path().join("manifest.json");
            if !path.is_file() {
                continue;
            }
            let mut manifest: Value =
                serde_json::from_slice(&read_regular_file(&path)?).map_err(json_error)?;
            if manifest
                .get("event_n")
                .and_then(Value::as_u64)
                .is_some_and(|n| n >= arch_min as u64)
            {
                manifest["inactive"] = Value::Bool(true);
                atomic_write(&path, &serde_json::to_vec(&manifest).map_err(json_error)?)?;
            }
        }
        let mut kept = self.events[..intent.cut_event_n].to_vec();
        for (n, event) in kept.iter_mut().enumerate() {
            Self::renumber_after_cut(&mut event.fields, n, intent.cut_event_n);
        }
        let fields = serde_json::json!({"n":kept.len(),"ts":unix_seconds(),"kind":"turn_end",
            "reason":intent.reason,"operation_id":intent.operation_id,"checkpoint":intent.checkpoint_id});
        kept.push(JournalEvent {
            fields: fields.as_object().unwrap().clone(),
        });
        // Cut + terminal marker are one atomic replacement, not two writes.
        atomic_write(&self.events_path, &encode_events(&kept)?)?;
        self.reload_full()?;
        Ok(archived_events)
    }

    /// Conservative checkpoint-backed undo report. Daemon `/undo` does not
    /// call this yet: uncovered receipt reversal and queue/WorkState parity are
    /// still required before Rust owns that mutation.
    pub fn undo_checkpointed_turn(&mut self, workspace_root: &Path) -> io::Result<UndoReport> {
        let _lease = self.try_acquire_turn_lease()?;
        self.reload_full()?;
        if self.pending_restore_intent()?.is_some() {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "pending restore must be recovered before undo",
            ));
        }
        let events = self.read_all()?;
        let Some(user_index) = events
            .iter()
            .rposition(|event| event.kind() == Some("user"))
        else {
            return Ok(UndoReport {
                dropped: 0,
                removed_text: String::new(),
                removed_media: None,
                removed_was_steered: false,
                restored: Vec::new(),
                deleted_created: Vec::new(),
                unrestorable: Vec::new(),
                commands: Vec::new(),
                spawns: Vec::new(),
                notes: vec!["no user message to undo".into()],
            });
        };
        let tail = &events[user_index..];
        let mut commands = Vec::new();
        let mut spawns = Vec::new();
        for event in tail {
            if let Some("action") = event.kind() {
                let tool = event
                    .get("tool")
                    .or_else(|| event.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                if matches!(tool, "exec" | "py") {
                    commands.push(tool.to_owned());
                }
                if tool == "spawn" {
                    spawns.push(tool.to_owned());
                }
            }
        }
        if !commands.is_empty() || !spawns.is_empty() {
            return Ok(UndoReport {
                dropped: 0,
                removed_text: String::new(),
                removed_media: None,
                removed_was_steered: false,
                restored: Vec::new(),
                deleted_created: Vec::new(),
                unrestorable: Vec::new(),
                commands,
                spawns,
                notes: vec!["uncovered commands or spawns make this turn non-reversible".into()],
            });
        }
        let active_checkpoints = self.active_checkpoints()?;
        let covered = active_checkpoints
            .into_iter()
            .filter(|checkpoint| {
                checkpoint.manifest.event_n > user_index
                    && checkpoint.manifest.event_n <= events.len()
            })
            .collect::<Vec<_>>();
        let Some(checkpoint_id) = covered.first().map(|checkpoint| checkpoint.id) else {
            return Ok(UndoReport {
                dropped: 0,
                removed_text: String::new(),
                removed_media: None,
                removed_was_steered: false,
                restored: Vec::new(),
                deleted_created: Vec::new(),
                unrestorable: vec!["no checkpoint covers the latest user turn".into()],
                commands,
                spawns,
                notes: Vec::new(),
            });
        };
        if covered.len() != 1 {
            return Ok(UndoReport {
                dropped: 0,
                removed_text: String::new(),
                removed_media: None,
                removed_was_steered: false,
                restored: Vec::new(),
                deleted_created: Vec::new(),
                unrestorable: covered
                    .iter()
                    .map(|checkpoint| format!("ambiguous checkpoint coverage: c{}", checkpoint.id))
                    .collect(),
                commands,
                spawns,
                notes: vec![
                    "undo refused because multiple active checkpoints may cover the turn".into(),
                ],
            });
        }
        let checkpoint = &covered[0];
        let covered_paths = checkpoint
            .manifest
            .files
            .iter()
            .chain(&checkpoint.manifest.missing)
            .map(|path| normalize_absolute_path(Path::new(path)))
            .collect::<io::Result<std::collections::HashSet<_>>>()?;
        let mut uncovered = Vec::new();
        for (offset, event) in tail.iter().enumerate() {
            if event.kind() != Some("action") {
                continue;
            }
            let tool = event
                .get("tool")
                .or_else(|| event.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            if matches!(tool, "read" | "map" | "search" | "todo" | "note")
                || super::session_tool_row(event.raw_fields())
            {
                continue;
            }
            if !matches!(tool, "edit" | "write") {
                uncovered.push(format!("unsupported effect: {tool}"));
                continue;
            }
            let args = event.get("arguments");
            let path = args
                .and_then(|args| args.get("path"))
                .or_else(|| event.get("path"))
                .and_then(Value::as_str);
            let absolute = path.map(|path| {
                let path = Path::new(path);
                if path.is_absolute() {
                    path.to_path_buf()
                } else {
                    workspace_root.join(path)
                }
            });
            let path_is_covered = absolute
                .as_deref()
                .map(normalize_absolute_path)
                .transpose()?
                .is_some_and(|path| covered_paths.contains(&path));
            if !path_is_covered || user_index + offset < checkpoint.manifest.event_n {
                uncovered.push(format!(
                    "{tool} is not covered by a preceding checkpoint: {}",
                    path.unwrap_or("unknown path")
                ));
            }
        }
        if !uncovered.is_empty() || !checkpoint.restorable {
            if !checkpoint.restorable {
                uncovered.push(format!("checkpoint c{checkpoint_id} is not restorable"));
            }
            return Ok(UndoReport {
                dropped: 0,
                removed_text: String::new(),
                removed_media: None,
                removed_was_steered: false,
                restored: Vec::new(),
                deleted_created: Vec::new(),
                unrestorable: uncovered,
                commands,
                spawns,
                notes: vec!["undo refused because effect coverage is incomplete".into()],
            });
        }
        let removed = events[user_index].clone();
        let report =
            self.restore_checkpoint_locked(checkpoint_id, workspace_root, Some(user_index));
        let report = report?;
        Ok(UndoReport {
            dropped: tail.len(),
            removed_text: removed
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            removed_media: removed.get("media").cloned(),
            removed_was_steered: removed
                .get("steer")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            restored: report.restored,
            deleted_created: report.deleted,
            unrestorable: Vec::new(),
            commands,
            spawns,
            notes: vec!["checkpoint-backed undo; receipt reversal was not required".into()],
        })
    }

    fn restore_checkpoint_locked(
        &mut self,
        id: u64,
        workspace_root: &Path,
        cut_override: Option<usize>,
    ) -> io::Result<RestoreReport> {
        let workspace_root = fs::canonicalize(workspace_root)?;
        self.reload_full()?;
        if self.valid_bytes != self.disk_bytes {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "cannot restore a torn journal",
            ));
        }
        let source_sha256 = sha256_hex(&fs::read(&self.events_path).or_else(|error| {
            if error.kind() == ErrorKind::NotFound {
                Ok(Vec::new())
            } else {
                Err(error)
            }
        })?);
        let inspection = self.inspect_checkpoint(id)?;
        if !inspection.restorable {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("checkpoint c{id} is not restorable"),
            ));
        }
        if inspection.manifest.event_n > self.events.len() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "checkpoint boundary exceeds journal",
            ));
        }
        // Python applies every later active snapshot in reverse order. Until
        // the transaction supports that case, refuse instead of dropping it.
        if self
            .active_checkpoints()?
            .iter()
            .any(|checkpoint| checkpoint.id > id)
        {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "restore of later active checkpoints is not implemented; no files were changed",
            ));
        }
        for path in &inspection.manifest.files {
            ensure_within_workspace(&workspace_root, Path::new(path))?;
        }
        for path in &inspection.manifest.missing {
            ensure_within_workspace(&workspace_root, Path::new(path))?;
        }

        if let Some(parent) = self.session_dir.join("restore-backups").parent() {
            fs::create_dir_all(parent)?;
        }

        let operation_id = format!("restore-{}", unix_nanos());
        let backup_dir = self.session_dir.join("restore-backups").join(&operation_id);
        let intent_path = self.session_dir.join(".restore-intent.json");
        let checkpoint_dir = self.session_dir.join("ckpt").join(format!("c{id}"));
        let mut entries = Vec::new();
        let mut backup_entries = Vec::new();
        let mut targets = inspection
            .manifest
            .files
            .iter()
            .chain(inspection.manifest.missing.iter())
            .cloned()
            .collect::<Vec<_>>();
        targets.sort();
        targets.dedup();

        for target in &targets {
            let path = Path::new(target);
            let before = capture_file_state(path)?;
            let mut steps = Vec::new();
            if let Some(blob) = inspection.manifest.blobs.get(target) {
                steps.push(RestoreStep {
                    missing: false,
                    blob: Some(blob.clone()),
                    mode: inspection.manifest.modes.get(target).copied(),
                    sha256: Some(sha256_hex(&read_regular_file(&checkpoint_dir.join(blob))?)),
                });
            } else {
                steps.push(RestoreStep {
                    missing: true,
                    blob: None,
                    mode: None,
                    sha256: None,
                });
            }
            entries.push(RestoreEntry {
                target: target.clone(),
                before_missing: before.missing,
                before_blob: before.blob.clone(),
                before_mode: before.mode,
                before_sha256: before.sha256.clone(),
                steps,
                completed_steps: 0,
            });
            backup_entries.push(RestoreBackupEntry {
                target: target.clone(),
                missing: before.missing,
                blob: before.blob,
                mode: before.mode,
                sha256: before.sha256,
            });
        }

        let cut_event_n = cut_override.unwrap_or(inspection.manifest.event_n);
        let mut intent = RestoreIntent {
            schema: "kepik.restore-intent/1".into(),
            operation_id: operation_id.clone(),
            workspace_root: workspace_root.to_string_lossy().into_owned(),
            checkpoint_id: id,
            cut_event_n,
            entries,
            journal_committed: false,
            source_sha256: Some(source_sha256),
            reason: if cut_override.is_some() {
                "undo".into()
            } else {
                "rewind".into()
            },
        };
        let backup_manifest = RestoreBackupManifest {
            operation_id: operation_id.clone(),
            entries: backup_entries,
        };
        for entry in &backup_manifest.entries {
            if let Some(blob) = &entry.blob {
                let source = Path::new(&entry.target);
                let bytes = fs::read(source)?;
                if entry.sha256.as_deref() != Some(sha256_hex(&bytes).as_str()) {
                    return Err(io::Error::new(
                        ErrorKind::WouldBlock,
                        "restore backup source changed",
                    ));
                }
                atomic_write(&backup_dir.join(blob), &bytes)
                    .map_err(|error| with_context(error, "write restore backup blob"))?;
            }
        }
        atomic_write(
            &backup_dir.join("manifest.json"),
            &serde_json::to_vec(&backup_manifest).map_err(json_error)?,
        )
        .map_err(|error| with_context(error, "write restore backup manifest"))?;
        atomic_write(
            &intent_path,
            &serde_json::to_vec(&intent).map_err(json_error)?,
        )
        .map_err(|error| with_context(error, "write restore intent"))?;

        let apply_result = (|| {
            let mut target_locks = Vec::new();
            for entry in &intent.entries {
                let lock = open_lock(&self.path_lock_path(Path::new(&entry.target)))?;
                lock.lock_exclusive()?;
                target_locks.push(lock);
            }
            for entry_index in 0..intent.entries.len() {
                let entry = &mut intent.entries[entry_index];
                let step = &entry.steps[0];
                let target = Path::new(&entry.target);
                ensure_within_workspace(Path::new(&intent.workspace_root), target)?;
                if entry.completed_steps == 0 {
                    let current = capture_file_state(target)?;
                    if current.missing != entry.before_missing
                        || current.sha256 != entry.before_sha256
                    {
                        return Err(io::Error::new(
                            ErrorKind::WouldBlock,
                            format!("target changed outside restore operation: {}", entry.target),
                        ));
                    }
                }
                if step.missing {
                    if let Ok(metadata) = fs::symlink_metadata(target) {
                        if metadata.file_type().is_symlink() {
                            return Err(io::Error::new(
                                ErrorKind::PermissionDenied,
                                format!("restore refuses symlink target: {}", entry.target),
                            ));
                        }
                        fs::remove_file(target)
                            .map_err(|error| with_context(error, "delete restore target"))?;
                        sync_parent(target)?;
                    }
                } else {
                    let blob = step.blob.as_ref().ok_or_else(|| {
                        io::Error::new(ErrorKind::InvalidData, "restore step has no blob")
                    })?;
                    let parent = target.parent().ok_or_else(|| {
                        io::Error::new(ErrorKind::InvalidInput, "restore target has no parent")
                    })?;
                    fs::create_dir_all(parent)?;
                    ensure_within_workspace(Path::new(&intent.workspace_root), target)?;
                    let bytes = read_regular_file(&checkpoint_dir.join(blob))?;
                    if step.sha256.as_deref() != Some(sha256_hex(&bytes).as_str()) {
                        return Err(io::Error::new(
                            ErrorKind::InvalidData,
                            "checkpoint blob changed during restore",
                        ));
                    }
                    atomic_write(target, &bytes)
                        .map_err(|error| with_context(error, "write restored target"))?;
                    if let Some(mode) = step.mode {
                        set_file_mode(target, mode)?;
                    }
                }
                entry.completed_steps = 1;
                atomic_write(
                    &intent_path,
                    &serde_json::to_vec(&intent).map_err(json_error)?,
                )?;
            }

            let archived_events = self.finish_restore_journal(&intent)?;
            intent.journal_committed = true;
            atomic_write(
                &intent_path,
                &serde_json::to_vec(&intent).map_err(json_error)?,
            )?;
            fs::remove_file(&intent_path)?;
            sync_parent(&self.events_path)?;
            Ok(RestoreReport {
                operation_id,
                checkpoint_id: id,
                cut_event_n: intent.cut_event_n,
                restored: intent
                    .entries
                    .iter()
                    .filter(|entry| !entry.steps[0].missing)
                    .map(|entry| entry.target.clone())
                    .collect(),
                deleted: intent
                    .entries
                    .iter()
                    .filter(|entry| entry.steps[0].missing)
                    .map(|entry| entry.target.clone())
                    .collect(),
                archived_events,
            })
        })();
        if apply_result.is_err() {
            // Keep the intent for explicit inspection/recovery. Never silently
            // remove it after an external edit or partial mutation.
            let _ = atomic_write(
                &intent_path,
                &serde_json::to_vec(&intent).map_err(json_error)?,
            );
        }
        apply_result
    }

    fn path_lock_path(&self, path: &Path) -> PathBuf {
        let key = checkpoint_path_key(
            &normalize_absolute_path(path).unwrap_or_else(|_| path.to_string_lossy().into_owned()),
        );
        self.session_dir
            .parent()
            .and_then(Path::parent)
            .map(|home| home.join("locks").join(format!("{key}.lock")))
            .unwrap_or_else(|| self.session_dir.join(format!(".{key}.lock")))
    }

    // An edit, undo or rewind can cut into the inherited prefix. Never let
    // its old length hide new requests written at the reused positions.
    fn renumber_after_cut(fields: &mut Map<String, Value>, n: usize, kept: usize) {
        fields.insert("n".into(), Value::from(n));
        if n == 0
            && fields.get("kind").and_then(Value::as_str) == Some("meta")
            && fields
                .get("forked_event_count")
                .and_then(Value::as_u64)
                .is_some_and(|len| len >= kept as u64)
        {
            fields.insert(
                "forked_event_count".into(),
                Value::from(kept.saturating_sub(1)),
            );
        }
    }

    /// Atomically truncate the journal to `upto` events, archiving any removed
    /// tail into a timestamped or operation-tagged JSONL file in the session
    /// directory and renumbering the kept events sequentially.
    pub fn cut_and_archive(
        &mut self,
        upto: usize,
        reason: &str,
        operation_id: Option<&str>,
    ) -> io::Result<usize> {
        let lock = open_lock(&self.lock_path)?;
        lock.lock_exclusive()?;
        // A different writer may have appended after the caller selected
        // a turn. Never archive unseen messages under a stale cut index.
        let expected = self.prefix_hash.clone().finalize();
        self.reload_full()?;
        if self.prefix_hash.clone().finalize() != expected || self.valid_bytes != self.disk_bytes {
            return Err(io::Error::other(
                "Conversation changed before the history cut.",
            ));
        }
        if upto > self.events.len() {
            let _ = lock.unlock();
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "journal cut outside event range",
            ));
        }
        let tail = self.events[upto..].to_vec();
        let archive_name = operation_id
            .map(|id| format!("{reason}-{id}.jsonl"))
            .unwrap_or_else(|| format!("{reason}-{}.jsonl", unix_nanos()));
        if !tail.is_empty() {
            atomic_write(
                &self.session_dir.join(archive_name),
                tail.iter()
                    .map(|event| {
                        serde_json::to_string(&event.fields).map(|line| format!("{line}\n"))
                    })
                    .collect::<Result<String, _>>()?
                    .as_bytes(),
            )?;
        }
        let kept = self.events[..upto]
            .iter()
            .enumerate()
            .map(|(n, event)| {
                let mut fields = event.fields.clone();
                Self::renumber_after_cut(&mut fields, n, upto);
                serde_json::to_string(&fields).map(|line| format!("{line}\n"))
            })
            .collect::<Result<String, _>>()?;
        atomic_write(&self.events_path, kept.as_bytes())?;
        self.reload_full()?;
        let unlock = lock.unlock();
        unlock?;
        Ok(tail.len())
    }

    /// Continue a closed dialogue under an already-open project capability.
    /// Preserve the source and publish a complete child in one rename. Only
    /// dialogue and its receipts cross this boundary, never pending commands,
    /// mounts, queue claims, approvals or workspace configuration.
    pub fn continue_in_project(
        &self,
        child_id: &str,
        files: &crate::tools::FsTool,
    ) -> io::Result<Self> {
        validate_session_id(child_id)?;
        if !self.is_folderless()? || self.turn_is_open() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "Expected a closed chat without a project.",
            ));
        }
        let sessions = self
            .session_dir
            .parent()
            .ok_or_else(|| io::Error::other("Missing sessions directory."))?;
        let source = self
            .session_dir
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| io::Error::other("Invalid source id."))?;
        let destination = sessions.join(child_id);
        if destination.try_exists()? {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                "Session already exists.",
            ));
        }
        let mut meta = self.meta();
        meta.retain(|key, _| {
            matches!(
                key.as_str(),
                "model" | "title" | "connection" | "reasoning_effort" | "model_facts"
            )
        });
        meta.insert("parent".into(), Value::from(source));
        meta.insert("continued_from".into(), Value::from(source));
        meta.insert(
            "continued_event_count".into(),
            Value::from(self.event_count()),
        );
        meta.insert(
            "cwd".into(),
            Value::from(
                files
                    .workspace_root()
                    .to_str()
                    .ok_or_else(|| io::Error::other("Invalid project name."))?,
            ),
        );
        // A leading dot keeps the unpublished directory out of all session lists.
        let stage_name = format!(".continue-{child_id}");
        let staging = sessions.join(&stage_name);
        let path = staging.join("events.jsonl");
        #[cfg(target_os = "linux")]
        let target = crate::tools::capability::RootedDir::new(sessions.to_owned())?
            .resolve_parent(child_id)?;
        fs::create_dir(&staging)?;
        let mut owned = None;
        let publish = (|| {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
            let file = options.open(&path)?;
            let write = self
                .write_continuation(&file, meta)
                .and_then(|_| file.sync_all());
            let signature = FileSignature::from_file(&file)?;
            owned = Some(signature);
            write?;
            sync_parent(&path)?;
            #[cfg(test)]
            tests::run_race_hook("continue_publish", &destination);
            ensure_signature(&path, signature)?;
            drop(file);
            // Do not replace even an empty session reserved during the copy.
            #[cfg(target_os = "linux")]
            {
                target.rename_from_sibling(stage_name.as_ref(), true)
            }
            #[cfg(not(target_os = "linux"))]
            {
                if destination.try_exists()? {
                    return Err(io::Error::from(ErrorKind::AlreadyExists));
                }
                fs::rename(&staging, &destination)
            }
        })();
        if let Err(error) = publish {
            // Never recurse into foreign contents or clean up after publication.
            if owned.is_some_and(|s| ensure_signature(&path, s).is_ok()) {
                let _ = fs::remove_file(&path);
            }
            let _ = fs::remove_dir(&staging);
            return Err(error);
        }
        sync_parent(&destination)?;
        Self::load(destination)
    }

    // Only the private staging file may batch records. Live appends still sync
    // every receipt before returning to the caller.
    fn write_continuation(&self, file: &File, meta: Map<String, Value>) -> io::Result<()> {
        let dialogue = self.events.iter().filter_map(|event| {
            let kind @ ("turn_start" | "user" | "assistant" | "action" | "tool_result" | "turn_end"
            | "error" | "note") = event.kind()?
            else {
                return None;
            };
            let mut fields = event.fields.clone();
            if kind == "user" {
                // A delivered steering message stays in the conversation.
                // Its queue owner, revision and claim belong to the source.
                fields.retain(|key, _| matches!(key.as_str(), "text" | "turn_id" | "steer"));
            }
            Some((kind, fields))
        });
        let mut writer = io::BufWriter::new(file);
        let rows = std::iter::once(("meta", meta)).chain(dialogue);
        for (n, (kind, fields)) in rows.enumerate() {
            let event = JournalEvent::for_write(n, kind, fields);
            serde_json::to_writer(&mut writer, &event.fields)?;
            writer.write_all(b"\n")?;
        }
        writer.flush()
    }

    /// Create a child journal by replaying a selected conversation prefix.
    /// Live queue/attachment state is omitted; event sequence numbers are
    /// freshly assigned in the child.
    pub fn fork(&self, child_session_id: &str, at_n: Option<usize>) -> io::Result<Self> {
        validate_session_id(child_session_id)?;
        let upto = at_n.unwrap_or(self.events.len());
        if upto > self.events.len() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "fork boundary outside journal",
            ));
        }
        let kepik_home = self
            .session_dir
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "invalid session directory"))?;
        let parent_id = self
            .session_dir
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "invalid session id"))?;
        // CAP-03 fork_loses_model (intentional defect-fix divergence from the
        // Python oracle, kern/journal.py:758/769-772/857): merge every prefix
        // meta payload — including the model fact — into the child metadata,
        // mirroring the native fork (native_journal.rs prefix-meta merge).
        // The oracle emits model=null and loses the session model on fork;
        // carrying it keeps a forked session resumable on the parent's exact
        // model. `parent`/`cwd` are then re-asserted for the child lineage.
        let mut metadata = Self::prefix_meta(&self.events[..upto]);
        metadata.remove("continued_from");
        metadata.remove("continued_event_count");
        if self.is_folderless()? {
            if metadata.get("folderless") != Some(&Value::Bool(true)) {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    "Fork omitted chat scope.",
                ));
            }
        } else if !metadata.get("cwd").is_some_and(Value::is_string) {
            metadata.insert("cwd".into(), Value::from("."));
        }
        metadata.insert("parent".into(), Value::String(parent_id.to_owned()));
        let copied = self.events[..upto].iter().filter(|event| {
            !matches!(
                event.kind(),
                Some("meta" | "mount" | "subagent_spawn" | "subagent_finish" | "steer")
            )
        });
        // Count only rows copied after the fresh meta. A nested fork has
        // its own boundary even if the parent already carried one.
        metadata.insert(
            "forked_event_count".into(),
            Value::from(copied.clone().count()),
        );
        // Never append a copy into an existing child (or into the parent).
        // Reserve the directory atomically before writing its first event.
        fs::create_dir(kepik_home.join("sessions").join(child_session_id))?;
        let mut child = Self::new(kepik_home, child_session_id)?;
        child.emit("meta", Value::Object(metadata))?;
        for event in copied {
            let mut fields = event.fields.clone();
            fields.remove("n");
            fields.remove("ts");
            fields.remove("kind");
            let kind = event.kind().ok_or_else(|| {
                io::Error::new(ErrorKind::InvalidData, "journal event has no kind")
            })?;
            child.emit(kind, Value::Object(fields))?;
        }
        if child.turn_is_open() {
            child.emit("turn_end", serde_json::json!({"reason":"fork"}))?;
        }
        copy_session_uploads(&self.session_dir, &child.session_dir)?;
        Ok(child)
    }

    fn reload_full(&mut self) -> io::Result<()> {
        let Some((raw, signature)) = read_journal_snapshot(&self.events_path)? else {
            self.events.clear();
            self.valid_bytes = 0;
            self.disk_bytes = 0;
            self.read_offset = 0;
            self.warnings.clear();
            self.signature = None;
            self.prefix_hash = Sha256::new();
            return Ok(());
        };
        let disk_bytes = raw.len() as u64;
        let mut events = Vec::new();
        let mut warnings = Vec::new();
        let mut valid_bytes = 0_u64;
        // Only the final slice can lack an LF. Parse it too: a complete
        // object without a terminator still belongs to the verified prefix.
        for line in raw.split_inclusive(|byte| *byte == b'\n') {
            let terminated = line.strip_suffix(b"\n");
            match parse_event(terminated.unwrap_or(line)) {
                Ok(event) => {
                    events.push(event);
                    valid_bytes += line.len() as u64;
                }
                Err(error) if terminated.is_none() => {
                    warnings.push(format!(
                        "torn final journal line; preserved before next append: {error}"
                    ));
                    break;
                }
                Err(error) => return Err(io::Error::new(ErrorKind::InvalidData, error)),
            }
        }
        // Commit a complete parse atomically. A malformed replacement must
        // not leave callers observing the valid prefix as if it were the whole
        // journal. `read_offset` deliberately stops before an incomplete tail
        // so the next refresh retries those bytes together with any completion.
        self.events = events;
        self.valid_bytes = valid_bytes;
        self.disk_bytes = disk_bytes;
        self.read_offset = valid_bytes;
        self.warnings = warnings;
        self.signature = Some(signature);
        self.prefix_hash = Sha256::new();
        self.prefix_hash.update(&raw[..valid_bytes as usize]);
        Ok(())
    }

    fn absorb_or_reload_for_writer(&mut self, repair_torn_tail: bool) -> io::Result<()> {
        let Some(signature) = self.signature else {
            self.reload_full()?;
            if repair_torn_tail && self.valid_bytes < self.disk_bytes {
                self.repair_torn_tail()?;
            }
            return Ok(());
        };
        let current = file_signature(&self.events_path)?;
        if current == Some(signature) {
            return Ok(());
        }
        let replaced = match current {
            #[cfg(unix)]
            Some(current) => current.device != signature.device || current.inode != signature.inode,
            #[cfg(windows)]
            Some(current) => current.identity.is_none() || current.identity != signature.identity,
            #[cfg(not(any(unix, windows)))]
            Some(_) => false,
            None => true,
        };
        if replaced || current.is_none_or(|current| current.len <= self.read_offset) {
            self.reload_full()?;
            if repair_torn_tail && self.valid_bytes < self.disk_bytes {
                self.repair_torn_tail()?;
            }
            return Ok(());
        }
        let Some((raw, read_signature)) = read_journal_snapshot(&self.events_path)? else {
            return Err(journal_changed());
        };
        #[cfg(unix)]
        if read_signature.device != signature.device || read_signature.inode != signature.inode {
            return self.reload_full();
        }
        #[cfg(windows)]
        if read_signature.identity != signature.identity {
            return self.reload_full();
        }
        if raw.len() < self.read_offset as usize
            || (self.read_offset > 0 && raw[self.read_offset as usize - 1] != b'\n')
        {
            return self.reload_full();
        }
        let mut prefix = Sha256::new();
        prefix.update(&raw[..self.read_offset as usize]);
        if prefix.clone().finalize() != self.prefix_hash.clone().finalize() {
            return self.reload_full();
        }
        let tail = &raw[self.read_offset as usize..];
        if !tail.ends_with(b"\n") {
            self.reload_full()?;
            if repair_torn_tail && self.valid_bytes < self.disk_bytes {
                self.repair_torn_tail()?;
            }
            return Ok(());
        }
        let mut parsed = Vec::new();
        for line in tail.split_inclusive(|byte| *byte == b'\n') {
            let line = line.strip_suffix(b"\n").unwrap_or(line);
            match parse_event(line) {
                Ok(event) => parsed.push(event),
                Err(_) => return self.reload_full(),
            }
        }
        if let (Some(last), Some(first)) = (self.events.last(), parsed.first()) {
            if first.n() != Some(last.n().unwrap_or(0) + 1) {
                return self.reload_full();
            }
        }
        self.warnings.clear();
        self.events.extend(parsed);
        self.valid_bytes = raw.len() as u64;
        self.disk_bytes = self.valid_bytes;
        self.read_offset = self.valid_bytes;
        self.signature = Some(read_signature);
        self.prefix_hash.update(tail);
        Ok(())
    }

    fn repair_torn_tail(&mut self) -> io::Result<()> {
        let expected = self.signature.ok_or_else(journal_changed)?;
        let (raw, source) =
            read_journal_snapshot(&self.events_path)?.ok_or_else(journal_changed)?;
        if source != expected {
            return Err(journal_changed());
        }
        if self.valid_bytes >= raw.len() as u64 {
            return Ok(());
        }
        let torn = self.session_dir.join(format!("torn-{}.bin", unix_nanos()));
        atomic_write(&torn, &raw[self.valid_bytes as usize..])?;
        atomic_write_checked(&self.events_path, &raw[..self.valid_bytes as usize], || {
            #[cfg(test)]
            tests::run_race_hook("repair_replace", &self.events_path);
            ensure_signature(&self.events_path, source)
        })?;
        // Never absorb a foreign replacement's signature without its contents.
        self.reload_full()
    }
}

fn parse_event(bytes: &[u8]) -> Result<JournalEvent, String> {
    let value: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let Value::Object(fields) = value else {
        return Err("journal event is not an object".into());
    };
    match fields.get("kind").and_then(Value::as_str) {
        Some(kind) if !kind.is_empty() => Ok(JournalEvent { fields }),
        _ => Err("journal event has no non-empty kind".into()),
    }
}

fn validate_session_id(session_id: &str) -> io::Result<()> {
    if session_id.is_empty()
        || session_id.len() > SESSION_ID_MAX
        || !session_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "invalid session id",
        ));
    }
    Ok(())
}

fn open_lock(path: &Path) -> io::Result<File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    open_lock_in_existing_dir(path)
}

fn open_lock_in_existing_dir(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
}

fn event_lock(path: &Path, kind: &str) -> io::Result<File> {
    if kind.trim().is_empty() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "event kind is empty",
        ));
    }
    open_lock(path)
}

fn with_writer_lock<T>(lock: File, write: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    lock.lock_exclusive()?;
    let result = write();
    let unlock = lock.unlock();
    match (result, unlock) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), _) | (Ok(_), Err(error)) => Err(error),
    }
}

fn journal_changed() -> io::Error {
    io::Error::new(
        ErrorKind::WouldBlock,
        "journal changed during I/O; retry after reload",
    )
}

fn ensure_signature(path: &Path, expected: FileSignature) -> io::Result<()> {
    if file_signature(path)? != Some(expected) {
        return Err(journal_changed());
    }
    Ok(())
}

fn read_journal_snapshot(path: &Path) -> io::Result<Option<(Vec<u8>, FileSignature)>> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    // Another writer may append while a client opens a live transcript.
    // Retry only growth on this same handle. Never replay a write or follow
    // a replacement path. Each attempt must produce a stable snapshot.
    let mut raw = Vec::new();
    for attempt in 0..3 {
        let signature = FileSignature::from_file(&file)?;
        file.read_to_end(&mut raw)?;
        #[cfg(test)]
        tests::run_race_hook("snapshot_read", path);
        let mut after = FileSignature::from_file(&file)?;
        if after == signature && raw.len() as u64 == signature.len {
            #[cfg(test)]
            tests::run_race_hook("snapshot_verify", path);
            if file_signature(path)? == Some(signature) {
                return Ok(Some((raw, signature)));
            }
            // An append can also land between the handle and path checks.
            // Only growth of the original open file can justify another read.
            after = FileSignature::from_file(&file)?;
        }
        if after.len <= signature.len || attempt == 2 {
            break;
        }
        file.rewind()?;
        raw.clear();
    }
    Err(journal_changed())
}

#[cfg(windows)]
fn file_signature(path: &Path) -> io::Result<Option<FileSignature>> {
    use crate::tools::fs::windows_containment::FILE_FLAG_OPEN_REPARSE_POINT;
    use std::os::windows::fs::OpenOptionsExt;
    let file = match OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    FileSignature::from_file(&file).map(Some)
}

#[cfg(not(windows))]
fn file_signature(path: &Path) -> io::Result<Option<FileSignature>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "journal is not a regular file",
        ));
    }
    Ok(Some(FileSignature::from_metadata(&metadata)))
}

// Sync each newly created directory and its parent before acknowledging it.
fn create_dir_all_durable(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        create_dir_all_durable(parent)?;
    }
    match fs::create_dir(path) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists && path.is_dir() => {}
        Err(error) => return Err(error),
    }
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    sync_parent(path)
}

fn is_symlink_or_reparse_point(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    let mut builder = fs::DirBuilder::new();
    #[cfg(not(unix))]
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn is_valid_upload_batch_name(name: &str) -> bool {
    name.strip_prefix("attachments-").is_some_and(|hex| {
        matches!(hex.len(), 10 | 32) && hex.bytes().all(|b| b.is_ascii_hexdigit())
    })
}

fn is_valid_upload_slot_name(name: &str) -> bool {
    name.parse::<usize>()
        .is_ok_and(|slot| (1..=12).contains(&slot))
}

fn ensure_private_dir(path: &Path, created: &mut bool) -> io::Result<()> {
    if !*created {
        create_private_dir(path)?;
        *created = true;
    }
    Ok(())
}

fn copy_regular_file_no_follow(src: &Path, dst: &Path) -> io::Result<()> {
    let mut read_opts = OpenOptions::new();
    read_opts.read(true);
    #[cfg(unix)]
    read_opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let mut reader = match read_opts.open(src) {
        Ok(file) => file,
        #[cfg(unix)]
        Err(error) if error.raw_os_error() == Some(libc::ELOOP) => return Ok(()),
        Err(error) => return Err(error),
    };
    let meta = reader.metadata()?;
    if is_symlink_or_reparse_point(&meta) || !meta.is_file() {
        return Ok(());
    }
    let mut write_opts = OpenOptions::new();
    write_opts.write(true).create_new(true);
    #[cfg(unix)]
    write_opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    let mut writer = write_opts.open(dst)?;
    io::copy(&mut reader, &mut writer)?;
    writer.flush()?;
    Ok(())
}

fn copy_session_uploads(src_session_dir: &Path, dst_session_dir: &Path) -> io::Result<()> {
    let src_uploads = src_session_dir.join("uploads");
    let src_meta = match fs::symlink_metadata(&src_uploads) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if is_symlink_or_reparse_point(&src_meta) || !src_meta.is_dir() {
        return Ok(());
    }

    let dst_uploads = dst_session_dir.join("uploads");
    let mut uploads_created = false;

    for batch_entry in fs::read_dir(&src_uploads)? {
        let batch_entry = batch_entry?;
        let batch_name = batch_entry.file_name();
        let Some(batch_str) = batch_name.to_str() else {
            continue;
        };
        if !is_valid_upload_batch_name(batch_str) {
            continue;
        }
        let src_batch = batch_entry.path();
        let batch_meta = fs::symlink_metadata(&src_batch)?;
        if is_symlink_or_reparse_point(&batch_meta) || !batch_meta.is_dir() {
            continue;
        }

        let dst_batch = dst_uploads.join(&batch_name);
        let mut batch_created = false;

        for item_entry in fs::read_dir(&src_batch)? {
            let item_entry = item_entry?;
            let item_name = item_entry.file_name();
            let src_item = item_entry.path();
            let item_meta = fs::symlink_metadata(&src_item)?;
            if is_symlink_or_reparse_point(&item_meta) {
                continue;
            }
            if item_meta.is_file() {
                ensure_private_dir(&dst_uploads, &mut uploads_created)?;
                ensure_private_dir(&dst_batch, &mut batch_created)?;
                copy_regular_file_no_follow(&src_item, &dst_batch.join(&item_name))?;
            } else if item_meta.is_dir()
                && item_name.to_str().is_some_and(is_valid_upload_slot_name)
            {
                let dst_slot = dst_batch.join(&item_name);
                let mut slot_created = false;
                for leaf_entry in fs::read_dir(&src_item)? {
                    let leaf_entry = leaf_entry?;
                    let leaf_name = leaf_entry.file_name();
                    let src_leaf = leaf_entry.path();
                    let leaf_meta = fs::symlink_metadata(&src_leaf)?;
                    if is_symlink_or_reparse_point(&leaf_meta) || !leaf_meta.is_file() {
                        continue;
                    }
                    ensure_private_dir(&dst_uploads, &mut uploads_created)?;
                    ensure_private_dir(&dst_batch, &mut batch_created)?;
                    ensure_private_dir(&dst_slot, &mut slot_created)?;
                    copy_regular_file_no_follow(&src_leaf, &dst_slot.join(&leaf_name))?;
                }
            }
        }
    }
    Ok(())
}

fn ensure_checkpoint_directory(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(io::Error::new(
            ErrorKind::InvalidData,
            "checkpoint storage path is not a regular directory",
        )),
        Err(error) if error.kind() == ErrorKind::NotFound => match fs::create_dir(path) {
            Ok(()) => sync_parent(path),
            // Another checkpoint allocator may have won the create race.
            // Re-validate instead of trusting an unqualified `AlreadyExists`.
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                ensure_existing_directory(path)
            }
            Err(error) => Err(error),
        },
        Err(error) => Err(error),
    }
}

// Require an existing directory without following a symlink into it. This is
// the read-side counterpart of `ensure_checkpoint_directory`: readers must not
// follow a substituted checkpoint directory or manifest outside the session.
fn ensure_existing_directory(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(io::Error::new(
            ErrorKind::InvalidData,
            "checkpoint storage path is not a regular directory",
        )),
        Err(error) => Err(error),
    }
}

// A missing checkpoint root means "no checkpoints yet"; a substituted
// symlink or non-directory is refused instead of silently reporting none.
fn readable_checkpoint_root(session_dir: &Path) -> io::Result<Option<PathBuf>> {
    let root = session_dir.join("ckpt");
    match fs::symlink_metadata(&root) {
        Ok(metadata) if metadata.is_dir() => Ok(Some(root)),
        Ok(_) => Err(io::Error::new(
            ErrorKind::InvalidData,
            "checkpoint storage path is not a regular directory",
        )),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

// Read a regular file without following a symlink and without a special-file
// open. Used for checkpoint manifests and blobs so a swapped symlink cannot
// redirect a read outside the session directory.
fn read_regular_file(path: &Path) -> io::Result<Vec<u8>> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let mut file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "checkpoint entry is not a regular file",
        ));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_checked(path, bytes, || Ok(()))
}

fn atomic_write_checked(
    path: &Path,
    bytes: &[u8],
    before_replace: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = path.with_file_name(format!(
        ".{}.{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        unix_nanos()
    ));
    // Do not remove a pre-existing temporary file if exclusive creation fails.
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        before_replace()?;
        fs::rename(&temp, path)?;
        sync_parent(path)
    })();
    drop(file);
    let _ = fs::remove_file(&temp);
    result
}

fn sync_parent(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        if let Some(parent) = path.parent() {
            File::open(parent)?.sync_all()?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn unix_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |duration| duration.as_secs_f64())
}

fn unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos())
}

fn sha256_hex(bytes: &[u8]) -> String {
    // The storage boundary only needs a stable content address. Use the
    // already-shipped SHA-256 implementation from the workspace dependency.
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn encode_events(events: &[JournalEvent]) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for event in events {
        serde_json::to_writer(&mut bytes, &event.fields).map_err(json_error)?;
        bytes.push(b'\n');
    }
    Ok(bytes)
}

fn normalize_absolute_path(path: &Path) -> io::Result<String> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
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
    Ok(normalized.to_string_lossy().into_owned())
}

fn checkpoint_path_key(path: &str) -> String {
    #[cfg(windows)]
    let path = path.to_lowercase();
    #[cfg(not(windows))]
    let path = path.to_owned();
    sha256_hex(path.as_bytes())
}

#[derive(Debug, Clone)]
struct FileState {
    missing: bool,
    blob: Option<String>,
    mode: Option<u32>,
    sha256: Option<String>,
}

fn capture_file_state(path: &Path) -> io::Result<FileState> {
    let link_metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok(FileState {
                missing: true,
                blob: None,
                mode: None,
                sha256: None,
            });
        }
        Err(error) => return Err(error),
    };
    if link_metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            format!("restore refuses symlink target: {}", path.display()),
        ));
    }
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("restore target is not a regular file: {}", path.display()),
        ));
    }
    let bytes = fs::read(path)?;
    Ok(FileState {
        missing: false,
        blob: Some(checkpoint_path_key(&normalize_absolute_path(path)?)),
        mode: Some(file_mode(&metadata)),
        sha256: Some(sha256_hex(&bytes)),
    })
}

fn ensure_within_workspace(root: &Path, target: &Path) -> io::Result<()> {
    let absolute = PathBuf::from(normalize_absolute_path(target)?);
    let resolved = if absolute.exists() {
        fs::canonicalize(&absolute)?
    } else {
        let parent = absolute.parent().ok_or_else(|| {
            io::Error::new(ErrorKind::InvalidInput, "restore target has no parent")
        })?;
        fs::canonicalize(parent)?.join(absolute.file_name().ok_or_else(|| {
            io::Error::new(ErrorKind::InvalidInput, "restore target has no filename")
        })?)
    };
    if resolved == root || !resolved.starts_with(root) {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            format!(
                "restore target escapes workspace root: {}",
                resolved.display()
            ),
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn set_file_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_file_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn file_mode(metadata: &fs::Metadata) -> u32 {
    metadata.mode()
}

#[cfg(not(unix))]
fn file_mode(_metadata: &fs::Metadata) -> u32 {
    0
}

fn json_error(error: serde_json::Error) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, error)
}

fn with_context(error: io::Error, context: &str) -> io::Error {
    io::Error::new(error.kind(), format!("{context}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    type RaceHook = (&'static str, Box<dyn FnOnce(&Path)>);
    thread_local! {
        static RACE_HOOK: std::cell::RefCell<Option<RaceHook>> = const {
            std::cell::RefCell::new(None)
        };
    }

    pub(super) fn run_race_hook(stage: &str, path: &Path) {
        let hook = RACE_HOOK.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.as_ref().is_some_and(|(target, _)| *target == stage) {
                slot.take()
            } else {
                None
            }
        });
        if let Some((_, hook)) = hook {
            hook(path);
        }
    }

    #[test]
    fn durability_append_refuses_rotation_after_reload_and_retries_densely() {
        for initially_empty in [false, true] {
            let root = tempdir().unwrap();
            let mut journal = Journal::new(root.path(), "rotate-race").unwrap();
            if !initially_empty {
                journal
                    .emit("user", serde_json::json!({"text":"old"}))
                    .unwrap();
            }
            let replacement = b"{\"n\":0,\"kind\":\"user\",\"text\":\"replacement\"}\n{\"n\":1,\"kind\":\"assistant\"}\n";
            RACE_HOOK.with(|slot| {
                *slot.borrow_mut() = Some((
                    "append_open",
                    Box::new(move |path| {
                        if !initially_empty {
                            fs::rename(path, path.with_file_name("events.1.jsonl")).unwrap();
                        }
                        fs::write(path, replacement).unwrap();
                    }),
                ));
            });
            let error = journal.emit("turn_end", serde_json::json!({})).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::WouldBlock);
            assert_eq!(fs::read(journal.events_path()).unwrap(), replacement);
            let event = journal.emit("turn_end", serde_json::json!({})).unwrap();
            assert_eq!(event.n(), Some(2));
            assert_eq!(
                Journal::open_existing(root.path(), "rotate-race")
                    .unwrap()
                    .event_count(),
                3
            );
        }
    }

    #[test]
    fn durability_repair_refuses_foreign_completion_or_rotation_before_replace() {
        for rotate in [false, true] {
            let root = tempdir().unwrap();
            let mut journal = Journal::new(root.path(), "repair-race").unwrap();
            journal.emit("user", serde_json::json!({})).unwrap();
            let torn = b"{\"n\":1,\"kind\":\"assistant\"";
            OpenOptions::new()
                .append(true)
                .open(journal.events_path())
                .unwrap()
                .write_all(torn)
                .unwrap();
            RACE_HOOK.with(|slot| {
                *slot.borrow_mut() = Some((
                    "repair_replace",
                    Box::new(move |path| {
                        if rotate {
                            fs::rename(path, path.with_file_name("events.1.jsonl")).unwrap();
                            fs::write(
                                path,
                                b"{\"n\":0,\"kind\":\"user\",\"text\":\"replacement\"}\n",
                            )
                            .unwrap();
                        } else {
                            OpenOptions::new()
                                .append(true)
                                .open(path)
                                .unwrap()
                                .write_all(b"}\n")
                                .unwrap();
                        }
                    }),
                ));
            });
            let error = journal.emit("turn_end", serde_json::json!({})).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::WouldBlock);
            let before_retry = fs::read(journal.events_path()).unwrap();
            let replay = Journal::open_existing(root.path(), "repair-race").unwrap();
            assert_eq!(replay.event_count(), if rotate { 1 } else { 2 });
            assert!(replay.warnings().is_empty());
            let event = journal.emit("turn_end", serde_json::json!({})).unwrap();
            assert_eq!(event.n(), Some(if rotate { 1 } else { 2 }));
            assert!(fs::read(journal.events_path())
                .unwrap()
                .starts_with(&before_retry));
            let archive = fs::read_dir(journal.session_dir())
                .unwrap()
                .map(Result::unwrap)
                .find(|entry| entry.file_name().to_string_lossy().starts_with("torn-"))
                .unwrap();
            assert_eq!(fs::read(archive.path()).unwrap(), torn);
        }
    }

    #[test]
    fn conditional_receipt_holds_the_writer_lock_and_commits_only_once() {
        let root = tempdir().unwrap();
        let journal = Journal::new(root.path(), "conditional").unwrap();
        for first in [true, false] {
            let emitted = Journal::emit_if(
                root.path(),
                "conditional",
                "approval_timeout",
                serde_json::json!({}),
                |events| {
                    let contender = open_lock(&journal.lock_path).unwrap();
                    assert_eq!(
                        FileExt::try_lock_exclusive(&contender)
                            .unwrap_err()
                            .raw_os_error(),
                        fs2::lock_contended_error().raw_os_error()
                    );
                    events.is_empty()
                },
            )
            .unwrap();
            assert_eq!(emitted, first);
        }
        let current = Journal::open_existing(root.path(), "conditional").unwrap();
        assert_eq!(current.event_count(), 1);
    }

    #[test]
    fn snapshot_reloads_a_concurrent_append_without_duplicating_rows() {
        for stage in ["snapshot_read", "snapshot_verify"] {
            let root = tempdir().unwrap();
            let mut original = Journal::new(root.path(), "live-read").unwrap();
            original.emit("user", serde_json::json!({})).unwrap();
            RACE_HOOK.with(|slot| {
                *slot.borrow_mut() = Some((
                    stage,
                    Box::new(|path| {
                        OpenOptions::new()
                            .append(true)
                            .open(path)
                            .unwrap()
                            .write_all(b"{\"n\":1,\"kind\":\"assistant\"}\n")
                            .unwrap();
                    }),
                ));
            });
            let snapshot = Journal::open_existing(root.path(), "live-read").unwrap();
            let events = snapshot.read_all().unwrap();
            assert_eq!(events.len(), 2);
            assert_eq!(events[0].kind(), Some("user"));
            assert_eq!(events[1].kind(), Some("assistant"));
        }
    }

    #[test]
    fn durability_refresh_refuses_replacement_after_read_without_committing_stale_rows() {
        for stage in ["snapshot_read", "snapshot_verify"] {
            let root = tempdir().unwrap();
            let mut journal = Journal::new(root.path(), "read-race").unwrap();
            journal
                .emit("user", serde_json::json!({"text":"base"}))
                .unwrap();
            let before = journal.read_all().unwrap();
            OpenOptions::new()
                .append(true)
                .open(journal.events_path())
                .unwrap()
                .write_all(b"{\"n\":1,\"kind\":\"assistant\"}\n")
                .unwrap();
            RACE_HOOK.with(|slot| {
                *slot.borrow_mut() = Some((
                    stage,
                    Box::new(|path| {
                        fs::rename(path, path.with_file_name("events.1.jsonl")).unwrap();
                        fs::write(
                            path,
                            b"{\"n\":0,\"kind\":\"user\",\"text\":\"replacement\"}\n",
                        )
                        .unwrap();
                    }),
                ));
            });
            assert_eq!(journal.refresh().unwrap_err().kind(), ErrorKind::WouldBlock);
            assert_eq!(journal.read_all().unwrap(), before);
            journal.refresh().unwrap();
            let replay = journal.read_all().unwrap();
            assert_eq!(replay.len(), 1);
            assert_eq!(
                replay[0].get("text"),
                Some(&Value::String("replacement".into()))
            );
            journal.refresh().unwrap();
            assert_eq!(journal.read_all().unwrap(), replay);
        }
    }

    #[test]
    fn emit_redacts_secrets_at_the_journal_boundary() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "redact").unwrap();
        journal
            .emit(
                "assistant",
                serde_json::json!({"text": "leak sk-abcdefghijklmnop1234"}),
            )
            .unwrap();
        let events = journal.read_all().unwrap();
        let text = events[0].get("text").unwrap().as_str().unwrap();
        assert_eq!(text, "leak [redacted-by-kepik]");
    }

    #[test]
    fn writes_python_shaped_flat_events_and_preserves_unknown_fields() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "session-1").unwrap();
        let event = journal
            .emit(
                "tool_result",
                serde_json::json!({
                    "call_id": "c1",
                    "status": "succeeded",
                    "future_field": {"kept": true}
                }),
            )
            .unwrap();

        assert_eq!(event.kind(), Some("tool_result"));
        assert_eq!(event.n(), Some(0));
        assert_eq!(
            journal.read_all().unwrap()[0].get("future_field").unwrap()["kept"],
            true
        );
        let line = fs::read_to_string(journal.events_path()).unwrap();
        let value: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(value["kind"], "tool_result");
        assert!(value["ts"].is_number());
        assert!(value.get("event_type").is_none());
    }

    #[test]
    fn canonical_journal_rejects_native_envelope_as_a_runtime_event() {
        let root = tempdir().unwrap();
        let session = root.path().join("sessions/canonical");
        fs::create_dir_all(&session).unwrap();
        fs::write(
            session.join("events.jsonl"),
            br#"{"schema":"kepik.rust.session/1","seq":0,"event_id":"ev","payload":{}}
"#,
        )
        .unwrap();
        let error = Journal::open_existing(root.path(), "canonical").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
    }

    #[test]
    fn canonical_journal_preserves_unknown_top_level_fields_and_torn_tail_is_read_only() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "compat").unwrap();
        journal
            .emit(
                "user",
                serde_json::json!({"text":"hello","future":{"kept":true}}),
            )
            .unwrap();
        let path = journal.events_path().to_path_buf();
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(br#"{"kind":"assistant","n":1,"ts":1,"text":"torn"#)
            .unwrap();
        let bytes_before_read = fs::read(&path).unwrap();
        let reopened = Journal::open_existing(root.path(), "compat").unwrap();
        assert_eq!(reopened.read_all().unwrap().len(), 1);
        assert_eq!(
            reopened.read_all().unwrap()[0].get("future").unwrap()["kept"],
            true
        );
        assert_eq!(fs::read(&path).unwrap(), bytes_before_read);
        let mut refreshed = reopened;
        refreshed.refresh().unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes_before_read);
    }

    #[test]
    fn receipt_refresh_does_not_recreate_a_removed_session() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "session").unwrap();
        fs::rename(journal.session_dir(), root.path().join("moved")).unwrap();
        assert_eq!(
            journal.refresh_for_receipt().unwrap_err().kind(),
            ErrorKind::NotFound
        );
        assert!(!journal.session_dir().exists());
    }

    #[test]
    fn recover_call_excludes_writers_during_receipt_refresh() {
        use crate::tools::receipt::DurableCallState;
        use crate::tools::{ReceiptLedger, ToolCallEnvelope, ToolResult, ToolStatus};
        use std::sync::{Arc, Mutex};

        let root = tempdir().unwrap();
        let journal = Journal::new(root.path(), "session").unwrap();
        let lock_path = journal.lock_path.clone();
        let reader = ReceiptLedger::new(Arc::new(Mutex::new(journal)));
        let foreign = Journal::open_existing(root.path(), "session").unwrap();
        let writer = ReceiptLedger::new(Arc::new(Mutex::new(foreign)));
        let call = ToolCallEnvelope {
            protocol: "kepik.tool.v1".into(),
            call_id: "call-read".into(),
            session_id: "session".into(),
            tool: "read".into(),
            arguments: serde_json::json!({"path": "a.txt"}),
            turn_start_event: None,
            deadline_ms: None,
            parent_call_id: None,
            extra: Default::default(),
        };
        let result = ToolResult::new(&call, ToolStatus::Denied, false, "denied".into());
        writer.non_effect_receipt(&call, &result, "denied").unwrap();

        RACE_HOOK.with(|slot| {
            *slot.borrow_mut() = Some((
                "snapshot_verify",
                Box::new(|path| {
                    let contender = open_lock(&path.with_file_name(".journal.lock")).unwrap();
                    assert_eq!(
                        FileExt::try_lock_exclusive(&contender)
                            .unwrap_err()
                            .raw_os_error(),
                        fs2::lock_contended_error().raw_os_error()
                    );
                }),
            ));
        });
        assert!(matches!(
            reader.recover_call(&call).unwrap(),
            DurableCallState::Completed(result) if result.status == ToolStatus::Denied
        ));
        RACE_HOOK.with(|slot| assert!(slot.borrow().is_none()));
        FileExt::try_lock_exclusive(&open_lock(&lock_path).unwrap()).unwrap();
    }

    #[test]
    fn flat_refresh_detects_a_replacement_with_the_same_length_and_modification_time() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "replaced").unwrap();
        journal
            .emit("user", serde_json::json!({"text":"north"}))
            .unwrap();
        let path = journal.events_path().to_path_buf();
        let original = fs::metadata(&path).unwrap();
        let next = path.with_file_name("replacement");
        fs::write(
            &next,
            fs::read_to_string(&path).unwrap().replace("north", "south"),
        )
        .unwrap();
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
        assert_eq!(
            journal.events[0].get("text").and_then(Value::as_str),
            Some("south")
        );
    }

    #[test]
    fn refresh_absorbs_complete_foreign_flat_append_without_rewriting_it() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "foreign").unwrap();
        journal
            .emit("user", serde_json::json!({"text":"first"}))
            .unwrap();
        let path = journal.events_path().to_path_buf();
        let foreign =
            b"{\"n\":1,\"ts\":2,\"kind\":\"assistant\",\"text\":\"second\",\"future\":\"kept\"}\n";
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(foreign)
            .unwrap();
        let expected = fs::read(&path).unwrap();
        journal.refresh().unwrap();
        let events = journal.read_all().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].n(), Some(1));
        assert_eq!(events[1].get("future"), Some(&Value::String("kept".into())));
        assert_eq!(fs::read(&path).unwrap(), expected);
    }

    #[test]
    fn refresh_retries_unconsumed_torn_suffix_when_foreign_writer_completes_it() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "torn-refresh").unwrap();
        journal
            .emit("user", serde_json::json!({"text":"first"}))
            .unwrap();
        let path = journal.events_path().to_path_buf();
        let partial = br#"{"n":1,"ts":2,"kind":"assistant","text":"second""#;
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(partial)
            .unwrap();

        journal.refresh().unwrap();
        assert_eq!(journal.read_all().unwrap().len(), 1);
        assert_eq!(journal.warnings().len(), 1);

        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"}\n")
            .unwrap();
        journal.refresh().unwrap();
        let events = journal.read_all().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].get("text"), Some(&Value::String("second".into())));
        assert!(journal.warnings().is_empty());
    }

    #[test]
    fn flat_reload_tracks_exact_prefix_through_unterminated_and_invalid_rows() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "endings").unwrap();
        let path = journal.events_path().to_owned();
        let first = "{\"n\":0,\"kind\":\"user\",\"text\":\"é\"}\r\n";
        let last = r#"{"n":1,"kind":"assistant","text":"done"}"#;
        let complete = format!("{first}{last}");
        for (raw, prefix, count) in [
            ("", "", 0),
            (first, first, 1),
            (&complete[..complete.len() - 1], first, 1),
            (complete.as_str(), complete.as_str(), 2),
        ] {
            fs::write(&path, raw).unwrap();
            journal.reload_full().unwrap();
            assert_eq!(journal.events().len(), count);
            assert_eq!(journal.valid_bytes, prefix.len() as u64);
            assert_eq!(journal.read_offset, journal.valid_bytes);
            assert_eq!(journal.disk_bytes, raw.len() as u64);
            assert_eq!(journal.warnings().is_empty(), raw == prefix);
            assert_eq!(
                journal.prefix_hash.clone().finalize(),
                Sha256::digest(prefix.as_bytes())
            );
        }
        journal
            .emit("turn_end", serde_json::json!({"reason":"done"}))
            .unwrap();
        let appended = fs::read_to_string(&path).unwrap();
        assert!(appended.starts_with(&format!("{complete}\n{{")));
        let saved = journal.events().to_vec();
        assert_eq!(saved.len(), 3);
        let reopened = Journal::open_existing(root.path(), "endings").unwrap();
        assert_eq!(&reopened.events()[..2], &saved[..2]);
        assert_eq!(reopened.events()[2].kind(), Some("turn_end"));
        assert_eq!(reopened.events()[2].n(), Some(2));
        // A terminated corrupt row cannot be treated as a torn tail or
        // replace the last good in-memory view with partial state.
        for invalid in [format!("{first}{{\n"), format!("{first}\n{last}")] {
            fs::write(&path, invalid).unwrap();
            assert_eq!(
                journal.reload_full().unwrap_err().kind(),
                ErrorKind::InvalidData
            );
            assert_eq!(journal.events(), saved);
            assert_eq!(journal.valid_bytes, appended.len() as u64);
            assert_eq!(
                journal.prefix_hash.clone().finalize(),
                Sha256::digest(appended.as_bytes())
            );
        }
    }

    #[test]
    fn only_torn_final_line_is_tolerated_and_repaired_on_append() {
        let root = tempdir().unwrap();
        let dir = root.path().join("sessions").join("session-1");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("events.jsonl"),
            b"{\"n\":0,\"ts\":1,\"kind\":\"user\",\"text\":\"hi\"}\n{\"n\":1,\"ts\":2,\"kind\":",
        )
        .unwrap();
        let mut journal = Journal::new(root.path(), "session-1").unwrap();
        assert_eq!(journal.read_all().unwrap().len(), 1);
        assert_eq!(journal.warnings().len(), 1);
        journal
            .emit("turn_end", serde_json::json!({"reason": "done"}))
            .unwrap();
        assert!(dir.join("torn-").parent().is_some());
        let events = journal.read_all();
        assert_eq!(events.as_ref().unwrap().len(), 2);
        assert_eq!(events.as_ref().unwrap()[1].n(), Some(1));
        assert!(fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().starts_with("torn-")));
    }

    #[test]
    fn terminated_corrupt_line_is_an_error() {
        let root = tempdir().unwrap();
        let dir = root.path().join("sessions").join("session-1");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("events.jsonl"), b"not-json\n").unwrap();
        let error = Journal::new(root.path(), "session-1").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
    }

    #[test]
    fn history_cut_refuses_a_foreign_append() {
        let root = tempdir().unwrap();
        let mut original = Journal::new(root.path(), "session-1").unwrap();
        original
            .emit("user", serde_json::json!({"text":"first"}))
            .unwrap();
        let mut second = Journal::open_existing(root.path(), "session-1").unwrap();
        second
            .emit("user", serde_json::json!({"text":"new"}))
            .unwrap();
        assert!(original.cut_and_archive(0, "edit", None).is_err());
        assert_eq!(
            Journal::open_existing(root.path(), "session-1")
                .unwrap()
                .read_all()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn turn_lease_is_exclusive_across_journal_instances() {
        let root = tempdir().unwrap();
        let first = Journal::new(root.path(), "session-1").unwrap();
        let second = Journal::open_existing(root.path(), "session-1").unwrap();
        let lease = first.try_acquire_turn_lease().unwrap();
        let error = second.try_acquire_turn_lease().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::WouldBlock);
        assert!(lease.path().ends_with(".turn.lock"));
        drop(lease);
        let _reacquired = second.try_acquire_turn_lease().unwrap();
    }

    #[test]
    fn checkpoint_allocates_monotone_ids_and_records_deduplicated_files_and_missing_paths() {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let tracked = workspace.path().join("tracked.txt");
        fs::write(&tracked, b"snapshot bytes").unwrap();
        let absent = workspace.path().join("created-later.txt");
        let mut journal = Journal::new(root.path(), "checkpoint").unwrap();
        journal
            .emit("user", serde_json::json!({"text":"before"}))
            .unwrap();

        let first = journal
            .checkpoint(
                &[
                    PathBuf::from("tracked.txt"),
                    tracked.clone(),
                    absent.clone(),
                ],
                Some(workspace.path()),
            )
            .unwrap();
        let second = journal
            .checkpoint(std::slice::from_ref(&tracked), Some(workspace.path()))
            .unwrap();
        assert_eq!((first, second), (0, 1));
        assert_eq!(journal.last_checkpoint().unwrap(), Some(1));

        let inspected = journal.inspect_checkpoint(first).unwrap();
        assert!(inspected.restorable);
        assert_eq!(
            inspected.manifest.files,
            vec![tracked.to_string_lossy().into_owned()]
        );
        assert_eq!(
            inspected.manifest.missing,
            vec![absent.to_string_lossy().into_owned()]
        );
        assert_eq!(inspected.manifest.event_n, 1);
        assert_eq!(
            inspected.manifest.cwd.as_deref(),
            Some(workspace.path().to_str().unwrap())
        );
        let blob = &inspected.manifest.blobs[tracked.to_str().unwrap()];
        assert_eq!(
            fs::read(journal.session_dir().join("ckpt/c0").join(blob)).unwrap(),
            b"snapshot bytes"
        );
    }

    #[test]
    fn checkpoint_inspection_fails_closed_when_blob_is_missing_or_manifest_is_inactive() {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let tracked = workspace.path().join("tracked.txt");
        fs::write(&tracked, b"snapshot bytes").unwrap();
        let mut journal = Journal::new(root.path(), "checkpoint-invalid").unwrap();
        let id = journal
            .checkpoint(std::slice::from_ref(&tracked), Some(workspace.path()))
            .unwrap();
        let inspection = journal.inspect_checkpoint(id).unwrap();
        fs::remove_file(
            journal
                .session_dir()
                .join("ckpt")
                .join(format!("c{id}"))
                .join(&inspection.manifest.blobs[tracked.to_str().unwrap()]),
        )
        .unwrap();
        let missing = journal.inspect_checkpoint(id).unwrap();
        assert!(!missing.restorable);
        assert_eq!(
            missing.missing_blobs,
            vec![tracked.to_string_lossy().into_owned()]
        );

        let manifest_path = journal
            .session_dir()
            .join("ckpt")
            .join(format!("c{id}"))
            .join("manifest.json");
        let mut manifest: CheckpointManifest =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        manifest.inactive = true;
        atomic_write(&manifest_path, &serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert!(!journal.inspect_checkpoint(id).unwrap().restorable);
        assert_eq!(journal.last_checkpoint().unwrap(), None);
    }

    #[test]
    fn restore_checkpoint_writes_backup_intent_archives_tail_and_closes_with_rewind() {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let tracked = workspace.path().join("tracked.txt");
        let created = workspace.path().join("created.txt");
        fs::write(&tracked, b"before\n").unwrap();
        let mut journal = Journal::new(root.path(), "restore").unwrap();
        journal
            .emit("user", serde_json::json!({"text":"before edit"}))
            .unwrap();
        let checkpoint = journal
            .checkpoint(&[tracked.clone(), created.clone()], Some(workspace.path()))
            .unwrap();
        fs::write(&tracked, b"after\n").unwrap();
        fs::write(&created, b"created\n").unwrap();
        journal
            .emit(
                "action",
                serde_json::json!({"tool":"write","path":created,"call_id":"c"}),
            )
            .unwrap();
        journal
            .emit(
                "tool_result",
                serde_json::json!({"call_id":"c","status":"succeeded"}),
            )
            .unwrap();

        let report = journal
            .restore_checkpoint(checkpoint, workspace.path())
            .unwrap();
        assert_eq!(report.checkpoint_id, checkpoint);
        assert_eq!(fs::read(&tracked).unwrap(), b"before\n");
        assert!(
            !created.exists(),
            "only checkpointed missing targets may be deleted"
        );
        assert!(report
            .restored
            .contains(&tracked.to_string_lossy().into_owned()));
        assert!(report
            .deleted
            .contains(&created.to_string_lossy().into_owned()));
        assert!(journal.pending_restore_intent().unwrap().is_none());
        assert_eq!(
            journal.read_all().unwrap().last().unwrap().kind(),
            Some("turn_end")
        );
        assert_eq!(
            journal.read_all().unwrap().last().unwrap().get("reason"),
            Some(&Value::String("rewind".into()))
        );
        assert!(fs::read_dir(journal.session_dir().join("restore-backups"))
            .unwrap()
            .flatten()
            .any(|entry| entry.path().join("manifest.json").is_file()));
        assert!(fs::read_dir(journal.session_dir())
            .unwrap()
            .flatten()
            .any(|entry| entry
                .file_name()
                .to_string_lossy()
                .starts_with("rewind-restore-")));
    }

    #[test]
    fn restore_refuses_outside_root_and_rejects_missing_snapshot_before_mutation() {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let tracked = workspace.path().join("tracked.txt");
        fs::write(&tracked, b"before").unwrap();
        let mut journal = Journal::new(root.path(), "restore-safety").unwrap();
        let checkpoint = journal
            .checkpoint(std::slice::from_ref(&tracked), Some(workspace.path()))
            .unwrap();
        fs::write(&tracked, b"after").unwrap();
        assert_eq!(
            journal
                .restore_checkpoint(checkpoint, outside.path())
                .unwrap_err()
                .kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(fs::read(&tracked).unwrap(), b"after");

        let checkpoint = journal
            .checkpoint(std::slice::from_ref(&tracked), Some(workspace.path()))
            .unwrap();
        let inspection = journal.inspect_checkpoint(checkpoint).unwrap();
        fs::remove_file(
            journal
                .session_dir()
                .join("ckpt")
                .join(format!("c{checkpoint}"))
                .join(&inspection.manifest.blobs[tracked.to_str().unwrap()]),
        )
        .unwrap();
        fs::write(&tracked, b"after-again").unwrap();
        let error = journal
            .restore_checkpoint(checkpoint, workspace.path())
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert!(journal.pending_restore_intent().unwrap().is_none());
        assert_eq!(fs::read(&tracked).unwrap(), b"after-again");
    }

    #[test]
    fn recover_restore_intent_finalizes_only_when_all_targets_match_desired_state() {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let tracked = workspace.path().join("tracked.txt");
        fs::write(&tracked, b"desired\n").unwrap();
        let mut journal = Journal::new(root.path(), "restore-recovery").unwrap();
        journal
            .emit("user", serde_json::json!({"text":"old"}))
            .unwrap();
        let intent = RestoreIntent {
            schema: "kepik.restore-intent/1".into(),
            operation_id: "restore-recovery-op".into(),
            workspace_root: workspace.path().to_string_lossy().into_owned(),
            checkpoint_id: 0,
            cut_event_n: 1,
            entries: vec![RestoreEntry {
                target: tracked.to_string_lossy().into_owned(),
                before_missing: false,
                before_blob: Some(checkpoint_path_key(
                    &normalize_absolute_path(&tracked).unwrap(),
                )),
                before_mode: Some(file_mode(&fs::metadata(&tracked).unwrap())),
                before_sha256: Some(sha256_hex(b"old\n")),
                steps: vec![RestoreStep {
                    missing: false,
                    blob: Some("desired-blob".into()),
                    mode: None,
                    sha256: Some(sha256_hex(b"desired\n")),
                }],
                completed_steps: 1,
            }],
            journal_committed: false,
            source_sha256: None,
            reason: "rewind".into(),
        };
        let checkpoint_dir = journal.session_dir().join("ckpt/c0");
        fs::create_dir_all(&checkpoint_dir).unwrap();
        fs::write(checkpoint_dir.join("desired-blob"), b"desired\n").unwrap();
        journal
            .emit("assistant", serde_json::json!({"text":"tail"}))
            .unwrap();
        let intent = RestoreIntent {
            source_sha256: Some(sha256_hex(&fs::read(journal.events_path()).unwrap())),
            ..intent
        };
        atomic_write(
            &journal.session_dir().join(".restore-intent.json"),
            &serde_json::to_vec(&intent).unwrap(),
        )
        .unwrap();

        assert_eq!(
            journal.recover_restore_intent().unwrap(),
            RestoreRecovery::Finalized {
                operation_id: "restore-recovery-op".into()
            }
        );
        assert!(journal.pending_restore_intent().unwrap().is_none());
        assert_eq!(
            journal.read_all().unwrap().last().unwrap().get("reason"),
            Some(&Value::String("rewind".into()))
        );
    }

    #[test]
    fn recover_restore_intent_stays_pending_when_completed_target_is_ambiguous() {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let tracked = workspace.path().join("tracked.txt");
        fs::write(&tracked, b"unexpected\n").unwrap();
        let mut journal = Journal::new(root.path(), "restore-recovery-pending").unwrap();
        let intent = RestoreIntent {
            schema: "kepik.restore-intent/1".into(),
            operation_id: "pending-op".into(),
            workspace_root: workspace.path().to_string_lossy().into_owned(),
            checkpoint_id: 0,
            cut_event_n: 0,
            entries: vec![RestoreEntry {
                target: tracked.to_string_lossy().into_owned(),
                before_missing: false,
                before_blob: None,
                before_mode: None,
                before_sha256: None,
                steps: vec![RestoreStep {
                    missing: false,
                    blob: Some("desired-blob".into()),
                    mode: None,
                    sha256: Some(sha256_hex(b"desired\n")),
                }],
                completed_steps: 1,
            }],
            journal_committed: false,
            source_sha256: None,
            reason: "rewind".into(),
        };
        let checkpoint_dir = journal.session_dir().join("ckpt/c0");
        fs::create_dir_all(&checkpoint_dir).unwrap();
        fs::write(checkpoint_dir.join("desired-blob"), b"desired\n").unwrap();
        atomic_write(
            &journal.session_dir().join(".restore-intent.json"),
            &serde_json::to_vec(&intent).unwrap(),
        )
        .unwrap();
        assert_eq!(
            journal.recover_restore_intent().unwrap(),
            RestoreRecovery::Pending {
                operation_id: "pending-op".into(),
                completed_steps: 1,
                total_steps: 1,
            }
        );
        assert!(journal.pending_restore_intent().unwrap().is_some());
    }

    #[test]
    fn recover_restore_intent_is_idempotent_after_rewind_marker_was_already_written() {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let file = workspace.path().join("file.txt");
        fs::write(&file, b"desired\n").unwrap();
        let mut journal = Journal::new(root.path(), "restore-idempotent").unwrap();
        journal
            .emit("user", serde_json::json!({"text":"old"}))
            .unwrap();
        let intent = RestoreIntent {
            schema: "kepik.restore-intent/1".into(),
            operation_id: "idempotent-op".into(),
            workspace_root: workspace.path().to_string_lossy().into_owned(),
            checkpoint_id: 0,
            cut_event_n: 1,
            entries: vec![RestoreEntry {
                target: file.to_string_lossy().into_owned(),
                before_missing: false,
                before_blob: None,
                before_mode: None,
                before_sha256: None,
                steps: vec![RestoreStep {
                    missing: false,
                    blob: Some("blob".into()),
                    mode: None,
                    sha256: Some(sha256_hex(b"desired\n")),
                }],
                completed_steps: 1,
            }],
            journal_committed: false,
            source_sha256: None,
            reason: "rewind".into(),
        };
        let checkpoint_dir = journal.session_dir().join("ckpt/c0");
        fs::create_dir_all(&checkpoint_dir).unwrap();
        fs::write(checkpoint_dir.join("blob"), b"desired\n").unwrap();
        journal
            .emit("assistant", serde_json::json!({"text":"tail"}))
            .unwrap();
        journal
            .cut_and_archive(1, "rewind", Some("idempotent-op"))
            .unwrap();
        journal
            .emit(
                "turn_end",
                serde_json::json!({"reason":"rewind","operation_id":"idempotent-op"}),
            )
            .unwrap();
        atomic_write(
            &journal.session_dir().join(".restore-intent.json"),
            &serde_json::to_vec(&intent).unwrap(),
        )
        .unwrap();
        let before = journal.read_all().unwrap().len();
        let archive = journal.session_dir().join("rewind-idempotent-op.jsonl");
        let archive_before = fs::read(&archive).unwrap();
        let journal_before = fs::read(journal.events_path()).unwrap();
        assert_eq!(
            journal.recover_restore_intent().unwrap(),
            RestoreRecovery::Finalized {
                operation_id: "idempotent-op".into()
            }
        );
        assert_eq!(journal.read_all().unwrap().len(), before);
        assert_eq!(fs::read(&archive).unwrap(), archive_before);
        assert_eq!(fs::read(journal.events_path()).unwrap(), journal_before);
        assert_eq!(
            journal
                .read_all()
                .unwrap()
                .iter()
                .filter(|event| event.get("operation_id")
                    == Some(&Value::String("idempotent-op".into())))
                .count(),
            1
        );
    }

    #[test]
    fn checkpointed_undo_refuses_uncovered_effects_and_preserves_report_contract() {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let file = workspace.path().join("file.txt");
        fs::write(&file, b"before\n").unwrap();
        let mut journal = Journal::new(root.path(), "undo-report").unwrap();
        journal
            .emit(
                "user",
                serde_json::json!({"text":"undo this", "steer":true, "media":["opaque"]}),
            )
            .unwrap();
        journal
            .emit("checkpoint", serde_json::json!({"id":0}))
            .unwrap();
        journal
            .emit(
                "action",
                serde_json::json!({"tool":"exec","call_id":"opaque"}),
            )
            .unwrap();
        let before = fs::read(journal.events_path()).unwrap();
        let report = journal.undo_checkpointed_turn(workspace.path()).unwrap();
        assert_eq!(report.dropped, 0);
        assert_eq!(report.removed_text, "");
        assert_eq!(report.removed_media, None);
        assert!(!report.removed_was_steered);
        assert_eq!(report.commands, vec!["exec"]);
        assert_eq!(report.notes.len(), 1);
        assert_eq!(fs::read(journal.events_path()).unwrap(), before);
    }

    #[test]
    fn checkpointed_undo_restores_and_reports_only_checkpoint_covered_turn() {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let file = workspace.path().join("file.txt");
        let created = workspace.path().join("created.txt");
        fs::write(&file, b"before\n").unwrap();
        let mut journal = Journal::new(root.path(), "undo-covered").unwrap();
        journal
            .emit(
                "user",
                serde_json::json!({"text":"undo me","media":["image"]}),
            )
            .unwrap();
        let checkpoint = journal
            .checkpoint(&[file.clone(), created.clone()], Some(workspace.path()))
            .unwrap();
        journal
            .emit("checkpoint", serde_json::json!({"id":checkpoint}))
            .unwrap();
        for name in ["load_skill", "update_plan"] {
            journal
                .emit("action", serde_json::json!({"name":name,"call_id":name}))
                .unwrap();
        }
        fs::write(&file, b"after\n").unwrap();
        fs::write(&created, b"new\n").unwrap();
        journal
            .emit(
                "tool_result",
                serde_json::json!({"status":"succeeded","call_id":"write"}),
            )
            .unwrap();
        let report = journal.undo_checkpointed_turn(workspace.path()).unwrap();
        assert_eq!(report.removed_text, "undo me");
        assert_eq!(report.removed_media, Some(serde_json::json!(["image"])));
        assert_eq!(report.dropped, 5);
        assert!(report
            .restored
            .contains(&file.to_string_lossy().into_owned()));
        assert!(report
            .deleted_created
            .contains(&created.to_string_lossy().into_owned()));
        assert_eq!(fs::read(&file).unwrap(), b"before\n");
        assert!(!created.exists());
        assert_eq!(
            journal.read_all().unwrap().last().unwrap().get("reason"),
            Some(&Value::String("undo".into()))
        );
        assert!(journal
            .read_all()
            .unwrap()
            .iter()
            .all(|event| event.kind() != Some("user")));
        assert!(
            journal
                .inspect_checkpoint(checkpoint)
                .unwrap()
                .manifest
                .inactive
        );
    }

    #[test]
    fn checkpointed_undo_rejects_write_to_an_uncovered_path_without_mutation() {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let covered = workspace.path().join("covered");
        let uncovered = workspace.path().join("uncovered");
        fs::write(&covered, b"old").unwrap();
        let mut journal = Journal::new(root.path(), "undo-uncovered").unwrap();
        journal
            .emit("user", serde_json::json!({"text":"change"}))
            .unwrap();
        journal
            .checkpoint(std::slice::from_ref(&covered), Some(workspace.path()))
            .unwrap();
        fs::write(&covered, b"changed").unwrap();
        fs::write(&uncovered, b"user work").unwrap();
        journal
            .emit(
                "action",
                serde_json::json!({"tool":"write","arguments":{"path":"uncovered"}}),
            )
            .unwrap();
        let before = fs::read(journal.events_path()).unwrap();
        let report = journal.undo_checkpointed_turn(workspace.path()).unwrap();
        assert_eq!(report.dropped, 0);
        assert!(!report.unrestorable.is_empty());
        assert_eq!(fs::read(&covered).unwrap(), b"changed");
        assert_eq!(fs::read(&uncovered).unwrap(), b"user work");
        assert_eq!(fs::read(journal.events_path()).unwrap(), before);
    }

    #[test]
    fn pending_restore_blocks_append_and_new_undo_without_overwriting_intent() {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "pending").unwrap();
        journal
            .emit("user", serde_json::json!({"text":"stay"}))
            .unwrap();
        let path = journal.session_dir().join(".restore-intent.json");
        fs::write(&path, b"{\"operation_id\":\"pending-op\"}").unwrap();
        let before = fs::read(journal.events_path()).unwrap();
        assert_eq!(
            journal
                .emit("user", serde_json::json!({"text":"new"}))
                .unwrap_err()
                .kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(
            journal
                .undo_checkpointed_turn(workspace.path())
                .unwrap_err()
                .kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(fs::read(journal.events_path()).unwrap(), before);
        assert_eq!(
            fs::read(path).unwrap(),
            b"{\"operation_id\":\"pending-op\"}"
        );
    }

    #[test]
    fn restore_refuses_later_active_snapshots_instead_of_ignoring_their_files() {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let a = workspace.path().join("a");
        let b = workspace.path().join("b");
        fs::write(&a, b"old-a").unwrap();
        fs::write(&b, b"old-b").unwrap();
        let mut journal = Journal::new(root.path(), "restore-later").unwrap();
        journal
            .emit("user", serde_json::json!({"text":"edit"}))
            .unwrap();
        let first = journal
            .checkpoint(std::slice::from_ref(&a), Some(workspace.path()))
            .unwrap();
        fs::write(&a, b"new-a").unwrap();
        journal
            .checkpoint(std::slice::from_ref(&b), Some(workspace.path()))
            .unwrap();
        fs::write(&b, b"new-b").unwrap();
        let before = fs::read(journal.events_path()).unwrap();
        assert_eq!(
            journal
                .restore_checkpoint(first, workspace.path())
                .unwrap_err()
                .kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(fs::read(&a).unwrap(), b"new-a");
        assert_eq!(fs::read(&b).unwrap(), b"new-b");
        assert_eq!(fs::read(journal.events_path()).unwrap(), before);
        assert!(journal.pending_restore_intent().unwrap().is_none());
    }

    #[test]
    fn restore_commit_refuses_journal_drift_before_archiving_or_cutting() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "restore-journal-drift").unwrap();
        journal
            .emit("user", serde_json::json!({"text":"old"}))
            .unwrap();
        let source = sha256_hex(&fs::read(journal.events_path()).unwrap());
        journal
            .emit("assistant", serde_json::json!({"text":"foreign work"}))
            .unwrap();
        let before = fs::read(journal.events_path()).unwrap();
        let intent = RestoreIntent {
            schema: "kepik.restore-intent/1".into(),
            operation_id: "journal-drift".into(),
            workspace_root: root.path().to_string_lossy().into_owned(),
            checkpoint_id: 0,
            cut_event_n: 1,
            entries: vec![],
            journal_committed: false,
            source_sha256: Some(source),
            reason: "rewind".into(),
        };
        assert_eq!(
            journal.finish_restore_journal(&intent).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(fs::read(journal.events_path()).unwrap(), before);
        assert!(!journal
            .session_dir()
            .join("rewind-journal-drift.jsonl")
            .exists());
    }

    #[cfg(unix)]
    #[test]
    fn checkpoint_refuses_symlink_targets() {
        use std::os::unix::fs::symlink;
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let target = workspace.path().join("link.txt");
        let real = workspace.path().join("real.txt");
        fs::write(&real, b"real").unwrap();
        symlink(&real, &target).unwrap();
        let mut journal = Journal::new(root.path(), "checkpoint-symlink").unwrap();
        assert_eq!(
            journal
                .checkpoint(std::slice::from_ref(&target), Some(workspace.path()))
                .unwrap_err()
                .kind(),
            ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn checkpoint_allocator_is_serialized_across_independent_journal_instances() {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let file = workspace.path().join("snapshot.txt");
        fs::write(&file, b"stable").unwrap();
        let journal = Journal::new(root.path(), "checkpoint-race").unwrap();
        drop(journal);
        let journal_b = Journal::open_existing(root.path(), "checkpoint-race").unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(3));
        let root_a = root.path().to_path_buf();
        let workspace_a = workspace.path().to_path_buf();
        let workspace_b = workspace.path().to_path_buf();
        let barrier_a = barrier.clone();
        let barrier_b = barrier.clone();
        let first = std::thread::spawn(move || {
            let mut journal = Journal::open_existing(&root_a, "checkpoint-race").unwrap();
            barrier_a.wait();
            journal
                .checkpoint(std::slice::from_ref(&file), Some(&workspace_a))
                .unwrap()
        });
        let second = std::thread::spawn(move || {
            let mut journal = journal_b;
            barrier_b.wait();
            journal
                .checkpoint(&[workspace_b.join("snapshot.txt")], Some(&workspace_b))
                .unwrap()
        });
        barrier.wait();
        let mut ids = [first.join().unwrap(), second.join().unwrap()];
        ids.sort_unstable();
        assert_eq!(ids, [0, 1]);
    }

    #[test]
    fn fork_resequences_conversation_and_drops_meta_live_queue_and_child_registry() {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let mut parent = Journal::create_session(
            root.path(),
            "parent",
            workspace.path(),
            None,
            "fixture-model",
        )
        .unwrap();
        parent
            .emit("user", serde_json::json!({"text":"first"}))
            .unwrap();
        parent
            .emit("steer", serde_json::json!({"op":"queue","qid":"live-q"}))
            .unwrap();
        parent
            .emit(
                "user",
                serde_json::json!({"text":"injected","steer":true,"steer_qid":"live-q"}),
            )
            .unwrap();
        parent
            .emit("subagent_spawn", serde_json::json!({"handle":"sub_1"}))
            .unwrap();

        let child = parent.fork("child", None).unwrap();
        let events = child.read_all().unwrap();
        assert_eq!(events[0].kind(), Some("meta"));
        assert_eq!(events[0].get("parent").unwrap(), "parent");
        assert_eq!(events[0].get("forked_event_count").unwrap(), 2);
        // CAP-03 intentional difference: the buggy Python oracle emits
        // model=null here (kern/journal.py:857); the flat fork now carries
        // the parent's model (see fork_carries_parent_model_and_prefix_meta).
        assert_eq!(
            events[0].get("model"),
            Some(&Value::String("fixture-model".into()))
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind() == Some("steer"))
                .count(),
            0
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind() == Some("subagent_spawn"))
                .count(),
            0
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind() == Some("user"))
                .count(),
            2
        );
        assert_eq!(events.last().unwrap().kind(), Some("turn_end"));
        assert_eq!(events.last().unwrap().get("reason").unwrap(), "fork");
        assert!(!child.turn_is_open());
        assert_eq!(
            events
                .iter()
                .map(|event| event.n().unwrap())
                .collect::<Vec<_>>(),
            (0..events.len() as u64).collect::<Vec<_>>()
        );
        assert!(parent.turn_is_open(), "fork must not change the parent");
    }

    fn continuation_source(home: &Path) -> Journal {
        use serde_json::json;

        // A legacy row still needs boundary redaction. Include a message larger
        // than the write buffer and a queued draft that must never transfer.
        let source = Journal::new(home, "chat").unwrap();
        let rows = [
            json!({"kind":"meta","cwd":null,"folderless":true,"model":"fixture","connection":"go"}),
            json!({"kind":"turn_start","turn_id":"t1"}),
            json!({"kind":"queue_add","text":"unsent"}),
            json!({"kind":"user","turn_id":"t1","text":"hello","cqid":"private-claim"}),
            json!({"kind":"assistant","turn_id":"t1",
                "text":format!("{} [SECRET]legacy-hidden[/SECRET]", "answer ".repeat(2048))}),
            json!({"kind":"turn_end","turn_id":"t1","reason":"done"}),
        ];
        let mut bytes = Vec::new();
        for (n, mut row) in rows.into_iter().enumerate() {
            row["n"] = Value::from(n);
            serde_json::to_writer(&mut bytes, &row).unwrap();
            bytes.push(b'\n');
        }
        fs::write(source.events_path(), bytes).unwrap();
        Journal::open_existing(home, "chat").unwrap()
    }

    #[test]
    fn continuation_publishes_a_complete_sanitized_appendable_journal() {
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let files = crate::tools::FsTool::new(workspace.path()).unwrap();
        let source = continuation_source(home.path());
        let original = fs::read(source.events_path()).unwrap();
        let child = source.continue_in_project("child", &files).unwrap();
        assert!(!home.path().join("sessions/.continue-child").exists());
        assert_eq!(fs::read(source.events_path()).unwrap(), original);
        let mut reopened = Journal::open_existing(home.path(), "child").unwrap();
        assert!(reopened.warnings().is_empty());
        assert!(!reopened.is_folderless().unwrap());
        assert!(!reopened.turn_is_open());
        let rows = reopened.read_all().unwrap();
        assert_eq!(rows, child.read_all().unwrap());
        assert_eq!(
            rows.iter()
                .filter_map(JournalEvent::kind)
                .collect::<Vec<_>>(),
            ["meta", "turn_start", "user", "assistant", "turn_end"]
        );
        for (n, row) in rows.iter().enumerate() {
            assert_eq!(row.n(), Some(n as u64));
            assert!(row.get("ts").is_some_and(Value::is_number));
        }
        assert_eq!(rows[0].get("continued_from").unwrap(), "chat");
        assert_eq!(rows[0].get("continued_event_count").unwrap(), 6);
        assert_eq!(rows[0].get("model").unwrap(), "fixture");
        assert_eq!(rows[0].get("connection").unwrap(), "go");
        assert_eq!(
            rows[0].get("cwd").unwrap(),
            files.workspace_root().to_str().unwrap()
        );
        assert_eq!(rows[2].get("text").unwrap(), "hello");
        assert_eq!(rows[2].get("turn_id").unwrap(), "t1");
        assert!(rows[2].get("cqid").is_none());
        let answer = rows[3].get("text").unwrap().as_str().unwrap();
        assert!(answer.starts_with(&"answer ".repeat(2048)));
        assert!(!answer.contains("legacy-hidden"));
        let next = reopened.emit("note", serde_json::json!({})).unwrap();
        assert_eq!(next.n(), Some(5));
    }

    #[test]
    fn a_new_event_never_sorts_before_the_rows_of_a_sparse_journal() {
        for (numbers, next) in [(&[0, 1, 2][..], 3), (&[0, 40, 90], 91), (&[0, 1, 1], 3)] {
            let home = tempdir().unwrap();
            let mut journal = Journal::new(home.path(), "chat").unwrap();
            for _ in numbers {
                journal.emit("note", serde_json::json!({})).unwrap();
            }
            let path = journal.events_path().to_owned();
            drop(journal);
            let text = fs::read_to_string(&path).unwrap();
            let rows = text.lines().zip(numbers).map(|(line, n)| {
                let mut row: Value = serde_json::from_str(line).unwrap();
                row["n"] = Value::from(*n);
                format!("{row}\n")
            });
            fs::write(&path, rows.collect::<String>()).unwrap();
            let mut journal = Journal::open_existing(home.path(), "chat").unwrap();
            let event = journal.emit("note", serde_json::json!({})).unwrap();
            assert_eq!(event.n(), Some(next), "{numbers:?}");
        }
    }

    #[test]
    fn play_opens_a_turn_without_a_new_message() {
        use serde_json::json;
        let home = tempdir().unwrap();
        let mut journal = Journal::new(home.path(), "played").unwrap();
        for (kind, fields, open) in [
            ("turn_start", json!({"turn_id":"a"}), false),
            ("user", json!({"turn_id":"a","text":"Count"}), true),
            ("turn_end", json!({"turn_id":"a"}), false),
            (
                "turn_start",
                json!({"turn_id":"b","continued_from_turn":"a"}),
                true,
            ),
            ("assistant", json!({"turn_id":"b","text":"One"}), true),
            ("turn_end", json!({"turn_id":"b"}), false),
        ] {
            journal.emit(kind, fields).unwrap();
            assert_eq!(journal.turn_is_open(), open, "after {kind}");
        }
    }

    /// Play in the project continues the question, not just its last nuance.
    #[test]
    fn a_chat_continued_in_a_project_keeps_the_request_its_corrections_refine() {
        use serde_json::json;
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let mut chat = Journal::new(home.path(), "chat").unwrap();
        for (kind, fields) in [
            (
                "meta",
                json!({"cwd":null,"folderless":true,"model":"fixture"}),
            ),
            ("turn_start", json!({"turn_id":"t"})),
            ("user", json!({"turn_id":"t","text":"Which locker?"})),
            ("turn_end", json!({"turn_id":"t","reason":"cancelled"})),
            (
                "turn_start",
                json!({"turn_id":"u","continued_from_turn":"t"}),
            ),
            (
                "user",
                json!({"turn_id":"u","text":"Keep it brief.","steer":true,"steer_qid":"q"}),
            ),
            ("turn_end", json!({"turn_id":"u","reason":"cancelled"})),
        ] {
            chat.emit(kind, fields).unwrap();
        }
        let files = crate::tools::FsTool::new(workspace.path()).unwrap();
        let mut child = chat.continue_in_project("child", &files).unwrap();
        assert!(child.events().iter().all(|e| e.get("steer_qid").is_none()));
        child
            .emit(
                "turn_start",
                json!({"turn_id":"v","continued_from_turn":"u"}),
            )
            .unwrap();
        let rows: Vec<_> = child
            .events()
            .iter()
            .map(|e| Value::Object(e.fields.clone()))
            .collect();
        assert_eq!(
            crate::memory::context_assembly::resolved_active_user_texts(&rows, None),
            ["Which locker?", "Keep it brief."]
        );
    }

    #[test]
    fn continuation_cleans_its_stage_when_another_writer_reserves_the_destination() {
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let files = crate::tools::FsTool::new(workspace.path()).unwrap();
        let source = continuation_source(home.path());
        let original = fs::read(source.events_path()).unwrap();
        RACE_HOOK.with(|slot| {
            *slot.borrow_mut() = Some((
                "continue_publish",
                Box::new(|destination| {
                    let path = destination
                        .with_file_name(".continue-child")
                        .join("events.jsonl");
                    let text = fs::read_to_string(path).unwrap();
                    assert_eq!(text.lines().count(), 5);
                    assert!(text.ends_with('\n'));
                    assert!(!text.contains("legacy-hidden"));
                    fs::create_dir(destination).unwrap();
                }),
            ));
        });
        let error = source.continue_in_project("child", &files).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(fs::read(source.events_path()).unwrap(), original);
        let sessions = home.path().join("sessions");
        assert!(!sessions.join(".continue-child").exists());
        assert_eq!(sessions.join("child").read_dir().unwrap().count(), 0);
    }

    #[test]
    fn continuation_never_cleans_a_preexisting_stage() {
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let files = crate::tools::FsTool::new(workspace.path()).unwrap();
        let source = continuation_source(home.path());
        let sessions = home.path().join("sessions");
        let staging = sessions.join(".continue-child");
        fs::create_dir(&staging).unwrap();
        let previous = staging.join("events.jsonl");
        fs::write(&previous, b"prior attempt").unwrap();
        let error = source.continue_in_project("child", &files).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(fs::read(previous).unwrap(), b"prior attempt");
        assert!(!sessions.join("child").exists());
    }

    #[test]
    fn fork_carries_parent_model_and_prefix_meta() {
        // CAP-03 fork_loses_model: INTENTIONAL defect-fix divergence from the
        // Python oracle (kern/journal.py:758 create_session without model,
        // :769-772 skips meta in the fork copy, :857 emits model=None). The
        // flat fork must carry the parent's model fact into the child meta,
        // mirroring the native fork's prefix-meta merge, so a forked session
        // resumes on the parent's exact model instead of a silent downgrade.
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let mut parent = Journal::create_session(
            root.path(),
            "parent",
            workspace.path(),
            None,
            "fixture-model",
        )
        .unwrap();
        parent
            .emit(
                "meta",
                serde_json::json!({
                    "connection": "chatgpt", "connection_identity": "legacy"
                }),
            )
            .unwrap();
        assert!(!parent.meta().contains_key("connection_identity"));
        parent
            .emit("user", serde_json::json!({"text":"first"}))
            .unwrap();
        parent
            .emit("assistant", serde_json::json!({"text":"reply"}))
            .unwrap();
        parent
            .emit("turn_end", serde_json::json!({"reason":"done"}))
            .unwrap();
        let child = parent.fork("child", None).unwrap();
        assert_eq!(
            child.meta().get("model").and_then(Value::as_str),
            Some("fixture-model"),
            "forked child must resume on the parent's exact model"
        );
        let events = child.read_all().unwrap();
        assert_eq!(events[0].kind(), Some("meta"));
        assert_eq!(
            events[0].get("connection").and_then(Value::as_str),
            Some("chatgpt")
        );
        assert!(events[0].get("connection_identity").is_none());
        assert_eq!(
            events[0].get("model"),
            Some(&Value::String("fixture-model".into()))
        );
        assert_eq!(
            child.meta().get("parent").and_then(Value::as_str),
            Some("parent")
        );
        assert_eq!(
            child.meta().get("cwd").and_then(Value::as_str),
            Some(workspace.path().to_string_lossy().as_ref())
        );
    }

    #[test]
    fn fork_carries_only_prefix_meta_facts() {
        // A fork boundary inherits only the meta facts known at that prefix:
        // a later model switch must not leak into an earlier fork.
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let mut parent =
            Journal::create_session(root.path(), "parent", workspace.path(), None, "model-a")
                .unwrap();
        parent
            .emit("user", serde_json::json!({"text":"one"}))
            .unwrap();
        parent
            .emit("turn_end", serde_json::json!({"reason":"done"}))
            .unwrap();
        parent
            .emit("meta", serde_json::json!({"model":"model-b"}))
            .unwrap();
        parent
            .emit("user", serde_json::json!({"text":"two"}))
            .unwrap();
        let early = parent.fork("early", Some(3)).unwrap();
        assert_eq!(
            early.meta().get("model").and_then(Value::as_str),
            Some("model-a")
        );
        let late = parent.fork("late", None).unwrap();
        assert_eq!(
            late.meta().get("model").and_then(Value::as_str),
            Some("model-b")
        );
    }

    #[test]
    fn fork_rejects_out_of_range_boundary_without_creating_child() {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let parent =
            Journal::create_session(root.path(), "parent", workspace.path(), None, "m").unwrap();
        let error = parent.fork("invalid-child", Some(99)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
        assert!(!root.path().join("sessions/invalid-child").exists());
    }

    #[test]
    fn fork_preserves_session_uploads_and_skips_unsafe_entries() {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let mut parent =
            Journal::create_session(root.path(), "parent", workspace.path(), None, "m").unwrap();
        parent
            .emit("user", serde_json::json!({"text": "check attachment"}))
            .unwrap();

        let batch = "attachments-0123456789abcdef0123456789abcdef";
        let parent_batch = parent.session_dir().join("uploads").join(batch);
        fs::create_dir_all(&parent_batch).unwrap();
        fs::write(parent_batch.join("note.txt"), b"hello upload").unwrap();

        let slot_batch = "attachments-abcdef1234";
        let parent_slot = parent
            .session_dir()
            .join("uploads")
            .join(slot_batch)
            .join("1");
        fs::create_dir_all(&parent_slot).unwrap();
        fs::write(parent_slot.join("doc.md"), b"slot doc").unwrap();

        let ignored = parent.session_dir().join("uploads").join("unrelated");
        fs::create_dir_all(&ignored).unwrap();
        fs::write(ignored.join("secret.txt"), b"do not copy").unwrap();

        #[cfg(unix)]
        {
            let target = root.path().join("outside.txt");
            fs::write(&target, b"outside").unwrap();
            std::os::unix::fs::symlink(&target, parent_batch.join("link.txt")).unwrap();
        }

        let child = parent.fork("child", None).unwrap();
        let child_note = child
            .session_dir()
            .join("uploads")
            .join(batch)
            .join("note.txt");
        assert_eq!(fs::read(&child_note).unwrap(), b"hello upload");
        let child_slot = child
            .session_dir()
            .join("uploads")
            .join(slot_batch)
            .join("1")
            .join("doc.md");
        assert_eq!(fs::read(&child_slot).unwrap(), b"slot doc");
        assert!(!child
            .session_dir()
            .join("uploads")
            .join("unrelated")
            .exists());

        #[cfg(unix)]
        {
            assert!(!child
                .session_dir()
                .join("uploads")
                .join(batch)
                .join("link.txt")
                .exists());
            let uploads_mode = fs::metadata(child.session_dir().join("uploads"))
                .unwrap()
                .mode()
                & 0o777;
            assert_eq!(uploads_mode, 0o700);
        }

        // Sessions without uploads do not create an empty uploads directory on fork.
        let plain =
            Journal::create_session(root.path(), "plain", workspace.path(), None, "m").unwrap();
        let plain_child = plain.fork("plain-child", None).unwrap();
        assert!(!plain_child.session_dir().join("uploads").exists());
    }

    #[test]
    fn scratch_offload_reuses_content_address_across_tags_and_rejects_collision() {
        let root = tempdir().unwrap();
        let journal = Journal::new(root.path(), "scratch").unwrap();
        let first = journal.offload("turn-1", "large body").unwrap();
        let second = journal.offload("turn-2", "large body").unwrap();
        assert_eq!(first, second);
        assert_eq!(fs::read(&first).unwrap(), b"large body");

        let collision_journal = Journal::new(root.path(), "scratch-collision").unwrap();
        let digest = sha256_hex(b"large body");
        let colliding = collision_journal
            .session_dir()
            .join("scratch")
            .join(format!("turn-3-{}.txt", &digest[..24]));
        fs::create_dir_all(colliding.parent().unwrap()).unwrap();
        fs::write(&colliding, b"different content").unwrap();
        let error = collision_journal
            .offload("turn-3", "large body")
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    }

    #[test]
    fn emit_volatile_preserves_sequence_prefix_hash_and_interop_with_durable_emit() {
        let root = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let mut writer_a =
            Journal::create_session(root.path(), "volatile", workspace.path(), None, "m").unwrap();
        let mut writer_b = Journal::open_existing(root.path(), "volatile").unwrap();

        let v1 = writer_a
            .emit_volatile(
                "stream_text",
                serde_json::json!({"event":"text","event_n":1,"turn_id":"t1","payload":{"text":"hel"}}),
            )
            .unwrap();
        let v2 = writer_a
            .emit_volatile(
                "stream_text",
                serde_json::json!({"event":"text","event_n":2,"turn_id":"t1","payload":{"text":"lo"}}),
            )
            .unwrap();
        assert_eq!(v1.n(), Some(1));
        assert_eq!(v2.n(), Some(2));

        // Another handle incrementally absorbs volatile records and appends a durable row.
        let durable = writer_b
            .emit(
                "assistant",
                serde_json::json!({"text":"hello","turn_id":"t1"}),
            )
            .unwrap();
        assert_eq!(durable.n(), Some(3));

        writer_a.refresh().unwrap();
        assert_eq!(writer_a.events().len(), 4);
        assert!(writer_a.warnings().is_empty());

        let reopened = Journal::open_existing(root.path(), "volatile").unwrap();
        assert_eq!(reopened.events(), writer_a.events());
        assert!(reopened.warnings().is_empty());
    }
}

//! Experimental, staged-only project-memory writes. This module can mutate
//! only its own private database copy; the read-only project reader never grows
//! a writer and daemon/CLI effects never select this API.
//!
//! First qualified slice: existing canonical Python schema, ASCII plain text,
//! dedupe, provenance/kind policy, atomic keyed history and best-effort links.
//! Unicode casefold/redaction, schema upgrades, pattern-based pin, legacy
//! Markdown forget and live authority remain unqualified and are deliberately
//! not guessed here.
use super::{
    recall::{tokenize, Bm25Index, RecallDoc, RecallLimits, RecallOptions, RecallResult},
    ProjectMemoryReader,
};
use fs2::FileExt;
use regex::Regex;
use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Write},
    path::{Component, Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};

const SCHEMA: &str = "kepik.staged.project-memory/1";
/// Python's original base notes table (memory.py CREATE TABLE). A source with
/// these columns can be staged and additively upgraded on the WORKING copy only.
const BASE_REQUIRED: &[&str] = &[
    "id",
    "topic",
    "key",
    "text",
    "source",
    "created",
    "status",
    "supersedes",
];
/// Additive salience/bitemporal columns (exact Python ALTER declarations).
const SCHEMA_UPGRADES: &[(&str, &str)] = &[
    ("pinned", "INTEGER NOT NULL DEFAULT 0"),
    ("importance", "INTEGER NOT NULL DEFAULT 1"),
    ("access_count", "INTEGER NOT NULL DEFAULT 0"),
    ("last_access", "REAL"),
    ("kind", "TEXT NOT NULL DEFAULT 'semantic'"),
    ("valid_from", "REAL"),
    ("superseded_at", "REAL"),
];
const REQUIRED: &[&str] = &[
    "id",
    "topic",
    "key",
    "text",
    "source",
    "created",
    "status",
    "supersedes",
    "pinned",
    "importance",
    "access_count",
    "last_access",
    "kind",
    "valid_from",
    "superseded_at",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StagingManifest {
    schema: String,
    source_sha256: String,
    working_database: String,
    source_backup: String,
    activation_performed: bool,
    /// Additive columns ALTERed onto the working copy at staging time (empty
    /// when the source already carried the canonical schema). Default keeps
    /// manifests written before this field readable.
    #[serde(default)]
    schema_upgrades: Vec<String>,
}

pub struct StagedProjectMemory {
    directory: PathBuf,
    manifest_bytes: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RememberNote {
    pub text: String,
    #[serde(default = "general")]
    pub topic: String,
    #[serde(default)]
    pub sid: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub kind: String,
}
fn general() -> String {
    "general".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryWriteReport {
    pub note_id: String,
    pub message: String,
    pub deduplicated: bool,
    pub superseded: Vec<String>,
    /// Active claims of higher authority or another kind kept for verification
    /// rather than silently superseded.
    pub conflicts: Vec<String>,
    pub protected: usize,
    pub linked: usize,
    pub links_complete: bool,
    pub activation_performed: bool,
}

/// Result of a staged deterministic recall: the ranked/filtered/expanded items
/// plus how many note access-statistic bumps landed (0 when the turn throttle
/// refused a repeat). Never activates native authority.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StagedRecallReport {
    pub items: Vec<super::recall::RecallResult>,
    pub bumped: usize,
    pub activation_performed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StagedPinReport {
    pub note_id: String,
    pub pinned: bool,
    pub changed: bool,
    pub active_pins: usize,
    pub cap: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StagedForgetReport {
    pub pattern: String,
    pub dry_run: bool,
    pub matched: usize,
    pub changed: usize,
    pub previews: Vec<String>,
    pub message: String,
}

impl StagedProjectMemory {
    /// Snapshot an existing, closed Python project database into a fresh private
    /// directory. No source DB/namespace/schema is created, upgraded or written.
    pub fn stage(source: &Path, destination: &Path) -> io::Result<Self> {
        check_path(source, true)?;
        check_sidecars(source)?;
        let source = fs::canonicalize(source)?;
        let reader = ProjectMemoryReader::open(&source)?;
        if !BASE_REQUIRED
            .iter()
            .all(|name| reader.note_columns().iter().any(|column| column == name))
        {
            return Err(invalid(
                "staged writer requires at least the Python base notes schema; no upgrade performed",
            ));
        }
        drop(reader);
        check_path(destination, false)?;
        let parent = destination
            .parent()
            .ok_or_else(|| invalid("staging destination has no parent"))?;
        if !parent.is_dir() {
            return Err(invalid("staging parent must already exist"));
        }
        let bytes = fs::read(&source)?;
        // Opening a read-only WAL database can still create shared-memory/WAL
        // sidecars. This first snapshot path accepts rollback-journal sources
        // only, preserving the original directory as well as its bytes.
        if bytes.get(18..20) != Some(&[1, 1]) {
            return Err(io::Error::new(ErrorKind::Unsupported,"staged memory snapshot requires a closed rollback-journal database; WAL sources are not opened"));
        }
        // Reject an active SQLite writer instead of copying a moving snapshot.
        let connection = Connection::open_with_flags(&source, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(sql_error)?;
        connection.busy_timeout(Duration::ZERO).map_err(sql_error)?;
        connection.execute_batch("BEGIN;").map_err(sql_error)?;
        connection
            .query_row("SELECT count(*) FROM notes", [], |row| row.get::<_, i64>(0))
            .map_err(sql_error)?;
        check_sidecars(&source)?;
        if fs::read(&source)? != bytes {
            return Err(invalid("source database changed while staging"));
        }
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(destination)?; // refuses any existing destination
        write_new(&destination.join("source.sqlite3"), &bytes)?;
        write_new(&destination.join("memory.sqlite3"), &bytes)?;
        write_new(&destination.join(".memory-write.lock"), &[])?;
        // Additive upgrade of the WORKING copy only; the source and its backup
        // stay byte-identical. Unknown legacy columns/rows are preserved.
        let schema_upgrades = upgrade_working_schema(&destination.join("memory.sqlite3"))?;
        let manifest = StagingManifest {
            schema: SCHEMA.into(),
            source_sha256: hash(&bytes),
            working_database: "memory.sqlite3".into(),
            source_backup: "source.sqlite3".into(),
            activation_performed: false,
            schema_upgrades,
        };
        write_new(
            &destination.join("STAGED-MEMORY.json"),
            &serde_json::to_vec(&manifest).map_err(io::Error::other)?,
        )?;
        sync_directory(destination)?;
        sync_directory(parent)?;
        Self::open(destination)
    }

    pub fn open(directory: &Path) -> io::Result<Self> {
        check_path(directory, true)?;
        let directory = fs::canonicalize(directory)?;
        let _guard = lock_stage(&directory)?;
        let manifest_path = directory.join("STAGED-MEMORY.json");
        check_path(&manifest_path, true)?;
        let manifest_bytes = fs::read(manifest_path)?;
        let this = Self {
            directory,
            manifest_bytes,
        };
        this.validate()?;
        Ok(this)
    }

    pub fn database_path(&self) -> PathBuf {
        self.directory.join("memory.sqlite3")
    }

    /// Explicit exact-ID pin mutation on a staged copy only. Text-pattern and
    /// key selection belong to higher-level policy; this primitive cannot widen
    /// a user request through ambiguous matching.
    pub fn set_pinned(
        &self,
        note_id: &str,
        pinned: bool,
        cap: usize,
    ) -> io::Result<StagedPinReport> {
        let _guard = lock_stage(&self.directory)?;
        self.validate()?;
        if !(16..=64).contains(&note_id.len())
            || !note_id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "pin requires an exact lowercase hex note ID",
            ));
        }
        let connection =
            Connection::open_with_flags(self.database_path(), OpenFlags::SQLITE_OPEN_READ_WRITE)
                .map_err(sql_error)?;
        connection
            .busy_timeout(Duration::from_secs(15))
            .map_err(sql_error)?;
        connection
            .execute_batch("PRAGMA synchronous=FULL;")
            .map_err(sql_error)?;
        let transaction = connection.unchecked_transaction().map_err(sql_error)?;
        let current: Option<i64> = transaction
            .query_row(
                "SELECT pinned FROM notes WHERE id=?1 AND status='active'",
                [note_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        let Some(current) = current else {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                "no active note has that ID",
            ));
        };
        let cap = cap.max(1);
        let count: i64 = transaction
            .query_row(
                "SELECT count(*) FROM notes WHERE status='active' AND pinned=1",
                [],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        let active_pins = count.max(0) as usize;
        if pinned && current == 0 && active_pins >= cap {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "staged pin cap reached; no note changed",
            ));
        }
        let changed = (current != i64::from(pinned)) as usize;
        if changed != 0 {
            transaction
                .execute(
                    "UPDATE notes SET pinned=?1 WHERE id=?2 AND status='active'",
                    params![i64::from(pinned), note_id],
                )
                .map_err(sql_error)?;
        }
        transaction.commit().map_err(sql_error)?;
        Ok(StagedPinReport {
            note_id: note_id.into(),
            pinned,
            changed: changed != 0,
            active_pins: if pinned {
                active_pins + changed
            } else {
                active_pins.saturating_sub(changed)
            },
            cap,
        })
    }

    /// Case-insensitive ASCII substring forget on active database notes only.
    /// Legacy Markdown is not part of this staged SQLite copy and is never
    /// scanned or changed. Unicode rows/patterns refuse rather than silently
    /// substitute Rust lowercase for Python's full Unicode casefold.
    pub fn forget_notes(&self, pattern: &str, dry_run: bool) -> io::Result<StagedForgetReport> {
        if pattern.trim().is_empty() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "nonempty forget pattern required",
            ));
        }
        if !pattern.is_ascii() {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "Unicode casefold is not qualified; no write performed",
            ));
        }
        let _guard = lock_stage(&self.directory)?;
        self.validate()?;
        let path = self.database_path();
        let flags = if dry_run {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        } else {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        };
        let mut connection = Connection::open_with_flags(path, flags).map_err(sql_error)?;
        connection
            .busy_timeout(Duration::from_secs(15))
            .map_err(sql_error)?;
        let pattern_folded = pattern.to_ascii_lowercase();
        let rows = if dry_run {
            let mut statement = connection
                .prepare("SELECT id,text FROM notes WHERE status='active' ORDER BY created DESC")
                .map_err(sql_error)?;
            let collected = statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(sql_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(sql_error)?;
            collected
        } else {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sql_error)?;
            let active = {
                let mut statement = transaction
                    .prepare(
                        "SELECT id,text FROM notes WHERE status='active' ORDER BY created DESC",
                    )
                    .map_err(sql_error)?;
                let collected = statement
                    .query_map([], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                    })
                    .map_err(sql_error)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(sql_error)?;
                collected
            };
            if active.iter().any(|(_, text)| !text.is_ascii()) {
                return Err(io::Error::new(ErrorKind::Unsupported,"Unicode note text prevents casefold qualification; no staged mutation performed"));
            }
            let matching = active
                .into_iter()
                .filter(|(_, text)| {
                    text.is_ascii() && text.to_ascii_lowercase().contains(&pattern_folded)
                })
                .collect::<Vec<_>>();
            if !matching.is_empty() {
                let mut update = transaction
                    .prepare("UPDATE notes SET status='deleted' WHERE id=?1 AND status='active'")
                    .map_err(sql_error)?;
                for (id, _) in &matching {
                    update.execute([id]).map_err(sql_error)?;
                }
            }
            transaction.commit().map_err(sql_error)?;
            matching
        };
        if rows.iter().any(|(_, text)| !text.is_ascii()) {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "Unicode note text prevents casefold qualification; no staged mutation performed",
            ));
        }
        let matching = rows
            .into_iter()
            .filter(|(_, text)| text.to_ascii_lowercase().contains(&pattern_folded))
            .collect::<Vec<_>>();
        let previews = matching
            .iter()
            .take(10)
            .map(|(id, text)| {
                format!(
                    "  - note:{id} {}",
                    text.chars().take(120).collect::<String>()
                )
            })
            .collect::<Vec<_>>();
        let message = if dry_run {
            if matching.is_empty() {
                format!("would tombstone 0 notes / 0 legacy lines matching '{pattern}'")
            } else {
                let more = if matching.len() > 10 {
                    format!("  … and {} more\n", matching.len() - 10)
                } else {
                    String::new()
                };
                format!("would tombstone {} note(s) and 0 legacy line(s) matching '{pattern}':\n{}\n{more}Run again with dry_run=False to apply.",matching.len(),previews.join("\n"))
            }
        } else {
            format!(
                "tombstoned {} attributed notes and 0 legacy lines",
                matching.len()
            )
        };
        Ok(StagedForgetReport {
            pattern: pattern.into(),
            dry_run,
            matched: matching.len(),
            changed: if dry_run { 0 } else { matching.len() },
            previews,
            message,
        })
    }

    fn validate(&self) -> io::Result<()> {
        check_path(&self.directory, true)?;
        let manifest_path = self.directory.join("STAGED-MEMORY.json");
        check_path(&manifest_path, true)?;
        if fs::read(manifest_path)? != self.manifest_bytes {
            return Err(invalid("staging manifest changed"));
        }
        let manifest: StagingManifest = serde_json::from_slice(&self.manifest_bytes)
            .map_err(|_| invalid("invalid staging manifest"))?;
        if manifest.schema != SCHEMA
            || manifest.activation_performed
            || manifest.working_database != "memory.sqlite3"
            || manifest.source_backup != "source.sqlite3"
        {
            return Err(invalid("unsupported staged memory identity"));
        }
        let backup = self.directory.join("source.sqlite3");
        check_path(&backup, true)?;
        if hash(&fs::read(backup)?) != manifest.source_sha256 {
            return Err(invalid("staged source backup is corrupt"));
        }
        check_path(&self.database_path(), true)?;
        check_sidecars(&self.database_path())?;
        let reader = ProjectMemoryReader::open(&self.database_path())?;
        if !REQUIRED
            .iter()
            .all(|name| reader.note_columns().iter().any(|column| column == name))
        {
            return Err(invalid("staged working schema is incomplete"));
        }
        Ok(())
    }

    /// BEGIN IMMEDIATE serializes dedupe/protection and keyed supersession with
    /// insertion. If insertion fails, no old row loses its active status.
    pub fn remember(&self, note: &RememberNote, now: f64) -> io::Result<MemoryWriteReport> {
        qualify_note(note, now)?;
        let _guard = lock_stage(&self.directory)?;
        self.validate()?;
        let path = self.database_path();
        let mut connection = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(sql_error)?;
        connection
            .busy_timeout(Duration::from_secs(15))
            .map_err(sql_error)?;
        connection
            .execute_batch("PRAGMA synchronous=FULL;")
            .map_err(sql_error)?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let source = if !note.source.is_empty() {
            note.source.clone()
        } else if !note.sid.is_empty() {
            format!("session:{}:model-note", note.sid)
        } else {
            "manual:unverified".into()
        };
        // Session IDs and free-form source strings are attribution labels, not
        // proof. Authority is derived by `source_rank`, never by note text.
        let kind = effective_kind(&note.topic, &source, &note.kind);
        let mut superseded = Vec::new();
        let mut conflicts = Vec::new();
        let mut protected = 0;
        let mut valid_from = now;
        if note.key.is_empty() {
            let mut statement = transaction
                .prepare("SELECT id,text FROM notes WHERE topic=?1 AND status='active'")
                .map_err(sql_error)?;
            let rows = statement
                .query_map([&note.topic], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(sql_error)?;
            for row in rows {
                let (id, text) = row.map_err(sql_error)?;
                if !text.is_ascii() {
                    return Err(io::Error::new(
                        ErrorKind::Unsupported,
                        "Unicode deduplication is not qualified; no write performed",
                    ));
                }
                if normalize(&text) == normalize(&note.text) {
                    return Ok(MemoryWriteReport {
                        message: format!("already remembered as note:{id} (deduped)"),
                        note_id: id,
                        deduplicated: true,
                        superseded: Vec::new(),
                        conflicts: Vec::new(),
                        protected: 0,
                        linked: 0,
                        links_complete: true,
                        activation_performed: false,
                    });
                }
            }
        } else {
            let active = {
                let mut statement = transaction.prepare("SELECT id,source,kind,pinned,COALESCE(valid_from,created) FROM notes WHERE topic=?1 AND key=?2 AND status='active' ORDER BY id").map_err(sql_error)?;
                let rows = statement
                    .query_map(params![note.topic, note.key], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, Option<String>>(2)?,
                            row.get::<_, Option<i64>>(3)?,
                            row.get::<_, f64>(4)?,
                        ))
                    })
                    .map_err(sql_error)?;
                rows.collect::<Result<Vec<_>, _>>().map_err(sql_error)?
            };
            let rank = source_rank(&source);
            for (_, old_source, old_kind, pinned, seat) in &active {
                if !seat.is_finite() {
                    return Err(invalid("active note validity timestamp must be finite"));
                }
                if !old_source.is_ascii() {
                    return Err(io::Error::new(
                        ErrorKind::Unsupported,
                        "Unicode provenance rank is not qualified",
                    ));
                }
                if (old_kind.as_deref() == Some("identity") || pinned.unwrap_or(0) != 0)
                    && rank < source_rank(old_source)
                {
                    protected += 1;
                }
            }
            // An outranked identity or pin shields the entire active set.
            // Otherwise preserve higher-authority facts as conflicts regardless
            // of kind, and keep episodic attempts isolated from other kinds.
            if protected == 0 {
                for (id, old_source, old_kind, _, seat) in active {
                    if rank < source_rank(&old_source)
                        || (kind == "episodic" && old_kind.as_deref() != Some("episodic"))
                    {
                        conflicts.push(id);
                    } else {
                        // Keep the supplied write time in `created`, but never
                        // close a validity window before it began.
                        valid_from = valid_from.max(seat);
                        superseded.push(id);
                    }
                }
            }
            for id in &superseded {
                transaction.execute("UPDATE notes SET status='superseded',superseded_at=?1 WHERE id=?2 AND status='active'",params![valid_from,id]).map_err(sql_error)?;
            }
        }
        #[cfg(test)]
        crash("after_supersede");
        let id = uuid::Uuid::new_v4().simple().to_string();
        // Qualified ASCII inputs need no redaction; unsafe inputs were refused
        // before opening a writer, never stored with an unproven sanitizer.
        let clean = note.text.trim();
        let old_json = serde_json::to_string(&superseded)
            .map_err(io::Error::other)?
            .replace(',', ", ");
        transaction.execute("INSERT INTO notes(id,topic,key,text,source,created,supersedes,importance,kind,valid_from) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",params![id,note.topic,if note.key.is_empty(){None}else{Some(&note.key)},clean,source,now,old_json,importance(clean,&source),kind,valid_from]).map_err(sql_error)?;
        #[cfg(test)]
        crash("after_insert");
        // Link failure never rolls back the primary fact or leaves half of a
        // link batch committed; isolate it behind a savepoint.
        transaction
            .execute_batch("SAVEPOINT note_links;")
            .map_err(sql_error)?;
        let (linked, links_complete) = match link_note(&transaction, &id, clean, now) {
            Ok(count) => {
                transaction
                    .execute_batch("RELEASE note_links;")
                    .map_err(sql_error)?;
                (count, true)
            }
            Err(_) => {
                transaction
                    .execute_batch("ROLLBACK TO note_links; RELEASE note_links;")
                    .map_err(sql_error)?;
                (0, false)
            }
        };
        #[cfg(test)]
        crash("before_commit");
        transaction.commit().map_err(sql_error)?;
        #[cfg(test)]
        crash("after_commit");
        let mut message = format!("remembered note:{id} [source:{source}] [kind:{kind}]");
        if !superseded.is_empty() {
            message.push_str(&format!(
                "; superseded {} explicitly keyed notes",
                superseded.len()
            ));
        }
        if protected > 0 {
            message.push_str(&format!("; {protected} write-protected note(s) kept active (lower-rank source cannot supersede identity/pinned)"));
        }
        if !conflicts.is_empty() {
            message.push_str(&format!(
                "; {} competing claim(s) kept active (higher authority or another kind)",
                conflicts.len()
            ));
        }
        Ok(MemoryWriteReport {
            note_id: id,
            message,
            deduplicated: false,
            superseded,
            conflicts,
            protected,
            linked,
            links_complete,
            activation_performed: false,
        })
    }

    /// Python `MemoryTree.bump_access`: one grouped UPDATE recording that these
    /// notes were injected (access_count+1, last_access=now) on ACTIVE rows only.
    /// Returns the Python count — the number of nonempty ids requested, even if
    /// some are unknown or inactive. `turn=Some` adds the once-per-turn throttle
    /// (the anti-self-reinforcement bound): a repeat bump for the same turn is
    /// refused and returns 0; the marker lives in an additive `access_bumps`
    /// table on the working copy. `turn=None` is unthrottled Python parity.
    pub fn bump_access(&self, ids: &[String], now: f64, turn: Option<&str>) -> io::Result<usize> {
        if !now.is_finite() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "bump_access clock must be finite",
            ));
        }
        let ids = ids
            .iter()
            .filter(|id| !id.trim().is_empty())
            .collect::<Vec<_>>();
        if ids.is_empty() {
            return Ok(0);
        }
        if let Some(turn) = turn {
            if turn.trim().is_empty() {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    "turn id must be nonempty",
                ));
            }
        }
        let _guard = lock_stage(&self.directory)?;
        self.validate()?;
        bump_access_inner(&self.database_path(), &ids, now, turn)
    }

    /// Deterministic staged recall: read-only BM25 + O1 + capped one-hop
    /// expansion over the attributed notes, then a once-per-turn access bump of
    /// every injected note id (direct AND linked, never ledger). One lock and
    /// validation; no engine/daemon wiring and no native authority.
    pub fn recall(
        &self,
        query: &str,
        context: &str,
        limits: RecallLimits,
        options: RecallOptions,
        now: f64,
        turn: Option<&str>,
    ) -> io::Result<StagedRecallReport> {
        if !now.is_finite() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "recall clock must be finite",
            ));
        }
        let _guard = lock_stage(&self.directory)?;
        self.validate()?;
        let items = {
            let reader = ProjectMemoryReader::open(&self.database_path())?;
            reader.recall_notes(query, context, limits, options)?
        };
        let ids = items
            .iter()
            .map(|item| match item {
                RecallResult::Direct(d) => d.id.clone(),
                RecallResult::Linked(l) => l.id.clone(),
            })
            .filter(|id| !id.starts_with("ledger:"))
            .collect::<Vec<_>>();
        let id_refs = ids.iter().collect::<Vec<_>>();
        let bumped = bump_access_inner(&self.database_path(), &id_refs, now, turn)?;
        Ok(StagedRecallReport {
            items,
            bumped,
            activation_performed: false,
        })
    }
}

/// Shared bump SQL used by both `bump_access` and `recall` under one held lock
/// (re-locking the stage flock in-process would deadlock). The caller has
/// already validated the stage and filtered ids.
fn bump_access_inner(
    database: &Path,
    ids: &[&String],
    now: f64,
    turn: Option<&str>,
) -> io::Result<usize> {
    if ids.is_empty() {
        return Ok(0);
    }
    let mut connection = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(sql_error)?;
    connection
        .busy_timeout(Duration::from_secs(15))
        .map_err(sql_error)?;
    connection
        .execute_batch("PRAGMA synchronous=FULL;")
        .map_err(sql_error)?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    if let Some(turn) = turn {
        transaction
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS access_bumps (turn_id TEXT PRIMARY KEY, bumped_at REAL NOT NULL);",
            )
            .map_err(sql_error)?;
        let seen: Option<f64> = transaction
            .query_row(
                "SELECT bumped_at FROM access_bumps WHERE turn_id=?1",
                [turn],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        if seen.is_some() {
            return Ok(0);
        }
        transaction
            .execute(
                "INSERT INTO access_bumps(turn_id,bumped_at) VALUES(?1,?2)",
                params![turn, now],
            )
            .map_err(sql_error)?;
    }
    {
        let mut update = transaction
            .prepare(
                "UPDATE notes SET access_count = access_count + 1, last_access = ?1 WHERE id = ?2 AND status = 'active'",
            )
            .map_err(sql_error)?;
        for id in ids {
            update.execute(params![now, id]).map_err(sql_error)?;
        }
    }
    transaction.commit().map_err(sql_error)?;
    Ok(ids.len())
}

/// Additive ALTER TABLE migration of the staged WORKING copy, mirroring Python
/// MemoryTree's column-by-column upgrade. Only missing columns are added (with
/// Python's exact declarations/defaults); the links table and topic index are
/// created IF NOT EXISTS. Existing rows keep their values and unknown columns
/// are untouched. Returns the column names added, in declaration order.
fn upgrade_working_schema(database: &Path) -> io::Result<Vec<String>> {
    let mut connection = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(sql_error)?;
    connection
        .busy_timeout(Duration::from_secs(15))
        .map_err(sql_error)?;
    connection
        .execute_batch("PRAGMA synchronous=FULL;")
        .map_err(sql_error)?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    let columns = {
        let mut statement = transaction
            .prepare("PRAGMA table_info(notes)")
            .map_err(sql_error)?;
        let names = statement
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(sql_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql_error)?;
        names.into_iter().collect::<HashSet<_>>()
    };
    let mut added = Vec::new();
    for (name, declaration) in SCHEMA_UPGRADES {
        if !columns.contains(*name) {
            transaction
                .execute_batch(&format!(
                    "ALTER TABLE notes ADD COLUMN {name} {declaration};"
                ))
                .map_err(sql_error)?;
            added.push((*name).to_owned());
        }
    }
    transaction
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS links (src TEXT NOT NULL, dst TEXT NOT NULL, score REAL NOT NULL, created REAL NOT NULL, PRIMARY KEY (src, dst)); CREATE INDEX IF NOT EXISTS notes_topic ON notes(topic,status);",
        )
        .map_err(sql_error)?;
    transaction.commit().map_err(sql_error)?;
    Ok(added)
}

fn link_note(
    transaction: &Transaction<'_>,
    id: &str,
    text: &str,
    now: f64,
) -> rusqlite::Result<usize> {
    let rows = {
        let mut statement=transaction.prepare("SELECT id,text FROM notes WHERE status='active' AND id!=?1 ORDER BY created DESC LIMIT 200")?;
        let rows = statement.query_map([id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    let new_tokens = tokenize(text).into_iter().collect::<HashSet<_>>();
    let mut index = Bm25Index::default();
    index.build(
        rows.into_iter()
            .map(|(id, text)| RecallDoc {
                id,
                text,
                ..Default::default()
            })
            .collect(),
    );
    let hits = index.search(
        text,
        RecallOptions {
            half_life_s: Some(1e18),
            recency_weight: 0.0,
            ..Default::default()
        },
    );
    let mut count = 0;
    for hit in hits {
        if count == 2 || hit.score <= 0.0 {
            break;
        }
        let doc = index
            .docs
            .iter()
            .find(|doc| doc.id == hit.id)
            .expect("ranked doc exists");
        if !doc.tokens.iter().any(|token| {
            new_tokens.contains(token) && (token.len() >= 6 || token.contains(['-', '/', '.']))
        }) {
            continue;
        }
        transaction.execute(
            "INSERT OR REPLACE INTO links(src,dst,score,created) VALUES(?1,?2,?3,?4)",
            params![id, doc.id, hit.score, now],
        )?;
        count += 1;
    }
    Ok(count)
}

fn normalize(text: &str) -> String {
    text.chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || ch.is_ascii_whitespace())
        .collect::<String>()
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
pub(crate) fn source_rank(source: &str) -> u8 {
    // C4: the `\bverified\b` check uses PYTHON's word boundary (consuming
    // classes over `pager::PY_WORD_CLASS`, like `evidence.rs`). The old
    // ASCII-only split treated "caféverified"/"verifiedé"/"verified日" as the
    // verified source because é/日 split on non-ASCII-alnum — to Python both
    // are word chars, so the boundary does NOT exist there (rank stays 0).
    // Case-SENSITIVE, exactly like the oracle (no re.I).
    let verified = verified_word_re().is_match(source);
    // Structural model provenance is checked FIRST and caps the rank at 2: a
    // session id like `session:fixture-verified:model-note` contains the word
    // "verified", and the free-text `\bverified\b` heuristic must never launder
    // a model-authored note into the verified tier. The fixture table pins the
    // remaining free-text cases (`manual:verified`/`verified` => 4).
    if source.starts_with("session:") {
        2
    } else if source.starts_with("receipt") || source.contains("tool_result") || verified {
        4
    } else if source.starts_with("user") {
        3
    } else if source.starts_with("manual") {
        1
    } else {
        0
    }
}

/// Python `re.search(r"\bverified\b", s)` (memory.py:363; case-sensitive)
/// spelled with the Python word class (C4).
fn verified_word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(&format!(
            "{start}verified{end}",
            start = super::pager::py_word_start(),
            end = super::pager::py_word_end()
        ))
        .expect("static source-rank verified regex")
    })
}
fn effective_kind(topic: &str, source: &str, explicit: &str) -> String {
    let explicit = explicit.trim().to_ascii_lowercase();
    let inferred = if matches!(topic, "verified" | "recipes") {
        "procedural"
    } else if topic == "identity" {
        "identity"
    } else if topic == "insights" || source.starts_with("consolidation") {
        "episodic"
    } else {
        "semantic"
    };
    let kind = if matches!(
        explicit.as_str(),
        "episodic" | "semantic" | "procedural" | "identity"
    ) {
        explicit.as_str()
    } else {
        inferred
    };
    if (kind == "identity" && !source.starts_with("user"))
        || (kind == "procedural" && source_rank(source) < 4)
    {
        "semantic".into()
    } else {
        kind.into()
    }
}
fn importance(text: &str, source: &str) -> i64 {
    let base = if source_rank(source) >= 3 {
        3
    } else if source.starts_with("session:") || source.starts_with("consolidation") {
        2
    } else {
        1
    };
    let distinctive = tokenize(text).iter().any(|token| {
        token.contains(['/', '.', '-']) || token.chars().any(|ch| ch.is_ascii_digit())
    });
    (base + i64::from(distinctive)).clamp(1, 5)
}
fn qualify_note(note: &RememberNote, now: f64) -> io::Result<()> {
    if note.text.trim().is_empty() || !now.is_finite() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "nonempty note and finite timestamp required",
        ));
    }
    if [
        &note.text,
        &note.topic,
        &note.key,
        &note.source,
        &note.sid,
        &note.kind,
    ]
    .iter()
    .any(|value| {
        !value.is_ascii()
            || value
                .bytes()
                .any(|byte| byte.is_ascii_control() && !matches!(byte, b'\t' | b'\n' | b'\r'))
    }) {
        return Err(io::Error::new(
            ErrorKind::Unsupported,
            "first staged writer slice accepts ASCII plain text only",
        ));
    }
    for value in [&note.text, &note.topic, &note.key, &note.source, &note.sid] {
        let lower = value.to_ascii_lowercase();
        if [
            "[secret]",
            "sk-",
            "akia",
            "ghp_",
            "gho_",
            "ghu_",
            "ghs_",
            "ghr_",
            "xox",
            "bearer",
            "private key",
            "api_key",
            "apikey",
            "api-key",
            "api_secret",
            "api-secret",
            "access_token",
            "accesstoken",
            "access-token",
            "auth_token",
            "authtoken",
            "auth-token",
            "secret",
            "password",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
        {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "secret-bearing memory input requires qualified redaction; no write performed",
            ));
        }
    }
    Ok(())
}

fn lock_stage(directory: &Path) -> io::Result<File> {
    check_path(directory, true)?;
    let path = directory.join(".memory-write.lock");
    check_path(&path, true)?;
    let file = OpenOptions::new().read(true).write(true).open(&path)?;
    file.lock_exclusive()?;
    Ok(file)
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message.to_owned())
}
fn sql_error(_error: rusqlite::Error) -> io::Error {
    invalid("staged project-memory SQLite operation failed; transaction rolled back if uncommitted")
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn check_path(path: &Path, exists: bool) -> io::Result<()> {
    if path.to_str().is_none() {
        return Err(invalid("staged memory path must be valid UTF-8"));
    }
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(invalid("explicit absolute path without traversal required"));
    }
    for ancestor in path.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    return Err(invalid("staged memory path contains a symlink"));
                }
                if ancestor == path && metadata.is_file() {
                    #[cfg(unix)]
                    if std::os::unix::fs::MetadataExt::nlink(&metadata) != 1 {
                        return Err(invalid("staged memory file has hardlink aliases"));
                    }
                } else if !metadata.is_dir() {
                    return Err(invalid("staged memory path is not regular"));
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound && (!exists || ancestor != path) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}
fn check_sidecars(path: &Path) -> io::Result<()> {
    for suffix in ["-wal", "-journal", "-shm"] {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        let sidecar = Path::new(&sidecar);
        match fs::symlink_metadata(sidecar) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(invalid("staged memory sidecar is a symlink"));
            }
            Ok(metadata) if !metadata.is_file() || metadata.len() > 0 => {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "unqualified SQLite sidecar; close/checkpoint source first",
                ))
            }
            Ok(metadata) => {
                #[cfg(unix)]
                if std::os::unix::fs::MetadataExt::nlink(&metadata) != 1 {
                    return Err(invalid("staged memory sidecar has hardlink aliases"));
                }
                #[cfg(not(unix))]
                let _ = metadata;
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}
fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        File::open(path)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
#[cfg(test)]
fn crash(boundary: &str) {
    if std::env::var("KEPIK_TEST_PROJECT_MEMORY_CRASH").as_deref() == Ok(boundary) {
        std::process::exit(86);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    const DDL:&str="CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT NOT NULL,key TEXT,text TEXT NOT NULL,source TEXT NOT NULL,created REAL NOT NULL,status TEXT NOT NULL DEFAULT 'active',supersedes TEXT,pinned INTEGER NOT NULL DEFAULT 0,importance INTEGER NOT NULL DEFAULT 1,access_count INTEGER NOT NULL DEFAULT 0,last_access REAL,kind TEXT NOT NULL DEFAULT 'semantic',valid_from REAL,superseded_at REAL,future TEXT DEFAULT 'keep'); CREATE TABLE links(src TEXT NOT NULL,dst TEXT NOT NULL,score REAL NOT NULL,created REAL NOT NULL,PRIMARY KEY(src,dst)); CREATE TABLE extra(value TEXT); INSERT INTO extra VALUES('retain');";

    fn fixture() -> (tempfile::TempDir, PathBuf, StagedProjectMemory) {
        let root = tempdir().unwrap();
        let source = root.path().join("source.sqlite3");
        Connection::open(&source)
            .unwrap()
            .execute_batch(DDL)
            .unwrap();
        let staged = StagedProjectMemory::stage(&source, &root.path().join("staged")).unwrap();
        (root, source, staged)
    }
    fn note(text: &str, key: &str, source: &str) -> RememberNote {
        RememberNote {
            text: text.into(),
            topic: "design".into(),
            sid: String::new(),
            key: key.into(),
            source: source.into(),
            kind: String::new(),
        }
    }
    fn rows(staged: &StagedProjectMemory) -> Vec<serde_json::Map<String, serde_json::Value>> {
        ProjectMemoryReader::open(&staged.database_path())
            .unwrap()
            .all_notes()
            .unwrap()
    }

    #[test]
    fn staged_remember_dedupes_all_topic_rows_preserves_original_and_unknown_data() {
        let (_root, source, staged) = fixture();
        let before = fs::read(&source).unwrap();
        staged
            .remember(&note("unrelated first row", "", "manual:unverified"), 1.0)
            .unwrap();
        let first = staged
            .remember(&note("The deploy target is prod-eu.", "", "user"), 2.0)
            .unwrap();
        let duplicate = staged
            .remember(
                &note("  THE   deploy target is prod-eu!  ", "", "user"),
                3.0,
            )
            .unwrap();
        assert!(duplicate.deduplicated);
        assert_eq!(first.note_id, duplicate.note_id);
        assert_eq!(rows(&staged).len(), 2);
        assert!(rows(&staged).iter().all(|row| row["future"] == "keep"));
        let connection = Connection::open(staged.database_path()).unwrap();
        assert_eq!(
            connection
                .query_row("SELECT value FROM extra", [], |row| row.get::<_, String>(0))
                .unwrap(),
            "retain"
        );
        drop(connection);
        assert_eq!(fs::read(&source).unwrap(), before);
        assert_eq!(
            fs::read(staged.directory.join("source.sqlite3")).unwrap(),
            before
        );
        assert!(!duplicate.activation_performed);
        assert!(
            first.note_id.len() == 32 && first.note_id.bytes().all(|byte| byte.is_ascii_hexdigit())
        );
        assert_eq!(
            first.message,
            format!(
                "remembered note:{} [source:user] [kind:semantic]",
                first.note_id
            )
        );
    }

    #[test]
    fn staged_keyed_write_retains_bitemporal_history_and_supersedes_json() {
        let (_root, _source, staged) = fixture();
        let first = staged
            .remember(&note("old deployment", "target", "receipt:old"), 1.0)
            .unwrap();
        let second = staged
            .remember(&note("new deployment", "target", "receipt:new"), 2.0)
            .unwrap();
        assert_eq!(second.superseded, vec![first.note_id.clone()]);
        let all = rows(&staged);
        let old = all.iter().find(|row| row["id"] == first.note_id).unwrap();
        assert_eq!(old["status"], "superseded");
        assert_eq!(old["valid_from"], 1.0);
        assert_eq!(old["superseded_at"], 2.0);
        let new = all.iter().find(|row| row["id"] == second.note_id).unwrap();
        assert_eq!(new["valid_from"], 2.0);
        assert_eq!(
            new["supersedes"],
            serde_json::to_string(&vec![first.note_id]).unwrap()
        );
    }

    #[test]
    fn one_protected_row_shields_all_keyed_siblings_and_higher_rank_can_replace_them() {
        let (_root, _source, staged) = fixture();
        let mut identity = note("user language", "language", "user");
        identity.kind = "identity".into();
        staged.remember(&identity, 1.0).unwrap();
        let lower = staged
            .remember(
                &note("model language", "language", "session:s:model-note"),
                2.0,
            )
            .unwrap();
        assert_eq!(lower.protected, 1);
        let another = staged
            .remember(
                &note("manual language", "language", "manual:unverified"),
                3.0,
            )
            .unwrap();
        assert_eq!(another.protected, 1);
        assert!(another.superseded.is_empty());
        assert!(rows(&staged).iter().all(|row| row["status"] == "active"));
        // A higher-rank NON-episodic receipt keeps the Python oracle's full keyed
        // supersession (the rank shield already guards identity/pinned). Type
        // isolation only constrains episodic attempts (see the episodic tests).
        let replace = staged
            .remember(&note("verified language", "language", "receipt:ci"), 4.0)
            .unwrap();
        assert_eq!(replace.superseded.len(), 3);
        assert!(replace.conflicts.is_empty());
        assert_eq!(
            rows(&staged)
                .iter()
                .filter(|row| row["status"] == "active")
                .count(),
            1
        );
    }

    #[test]
    fn kind_inference_rank_boundaries_and_importance_match_python_plain_text() {
        assert_eq!(source_rank("manual:unverified"), 1);
        assert_eq!(source_rank("manual:verified"), 4);
        assert_eq!(source_rank("manual:not_verified"), 1);
        assert_eq!(source_rank("Verified"), 0);
        assert_eq!(
            effective_kind("recipes", "session:s:model-note", "procedural"),
            "semantic"
        );
        assert_eq!(
            effective_kind("identity", "receipt:ci", "identity"),
            "semantic"
        );
        assert_eq!(effective_kind("general", "user", "  IDENTITY "), "identity");
        assert_eq!(effective_kind("insights", "consolidation", ""), "episodic");
        assert_eq!(importance("Use file.", "manual:unverified"), 2);
        assert_eq!(importance("a memory claim", "session:s:model-note"), 2);
        let (_root, _source, staged) = fixture();
        let mut default = note("default source", "", "");
        default.sid = "fixture".into();
        let result = staged.remember(&default, 1.0).unwrap();
        assert!(result.message.contains("session:fixture:model-note"));
    }

    // C4 (cross-slice review): `_source_rank`'s `\bverified\b` uses PYTHON's
    // word class (L/Nd/Nl/No/_). U+00E9 (é) and U+65E5 (日) ARE word chars
    // to Python, so "caféverified" / "verifiedé" / "verified日" are NOT the
    // verified source (rank 0). The old ASCII-only split matched them
    // (rank 4), which flipped the S6 cluster reconcile order, the inferred
    // kind and the importance. The fixture table is the oracle's own.
    #[test]
    fn source_rank_uses_python_word_boundary() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../fixtures/context-memory/source_vocabulary_v1/cases.json"
        ))
        .unwrap();
        let boundary = &fixture["verified_word_boundary"]["verified_word_boundary"];
        let mut checked = 0;
        for (source, rank) in boundary.as_object().expect("verified_word_boundary table") {
            assert_eq!(
                source_rank(source),
                rank.as_u64().expect("rank") as u8,
                "source_rank({source:?})"
            );
            checked += 1;
        }
        assert_eq!(checked, 6, "fixture table length pins non-vacuity");
        // The composed seams read the same rank (Python oracle values).
        assert_eq!(
            effective_kind("recipes", "caféverified", "procedural"),
            "semantic",
            "a non-verified source cannot carry the procedural kind"
        );
        assert_eq!(
            importance("always keep the retry budget small", "caféverified"),
            1
        );
        assert_eq!(
            effective_kind("recipes", "receipt", "procedural"),
            "procedural"
        );
    }

    #[test]
    fn links_are_bounded_retained_and_fail_open_without_losing_note() {
        let (_root, _source, staged) = fixture();
        staged
            .remember(&note("deploy target uses docker compose", "", "user"), 1.0)
            .unwrap();
        let linked = staged
            .remember(
                &note("compose file infra/docker-compose.yml", "", "user"),
                2.0,
            )
            .unwrap();
        assert_eq!(linked.linked, 1);
        let connection = Connection::open(staged.database_path()).unwrap();
        connection.execute_batch("CREATE TRIGGER refuse_links BEFORE INSERT ON links BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
        drop(connection);
        let failed = staged
            .remember(&note("compose deployment tool", "", "user"), 3.0)
            .unwrap();
        assert_eq!(failed.linked, 0);
        assert!(!failed.links_complete);
        assert_eq!(rows(&staged).len(), 3);
        assert_eq!(
            ProjectMemoryReader::open(&staged.database_path())
                .unwrap()
                .all_links()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn failed_insert_rolls_back_old_status_and_secret_unicode_inputs_never_write() {
        let (_root, _source, staged) = fixture();
        staged
            .remember(&note("before", "key", "user"), 1.0)
            .unwrap();
        let connection = Connection::open(staged.database_path()).unwrap();
        connection.execute_batch("CREATE TRIGGER refuse_note BEFORE INSERT ON notes BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
        drop(connection);
        let before = fs::read(staged.database_path()).unwrap();
        assert!(staged.remember(&note("after", "key", "user"), 2.0).is_err());
        assert_eq!(rows(&staged)[0]["status"], "active");
        assert_eq!(fs::read(staged.database_path()).unwrap(), before);
        for text in ["[secret]private[/secret]", "api_key=abc", "Straße memory"] {
            assert_eq!(
                staged
                    .remember(&note(text, "", "user"), 2.0)
                    .unwrap_err()
                    .kind(),
                ErrorKind::Unsupported
            );
            assert_eq!(fs::read(staged.database_path()).unwrap(), before);
        }
    }

    #[test]
    fn staged_pin_uses_exact_ids_cap_idempotence_and_never_removes_history() {
        let (_root, source, staged) = fixture();
        let first = staged
            .remember(&note("identity setting", "key", "user"), 1.0)
            .unwrap();
        let second = staged
            .remember(&note("other setting", "other", "receipt:ci"), 2.0)
            .unwrap();
        let before_source = fs::read(&source).unwrap();
        assert!(staged.set_pinned("not-an-id", true, 1).is_err());
        let one = staged.set_pinned(&first.note_id, true, 1).unwrap();
        assert!(one.changed);
        assert_eq!(one.active_pins, 1);
        assert!(!staged.set_pinned(&first.note_id, true, 1).unwrap().changed);
        assert_eq!(
            staged
                .set_pinned(&second.note_id, true, 1)
                .unwrap_err()
                .kind(),
            ErrorKind::PermissionDenied
        );
        let unpinned = staged.set_pinned(&first.note_id, false, 1).unwrap();
        assert!(unpinned.changed);
        assert_eq!(unpinned.active_pins, 0);
        assert!(!staged.set_pinned(&first.note_id, false, 1).unwrap().changed);
        let connection = Connection::open(staged.database_path()).unwrap();
        assert_eq!(
            connection
                .query_row(
                    "SELECT status,pinned FROM notes WHERE id=?1",
                    [&first.note_id],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                )
                .unwrap(),
            ("active".into(), 0)
        );
        assert_eq!(fs::read(source).unwrap(), before_source);
    }

    #[test]
    fn staged_forget_dry_run_and_apply_tombstone_only_matching_active_notes() {
        let (_root, source, staged) = fixture();
        let first = staged
            .remember(&note("Cache timeout is 30 seconds", "", "user"), 1.0)
            .unwrap();
        let second = staged
            .remember(&note("database cache is warm", "", "user"), 2.0)
            .unwrap();
        let other = staged
            .remember(&note("unrelated deployment", "", "user"), 3.0)
            .unwrap();
        let before_source = fs::read(&source).unwrap();
        let before = fs::read(staged.database_path()).unwrap();
        let preview = staged.forget_notes("CACHE", true).unwrap();
        assert_eq!(preview.matched, 2);
        assert_eq!(preview.changed, 0);
        assert!(preview
            .message
            .contains("would tombstone 2 note(s) and 0 legacy line(s)"));
        assert_eq!(fs::read(staged.database_path()).unwrap(), before);
        let applied = staged.forget_notes("cache", false).unwrap();
        assert_eq!(applied.matched, 2);
        assert_eq!(applied.changed, 2);
        let connection = Connection::open(staged.database_path()).unwrap();
        for id in [&first.note_id, &second.note_id] {
            assert_eq!(
                connection
                    .query_row("SELECT status FROM notes WHERE id=?1", [id], |row| row
                        .get::<_, String>(
                        0
                    ))
                    .unwrap(),
                "deleted"
            );
        }
        assert_eq!(
            connection
                .query_row(
                    "SELECT status FROM notes WHERE id=?1",
                    [&other.note_id],
                    |row| row.get::<_, String>(0)
                )
                .unwrap(),
            "active"
        );
        drop(connection);
        assert_eq!(staged.forget_notes("cache", false).unwrap().changed, 0);
        assert_eq!(fs::read(source).unwrap(), before_source);
    }

    #[test]
    fn staged_forget_refuses_empty_unicode_and_unicode_corpus_without_writing() {
        let (_root, _source, staged) = fixture();
        staged
            .remember(&note("safe note", "", "user"), 1.0)
            .unwrap();
        let before = fs::read(staged.database_path()).unwrap();
        assert_eq!(
            staged.forget_notes(" ", true).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            staged.forget_notes("Straße", false).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(fs::read(staged.database_path()).unwrap(), before);
        let connection = Connection::open(staged.database_path()).unwrap();
        connection.execute("INSERT INTO notes(id,topic,key,text,source,created,status,supersedes,pinned,importance,access_count,last_access,kind,valid_from,superseded_at) VALUES('aaaaaaaaaaaaaaaa','general',NULL,'Straße','user',2,'active',NULL,0,1,0,NULL,'semantic',2,NULL)", []).unwrap();
        drop(connection);
        let unicode_before = fs::read(staged.database_path()).unwrap();
        assert_eq!(
            staged.forget_notes("safe", true).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(
            staged.forget_notes("safe", false).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(fs::read(staged.database_path()).unwrap(), unicode_before);
    }

    #[test]
    fn stage_refuses_prototype_incomplete_wal_corrupt_backup_and_existing_destination() {
        let root = tempdir().unwrap();
        let source = root.path().join("prototype.sqlite3");
        Connection::open(&source)
            .unwrap()
            .execute_batch("CREATE TABLE notes(id INTEGER,title TEXT,content TEXT,created_at TEXT)")
            .unwrap();
        let destination = root.path().join("stage");
        let before = fs::read(&source).unwrap();
        assert!(StagedProjectMemory::stage(&source, &destination).is_err());
        assert!(!destination.exists());
        assert_eq!(fs::read(&source).unwrap(), before);
        let (_root, source, staged) = fixture();
        assert!(StagedProjectMemory::stage(&source, &staged.directory).is_err());
        fs::write(format!("{}-wal", source.display()), b"pending").unwrap();
        assert!(
            StagedProjectMemory::stage(&source, &staged.directory.with_file_name("other")).is_err()
        );
        let before = fs::read(staged.database_path()).unwrap();
        fs::write(staged.directory.join("source.sqlite3"), b"corrupt").unwrap();
        assert!(staged.remember(&note("new", "", "user"), 1.0).is_err());
        assert_eq!(fs::read(staged.database_path()).unwrap(), before);
    }

    #[cfg(unix)]
    #[test]
    fn staged_paths_refuse_symlink_and_hardlink_aliases_and_are_private() {
        use std::os::unix::{
            fs::{symlink, PermissionsExt},
            prelude::MetadataExt,
        };
        let (root, source, staged) = fixture();
        let alias = root.path().join("alias");
        symlink(&source, &alias).unwrap();
        assert!(StagedProjectMemory::stage(&alias, &root.path().join("bad")).is_err());
        assert_eq!(
            fs::metadata(&staged.directory)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(staged.database_path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let hard = root.path().join("hard");
        fs::hard_link(staged.database_path(), &hard).unwrap();
        assert_eq!(fs::metadata(&hard).unwrap().nlink(), 2);
        assert!(staged.remember(&note("no", "", "user"), 1.0).is_err());
    }

    #[test]
    fn pinned_note_shields_keyed_group_and_link_count_never_exceeds_two() {
        let (_root, _source, staged) = fixture();
        let first = staged
            .remember(&note("pinned deployment setting", "setting", "user"), 1.0)
            .unwrap();
        let connection = Connection::open(staged.database_path()).unwrap();
        connection
            .execute("UPDATE notes SET pinned=1 WHERE id=?1", [&first.note_id])
            .unwrap();
        drop(connection);
        let lower = staged
            .remember(
                &note("lower deployment setting", "setting", "manual:unverified"),
                2.0,
            )
            .unwrap();
        assert_eq!(lower.protected, 1);
        assert!(lower.superseded.is_empty());
        for index in 0..4 {
            staged
                .remember(
                    &note(
                        &format!("deployment compose service number {index}"),
                        "",
                        "user",
                    ),
                    10.0 + index as f64,
                )
                .unwrap();
        }
        let linked = staged
            .remember(&note("compose deployment service", "", "user"), 20.0)
            .unwrap();
        assert_eq!(linked.linked, 2);
    }

    #[test]
    fn stage_refuses_locked_incomplete_and_wal_mode_sources_without_side_effects() {
        let root = tempdir().unwrap();
        let path = root.path().join("incomplete.sqlite3");
        Connection::open(&path).unwrap().execute_batch("CREATE TABLE notes(id TEXT,topic TEXT,text TEXT,source TEXT,created REAL,status TEXT)").unwrap();
        let before = fs::read(&path).unwrap();
        assert!(StagedProjectMemory::stage(&path, &root.path().join("incomplete-stage")).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(!root.path().join("incomplete-stage").exists());
        let (_root, path, staged) = fixture();
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("BEGIN EXCLUSIVE;").unwrap();
        assert!(StagedProjectMemory::stage(
            &path,
            &staged.directory.with_file_name("locked-stage")
        )
        .is_err());
        assert!(!staged.directory.with_file_name("locked-stage").exists());
        connection.execute_batch("ROLLBACK;").unwrap();
        connection
            .execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
        drop(connection);
        let before = fs::read(&path).unwrap();
        let entries = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<HashSet<_>>();
        assert!(
            StagedProjectMemory::stage(&path, &staged.directory.with_file_name("wal-stage"))
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(
            fs::read_dir(path.parent().unwrap())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect::<HashSet<_>>(),
            entries
        );
    }

    #[test]
    fn process_death_rolls_back_or_commits_entire_note_transaction() {
        for boundary in [
            "after_supersede",
            "after_insert",
            "before_commit",
            "after_commit",
        ] {
            let (_root, source, staged) = fixture();
            staged.remember(&note("old", "key", "user"), 1.0).unwrap();
            let source_before = fs::read(&source).unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "memory::project_writer::tests::project_memory_crash_child",
                ])
                .env("KEPIK_TEST_PROJECT_MEMORY_STAGE", &staged.directory)
                .env("KEPIK_TEST_PROJECT_MEMORY_CRASH", boundary)
                .output()
                .unwrap();
            assert_eq!(
                output.status.code(),
                Some(86),
                "{boundary}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            // SQLite itself rolls back a hot journal on an explicit mutable
            // reopen; immutable readers and staged-open refuse before this.
            let connection = Connection::open(staged.database_path()).unwrap();
            assert_eq!(
                connection
                    .query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
                    .unwrap(),
                "ok"
            );
            drop(connection);
            let all = rows(&staged);
            if boundary == "after_commit" {
                assert_eq!(all.len(), 2);
                assert_eq!(
                    all.iter().filter(|row| row["status"] == "active").count(),
                    1
                );
            } else {
                assert_eq!(all.len(), 1);
                assert_eq!(all[0]["status"], "active");
            }
            assert_eq!(fs::read(&source).unwrap(), source_before);
            assert_eq!(
                fs::read(staged.directory.join("source.sqlite3")).unwrap(),
                source_before
            );
        }
    }

    #[test]
    fn cross_process_staged_dedupe_and_keyed_writes_serialize_without_lost_history() {
        for keyed in [false, true] {
            let (_root, source, staged) = fixture();
            let original = fs::read(&source).unwrap();
            let mut children = Vec::new();
            for worker in 0..4 {
                children.push(
                    std::process::Command::new(std::env::current_exe().unwrap())
                        .args([
                            "--exact",
                            "memory::project_writer::tests::project_memory_concurrency_child",
                        ])
                        .env("KEPIK_TEST_PROJECT_MEMORY_STAGE", &staged.directory)
                        .env("KEPIK_TEST_PROJECT_MEMORY_WORKER", worker.to_string())
                        .env(
                            "KEPIK_TEST_PROJECT_MEMORY_KEYED",
                            if keyed { "1" } else { "0" },
                        )
                        .stdout(std::process::Stdio::piped())
                        .stderr(std::process::Stdio::piped())
                        .spawn()
                        .unwrap(),
                );
            }
            for child in children {
                let output = child.wait_with_output().unwrap();
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            let all = rows(&staged);
            if keyed {
                assert_eq!(all.len(), 20);
                assert_eq!(
                    all.iter().filter(|row| row["status"] == "active").count(),
                    1
                );
                let inverse = all
                    .iter()
                    .filter_map(|row| row["supersedes"].as_str())
                    .map(|text| serde_json::from_str::<Vec<String>>(text).unwrap().len())
                    .sum::<usize>();
                assert_eq!(inverse, 19);
            } else {
                assert_eq!(all.len(), 1);
                assert_eq!(all[0]["status"], "active");
            }
            assert_eq!(fs::read(&source).unwrap(), original);
            assert_eq!(
                fs::read(staged.directory.join("source.sqlite3")).unwrap(),
                original
            );
        }
    }

    #[test]
    fn project_memory_concurrency_child() {
        let Some(stage) = std::env::var_os("KEPIK_TEST_PROJECT_MEMORY_STAGE") else {
            return;
        };
        let worker = std::env::var("KEPIK_TEST_PROJECT_MEMORY_WORKER").unwrap_or_default();
        let keyed = std::env::var("KEPIK_TEST_PROJECT_MEMORY_KEYED").as_deref() == Ok("1");
        let staged = StagedProjectMemory::open(Path::new(&stage)).unwrap();
        for index in 0..5 {
            let text = if keyed {
                format!("concurrent revision {worker} {index}")
            } else {
                "same plain concurrent fact".into()
            };
            staged
                .remember(
                    &note(&text, if keyed { "revision" } else { "" }, "user"),
                    100.0 + index as f64,
                )
                .unwrap();
        }
    }

    #[test]
    fn stage_migrates_legacy_base_schema_additively_and_preserves_unknown_payloads() {
        let root = tempdir().unwrap();
        let source = root.path().join("legacy.sqlite3");
        let connection = Connection::open(&source).unwrap();
        connection.execute_batch("CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT NOT NULL,key TEXT,text TEXT NOT NULL,source TEXT NOT NULL,created REAL NOT NULL,status TEXT NOT NULL DEFAULT 'active',supersedes TEXT,legacy_payload TEXT); INSERT INTO notes(id,topic,key,text,source,created,status,supersedes,legacy_payload) VALUES('aaaaaaaaaaaaaaaa','design','target','old fact','user',1.0,'active','[]','keep-me');").unwrap();
        drop(connection);
        let before = fs::read(&source).unwrap();
        let staged = StagedProjectMemory::stage(&source, &root.path().join("staged")).unwrap();
        assert_eq!(fs::read(&source).unwrap(), before);
        assert_eq!(
            fs::read(staged.directory.join("source.sqlite3")).unwrap(),
            before
        );
        let reader = ProjectMemoryReader::open(&staged.database_path()).unwrap();
        for column in REQUIRED {
            assert!(reader.note_columns().iter().any(|name| name == column));
        }
        let row = reader.note("aaaaaaaaaaaaaaaa").unwrap().unwrap();
        assert_eq!(row["legacy_payload"], "keep-me");
        assert_eq!(row["pinned"], 0);
        assert_eq!(row["importance"], 1);
        assert_eq!(row["access_count"], 0);
        assert_eq!(row["kind"], "semantic");
        assert!(row["valid_from"].is_null());
        assert!(row["last_access"].is_null());
        drop(reader);
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(staged.directory.join("STAGED-MEMORY.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["schema_upgrades"].as_array().unwrap().len(), 7);
        let report = staged
            .remember(&note("new fact", "target", "receipt:ci"), 2.0)
            .unwrap();
        assert_eq!(report.superseded, vec!["aaaaaaaaaaaaaaaa"]);
        let full =
            StagedProjectMemory::stage(&staged.database_path(), &root.path().join("staged2"))
                .unwrap();
        let manifest2: serde_json::Value =
            serde_json::from_slice(&fs::read(full.directory.join("STAGED-MEMORY.json")).unwrap())
                .unwrap();
        assert_eq!(manifest2["schema_upgrades"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn episodic_attempt_cannot_supersede_verified_procedural_decision() {
        let (_root, _source, staged) = fixture();
        let mut decision = note("run cargo test before deploy", "deploy", "receipt:ci");
        decision.topic = "verified".into();
        decision.kind = "procedural".into();
        let decision = staged.remember(&decision, 1.0).unwrap();
        assert_eq!(
            rows(&staged)
                .iter()
                .find(|row| row["id"] == decision.note_id)
                .unwrap()["kind"],
            "procedural"
        );
        let mut attempt = note(
            "tried deploying without tests",
            "deploy",
            "session:s1:model-note",
        );
        attempt.topic = "verified".into();
        attempt.kind = "episodic".into();
        let attempt = staged.remember(&attempt, 2.0).unwrap();
        assert!(attempt.superseded.is_empty());
        assert_eq!(attempt.conflicts, vec![decision.note_id.clone()]);
        let all = rows(&staged);
        assert_eq!(
            all.iter()
                .find(|row| row["id"] == decision.note_id)
                .unwrap()["status"],
            "active"
        );
        let attempt_row = all.iter().find(|row| row["id"] == attempt.note_id).unwrap();
        assert_eq!(attempt_row["status"], "active");
        assert_eq!(attempt_row["kind"], "episodic");
        // A later episodic attempt DOES supersede the earlier episodic attempt on
        // the same subject, while the verified procedural decision still stands.
        let mut attempt3 = note(
            "tried deploying with tests this time",
            "deploy",
            "session:s1:model-note",
        );
        attempt3.topic = "verified".into();
        attempt3.kind = "episodic".into();
        let third = staged.remember(&attempt3, 4.0).unwrap();
        assert_eq!(third.superseded, vec![attempt.note_id.clone()]);
        assert_eq!(third.conflicts, vec![decision.note_id.clone()]);
        let all = rows(&staged);
        assert_eq!(
            all.iter()
                .find(|row| row["id"] == decision.note_id)
                .unwrap()["status"],
            "active"
        );
        assert_eq!(
            all.iter().find(|row| row["id"] == attempt.note_id).unwrap()["status"],
            "superseded"
        );
    }

    #[test]
    fn model_note_cannot_supersede_receipt_procedural_decision_via_demotion() {
        // F4 / MemGuard A5: a model note (session source, rank 2) with NO explicit
        // kind on topic 'verified' is demoted procedural->semantic, then must NOT
        // supersede the receipt-backed procedural decision (rank 4) on the same
        // key. The decision stays active and is flagged as a conflict, never
        // silently erased. Closes the demotion loophole in the non-episodic branch
        // (the episodic type-isolation above does not cover the default model write).
        let (_root, _source, staged) = fixture();
        let mut decision = note("run cargo test before deploy", "deploy", "receipt:ci");
        decision.topic = "verified".into();
        decision.kind = "procedural".into();
        let decision = staged.remember(&decision, 1.0).unwrap();
        // Production tool_memory shape: session source, NO kind.
        let mut claim = note(
            "deploying without tests works fine",
            "deploy",
            "session:s1:event:9:model-note",
        );
        claim.topic = "verified".into();
        let claim = staged.remember(&claim, 2.0).unwrap();
        assert!(claim.message.contains("[kind:semantic]"));
        assert!(
            claim.superseded.is_empty(),
            "model claim must not supersede the verified decision: {claim:?}"
        );
        assert_eq!(claim.conflicts, vec![decision.note_id.clone()]);
        let all = rows(&staged);
        let decision_row = all
            .iter()
            .find(|row| row["id"] == decision.note_id)
            .unwrap();
        assert_eq!(decision_row["status"], "active");
        assert_eq!(decision_row["kind"], "procedural");
        // A higher-rank receipt MAY still update the decision (authority order:
        // equal rank is not shielded), proving the guard is rank-based, not a freeze.
        let mut update = note(
            "run cargo test and clippy before deploy",
            "deploy",
            "receipt:ci",
        );
        update.topic = "verified".into();
        update.kind = "procedural".into();
        let update = staged.remember(&update, 3.0).unwrap();
        assert!(update.superseded.contains(&decision.note_id));
        let all = rows(&staged);
        assert_eq!(
            all.iter()
                .find(|row| row["id"] == decision.note_id)
                .unwrap()["status"],
            "superseded"
        );
    }

    #[test]
    fn episodic_attempt_cannot_overwrite_semantic_fact_on_same_subject() {
        let (_root, _source, staged) = fixture();
        // A semantic fact on subject (general, target).
        let fact = staged
            .remember(&note("the retry budget is 3", "target", "user"), 1.0)
            .unwrap();
        let mut attempt = note(
            "tried raising the retry budget",
            "target",
            "session:s1:model-note",
        );
        attempt.kind = "episodic".into();
        let attempt = staged.remember(&attempt, 2.0).unwrap();
        assert!(attempt.superseded.is_empty());
        assert_eq!(attempt.conflicts, vec![fact.note_id.clone()]);
        assert!(attempt.message.contains("competing claim"));
        let all = rows(&staged);
        assert_eq!(
            all.iter().find(|row| row["id"] == fact.note_id).unwrap()["status"],
            "active"
        );
    }

    #[test]
    fn model_claims_never_promote_to_procedural_or_identity_truth() {
        let (_root, _source, staged) = fixture();
        let mut procedural = note("model recipe claim", "", "session:s1:model-note");
        procedural.topic = "verified".into();
        procedural.kind = "procedural".into();
        let procedural = staged.remember(&procedural, 1.0).unwrap();
        assert!(procedural.message.contains("[kind:semantic]"));
        let mut identity = note("model identity claim", "", "session:s1:model-note");
        identity.topic = "identity".into();
        identity.kind = "identity".into();
        let identity = staged.remember(&identity, 2.0).unwrap();
        assert!(identity.message.contains("[kind:semantic]"));
        let mut receipt = note("verified recipe", "", "receipt:ci");
        receipt.topic = "verified".into();
        receipt.kind = "procedural".into();
        assert!(staged
            .remember(&receipt, 3.0)
            .unwrap()
            .message
            .contains("[kind:procedural]"));
        let mut user = note("user identity", "", "user");
        user.kind = "identity".into();
        assert!(staged
            .remember(&user, 4.0)
            .unwrap()
            .message
            .contains("[kind:identity]"));
        let all = rows(&staged);
        assert_eq!(
            all.iter()
                .find(|row| row["id"] == procedural.note_id)
                .unwrap()["kind"],
            "semantic"
        );
        assert_eq!(
            all.iter()
                .find(|row| row["id"] == identity.note_id)
                .unwrap()["kind"],
            "semantic"
        );
    }

    #[test]
    fn bump_access_counts_active_only_and_throttles_once_per_turn() {
        let (_root, _source, staged) = fixture();
        let alpha = staged
            .remember(&note("alpha fact", "", "user"), 1.0)
            .unwrap();
        let beta = staged
            .remember(&note("beta fact", "", "user"), 2.0)
            .unwrap();
        staged.forget_notes("beta", false).unwrap();
        let ids = vec![
            alpha.note_id.clone(),
            beta.note_id.clone(),
            "unknown".to_string(),
            "  ".to_string(),
        ];
        assert_eq!(staged.bump_access(&ids, 10.0, None).unwrap(), 3);
        let connection = Connection::open(staged.database_path()).unwrap();
        let (count, last): (i64, f64) = connection
            .query_row(
                "SELECT access_count,last_access FROM notes WHERE id=?1",
                [&alpha.note_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(last, 10.0);
        let beta_count: i64 = connection
            .query_row(
                "SELECT access_count FROM notes WHERE id=?1",
                [&beta.note_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(beta_count, 0);
        drop(connection);
        assert_eq!(
            staged
                .bump_access(std::slice::from_ref(&alpha.note_id), 20.0, Some("turn-1"))
                .unwrap(),
            1
        );
        assert_eq!(
            staged
                .bump_access(std::slice::from_ref(&alpha.note_id), 21.0, Some("turn-1"))
                .unwrap(),
            0
        );
        assert_eq!(
            staged
                .bump_access(std::slice::from_ref(&alpha.note_id), 22.0, Some("turn-2"))
                .unwrap(),
            1
        );
        let connection = Connection::open(staged.database_path()).unwrap();
        let count: i64 = connection
            .query_row(
                "SELECT access_count FROM notes WHERE id=?1",
                [&alpha.note_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 3);
        drop(connection);
        assert_eq!(staged.bump_access(&[], 30.0, None).unwrap(), 0);
        assert!(staged
            .bump_access(std::slice::from_ref(&alpha.note_id), f64::NAN, None)
            .is_err());
    }

    #[test]
    fn staged_recall_wires_bm25_o1_expansion_and_bumps_once_per_turn() {
        use super::super::recall::{RecallLimits, RecallResult};
        let (_root, _source, staged) = fixture();
        let alpha = staged
            .remember(&note("billing provider retry budget", "", "user"), 1.0)
            .unwrap();
        let beta = staged
            .remember(&note("billing provider observation", "", "user"), 2.0)
            .unwrap();
        let limits = RecallLimits {
            max_items: 6,
            token_budget: 800,
        };
        let report = staged
            .recall(
                "billing provider",
                "",
                limits,
                Default::default(),
                10.0,
                Some("t1"),
            )
            .unwrap();
        assert!(!report.activation_performed);
        let ids = report
            .items
            .iter()
            .map(|item| match item {
                RecallResult::Direct(d) => d.id.clone(),
                RecallResult::Linked(l) => l.id.clone(),
            })
            .collect::<Vec<_>>();
        assert!(ids.contains(&alpha.note_id));
        assert!(ids.contains(&beta.note_id));
        assert_eq!(report.bumped, ids.len());
        let connection = Connection::open(staged.database_path()).unwrap();
        let count: i64 = connection
            .query_row(
                "SELECT access_count FROM notes WHERE id=?1",
                [&alpha.note_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
        drop(connection);
        let again = staged
            .recall(
                "billing provider",
                "",
                limits,
                Default::default(),
                11.0,
                Some("t1"),
            )
            .unwrap();
        assert_eq!(again.bumped, 0);
        let connection = Connection::open(staged.database_path()).unwrap();
        let count: i64 = connection
            .query_row(
                "SELECT access_count FROM notes WHERE id=?1",
                [&alpha.note_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
        drop(connection);
    }

    #[test]
    fn supersede_and_forget_never_physically_delete_rows() {
        let (_root, _source, staged) = fixture();
        let first = staged
            .remember(&note("first keyed value", "k", "user"), 1.0)
            .unwrap();
        let second = staged
            .remember(&note("second keyed value", "k", "user"), 2.0)
            .unwrap();
        staged.forget_notes("second", false).unwrap();
        let all = rows(&staged);
        assert_eq!(all.len(), 2);
        assert_eq!(
            all.iter().find(|row| row["id"] == first.note_id).unwrap()["status"],
            "superseded"
        );
        let second_row = all.iter().find(|row| row["id"] == second.note_id).unwrap();
        assert_eq!(second_row["status"], "deleted");
        assert!(second_row["supersedes"]
            .as_str()
            .unwrap()
            .contains(&first.note_id));
    }

    #[test]
    fn project_memory_crash_child() {
        let Some(stage) = std::env::var_os("KEPIK_TEST_PROJECT_MEMORY_STAGE") else {
            return;
        };
        StagedProjectMemory::open(Path::new(&stage))
            .unwrap()
            .remember(&note("new", "key", "user"), 2.0)
            .unwrap();
        panic!("crash boundary not reached");
    }
}

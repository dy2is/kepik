//! Read-only project-memory data boundary for staged conversion validation.
//!
//! SQLite is already language-neutral storage. Rust must preserve the project
//! namespace, named columns, unknown fields and historical rows before adding
//! the M5 ranking/write policy. This reader never creates or upgrades a store.
use rusqlite::{types::ValueRef, Connection, OpenFlags, Params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha1::{Digest, Sha1};
use std::collections::HashSet;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

pub struct ProjectMemoryReader {
    connection: Connection,
    database: PathBuf,
    columns: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectMemoryNamespace {
    pub project_root: PathBuf,
    pub database: PathBuf,
    pub legacy_markdown: Vec<PathBuf>,
    pub exists: bool,
    pub mutation_performed: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContextMessage {
    pub role: String,
    pub text: String,
    /// F6a1: the PAGER-shaped rich fields (`memory/pager.rs` `PagerMessage`).
    /// Copied verbatim by the `ContextAssembler` history push, the degradation
    /// rebuild and the h130 observed view; `None` never serializes and old
    /// wire shapes (two-key objects) deserialize with all defaults, so the
    /// staged probe consumer keeps reading pre-F6a1 corpora unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_signature: Option<String>,
}

/// Resolve Python's project-scoped memory namespace without creating it or
/// opening a global fallback database. This is deliberately inventory-only.
pub fn inspect_project_memory_namespace(
    kepik_home: &Path,
    cwd: &Path,
) -> io::Result<ProjectMemoryNamespace> {
    let cwd = std::fs::canonicalize(cwd)?;
    let normalized = if cfg!(windows) {
        cwd.to_string_lossy().to_lowercase()
    } else {
        cwd.to_string_lossy().into_owned()
    };
    let basename = cwd
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("root");
    let mut safe = basename
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '-'
            }
        })
        .take(32)
        .collect::<String>();
    if safe.is_empty() {
        safe = "root".into();
    }
    let digest = format!("{:x}", Sha1::digest(normalized.as_bytes()));
    let root = kepik_home
        .join("memory")
        .join(format!("{safe}-{}", &digest[..6]));
    let database = root.join("memory.sqlite3");
    let mut markdown = Vec::new();
    if root.is_dir() {
        for path in [root.join("project.md")]
            .into_iter()
            .chain(recursive_markdown(&root.join("atoms")))
            .chain(recursive_markdown(&root.join("scenarios")))
        {
            if path.is_file() {
                markdown.push(path);
            }
        }
    }
    markdown.sort();
    Ok(ProjectMemoryNamespace {
        project_root: root.clone(),
        database,
        legacy_markdown: markdown,
        exists: root.is_dir(),
        mutation_performed: false,
    })
}

fn recursive_markdown(root: &Path) -> Vec<PathBuf> {
    fn visit(path: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(path) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.file_type().is_symlink() {
                continue;
            }
            if metadata.is_dir() {
                visit(&path, out)
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("md") {
                out.push(path)
            }
        }
    }
    let mut output = Vec::new();
    if root.is_dir() {
        visit(root, &mut output)
    }
    output
}

impl ProjectMemoryReader {
    /// Select an existing converted project by the explicit conversion manifest.
    /// No namespace recomputation or global fallback is permitted at runtime.
    pub fn open_converted(root: &Path, project: &Path) -> io::Result<Self> {
        let root = std::fs::canonicalize(root)?;
        let project = std::fs::canonicalize(project)?;
        if !std::fs::symlink_metadata(root.join("MIGRATION.json"))?.is_file() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "conversion manifest must be a regular file",
            ));
        }
        let manifest: crate::native_journal::RootMigrationManifest =
            serde_json::from_slice(&std::fs::read(root.join("MIGRATION.json"))?)
                .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
        if manifest.schema != "kepik.rust.root-migration/1" {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "unsupported conversion manifest",
            ));
        }
        let mut candidates = manifest
            .project_memory_mappings
            .iter()
            .filter(|mapping| Path::new(&mapping.native_project_root) == project)
            .map(|mapping| mapping.database_path.as_str())
            .collect::<Vec<_>>();
        candidates.sort_unstable();
        candidates.dedup();
        if candidates.len() != 1 {
            return Err(io::Error::new(ErrorKind::NotFound,
                "converted project memory has no unique explicit mapping; no fallback database was opened"));
        }
        let relative = Path::new(candidates[0]);
        if relative
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "converted memory path is invalid",
            ));
        }
        let database = std::fs::canonicalize(root.join(relative))?;
        if !database.starts_with(&root) {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "converted memory database escapes root",
            ));
        }
        Self::open(&database)
    }

    /// The caller selects a copied project database, not a global KEPIK_HOME DB.
    /// An existing project-shaped notes table is mandatory. Prototype
    /// title/content stores require a separate explicit mapping.
    pub fn open(database: &Path) -> io::Result<Self> {
        if !std::fs::symlink_metadata(database)?.is_file() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "project memory must be a regular SQLite file",
            ));
        }
        let database = std::fs::canonicalize(database)?;
        let wal = database.with_file_name(format!(
            "{}-wal",
            database.file_name().unwrap().to_string_lossy()
        ));
        match std::fs::metadata(&wal) {
            Ok(metadata) if metadata.len() > 0 => {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "project memory has an uncheckpointed WAL; snapshot it before immutable reads",
                ))
            }
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let uri = format!(
            "file:{}?mode=ro&immutable=1",
            urlencoding::encode(&database.to_string_lossy())
        );
        let connection = Connection::open_with_flags(
            uri,
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_URI
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(sql_error)?;
        let columns = connection
            .prepare("PRAGMA table_info(notes)")
            .map_err(sql_error)?
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(sql_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql_error)?;
        let known = columns.iter().map(String::as_str).collect::<HashSet<_>>();
        if !["id", "topic", "text", "source", "created", "status"]
            .iter()
            .all(|column| known.contains(column))
        {
            return Err(io::Error::new(ErrorKind::InvalidData,
                "database is not attributed project memory; no implicit prototype schema conversion is allowed"));
        }
        let integrity: String = connection
            .query_row("PRAGMA quick_check(1)", [], |row| row.get(0))
            .map_err(sql_error)?;
        if integrity != "ok" {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "project memory integrity check failed",
            ));
        }
        Ok(Self {
            connection,
            database,
            columns,
        })
    }

    pub fn database_path(&self) -> &Path {
        &self.database
    }
    pub fn note_columns(&self) -> &[String] {
        &self.columns
    }

    /// Preserve source columns as named values, with no status/text conversion.
    /// The deterministic ID order is for migration reports, not ranking parity.
    pub fn all_notes(&self) -> io::Result<Vec<Map<String, Value>>> {
        self.query_rows("SELECT * FROM notes ORDER BY id")
    }

    /// Python `pinned_notes()` projection. Only the explicit columns used by
    /// the protected context block are exposed, in newest-created order.
    pub fn pinned_notes(&self) -> io::Result<Vec<Map<String, Value>>> {
        self.query_rows("SELECT id,topic,key,text,source,kind,pinned,created,valid_from FROM notes WHERE status='active' AND pinned=1 ORDER BY created DESC")
    }

    /// Python `MemoryTree.find(as_of=...)` compatibility: deleted rows are
    /// excluded, while active/superseded rows whose validity window contains
    /// the explicit Unix timestamp remain queryable. No current clock is read.
    pub fn notes_as_of(
        &self,
        as_of: f64,
        topic: Option<&str>,
        key: Option<&str>,
    ) -> io::Result<Vec<Map<String, Value>>> {
        self.find_notes(topic, key, 50, &[], Some(as_of))
    }

    /// Exact, unranked `MemoryTree.find` projection. An empty status list means
    /// active-only. Historical queries ignore statuses, use [from, until), and
    /// always exclude deleted rows. All filter values are bound SQL parameters;
    /// the limit is applied in SQL, not after unbounded materialization.
    pub fn find_notes(
        &self,
        topic: Option<&str>,
        key: Option<&str>,
        limit: i64,
        statuses: &[&str],
        as_of: Option<f64>,
    ) -> io::Result<Vec<Map<String, Value>>> {
        if limit <= 0 {
            return Ok(Vec::new());
        }
        let mut params = Vec::<rusqlite::types::Value>::new();
        let mut sql = String::from("SELECT * FROM notes WHERE ");
        if let Some(as_of) = as_of {
            if !as_of.is_finite() {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    "as_of must be finite",
                ));
            }
            sql.push_str("status != 'deleted' AND (valid_from IS NULL OR valid_from <= ?) AND (superseded_at IS NULL OR superseded_at > ?)");
            params.extend([as_of.into(), as_of.into()]);
        } else {
            let statuses = if statuses.is_empty() {
                &["active"]
            } else {
                statuses
            };
            sql.push_str("status IN (");
            sql.push_str(&vec!["?"; statuses.len()].join(","));
            sql.push(')');
            params.extend(statuses.iter().map(|status| (*status).to_owned().into()));
        }
        for (name, value) in [("topic", topic), ("key", key)] {
            if let Some(value) = value {
                sql.push_str(&format!(" AND {name}=?"));
                params.push(value.to_owned().into());
            }
        }
        sql.push_str(" ORDER BY created DESC LIMIT ?");
        params.push(limit.into());
        self.query_rows_params(&sql, rusqlite::params_from_iter(params))
    }

    /// Read-only active-note search. This deliberately does not claim the full
    /// MemoryTree.search contract: legacy Markdown corpus and its renderer are
    /// separate work. Stable ties follow Python's created-DESC insertion order,
    /// not migration inventory's ID order. All settings/clock inputs are explicit.
    pub fn search_active_notes(
        &self,
        query: &str,
        max_results: usize,
        options: super::recall::RecallOptions,
    ) -> io::Result<Vec<ProjectNoteHit>> {
        let rows =
            self.query_rows("SELECT * FROM notes WHERE status='active' ORDER BY created DESC")?;
        let exact = query.trim().strip_prefix("note:").unwrap_or(query.trim());
        if (16..=64).contains(&exact.len())
            && exact
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            if let Some(row) = rows
                .iter()
                .find(|row| row.get("id").and_then(Value::as_str) == Some(exact))
            {
                // Python exact-ID lookup precedes ranked limits and matches
                // active rows only; it needs no body/query lexical overlap.
                return Ok(vec![ProjectNoteHit {
                    row: row.clone(),
                    score: None,
                    exact_id: true,
                }]);
            }
        }
        let mut index = super::recall::Bm25Index::default();
        let docs = rows
            .iter()
            .map(|row| {
                let text_field = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or("");
                let number = |key: &str| row.get(key).and_then(Value::as_f64).unwrap_or(0.0);
                let integer = |key: &str, default: i32| {
                    row.get(key)
                        .and_then(Value::as_i64)
                        .map(|value| value.clamp(i32::MIN as i64, i32::MAX as i64) as i32)
                        .unwrap_or(default)
                };
                super::recall::RecallDoc {
                    id: text_field("id").into(),
                    text: format!(
                        "[{}] {} [source:{}]",
                        text_field("topic"),
                        text_field("text"),
                        text_field("source")
                    ),
                    tokens: Vec::new(),
                    pinned: integer("pinned", 0) != 0,
                    ts: if number("last_access") != 0.0 {
                        number("last_access")
                    } else {
                        number("created")
                    },
                    source: format!("note:{}", text_field("id")),
                    importance: integer("importance", 1),
                    access_count: integer("access_count", 0),
                    kind: row
                        .get("kind")
                        .and_then(Value::as_str)
                        .filter(|kind| !kind.is_empty())
                        .unwrap_or("semantic")
                        .into(),
                    half_life_s: None,
                }
            })
            .collect();
        index.build(docs);
        let ranked = index.search(query, options);
        Ok(ranked
            .into_iter()
            .take(max_results)
            .filter_map(|hit| {
                rows.iter()
                    .find(|row| row.get("id").and_then(Value::as_str) == Some(&hit.id))
                    .map(|row| ProjectNoteHit {
                        row: row.clone(),
                        score: Some(hit.score),
                        exact_id: false,
                    })
            })
            .collect())
    }

    pub fn search_project_memory(
        &self,
        query: &str,
        max_results: usize,
        options: super::recall::RecallOptions,
    ) -> io::Result<Vec<ProjectMemoryHit>> {
        let rows =
            self.query_rows("SELECT * FROM notes WHERE status='active' ORDER BY created DESC")?;
        let exact = query.trim().strip_prefix("note:").unwrap_or(query.trim());
        if (16..=64).contains(&exact.len())
            && exact
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            if let Some(row) = rows
                .iter()
                .find(|row| row.get("id").and_then(Value::as_str) == Some(exact))
            {
                return Ok(vec![ProjectMemoryHit {
                    id: format!("note:{exact}"),
                    text: format!(
                        "[{}] {} [source:{}]",
                        row.get("topic").and_then(Value::as_str).unwrap_or(""),
                        row.get("text").and_then(Value::as_str).unwrap_or(""),
                        row.get("source").and_then(Value::as_str).unwrap_or("")
                    ),
                    source: format!("note:{exact}"),
                    score: None,
                    exact_id: true,
                    kind: row
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("semantic")
                        .into(),
                }]);
            }
        }
        let mut docs = rows
            .iter()
            .map(|row| {
                let id = row.get("id").and_then(Value::as_str).unwrap_or("");
                super::recall::RecallDoc {
                    id: format!("note:{id}"),
                    text: format!(
                        "[{}] {} [source:{}]",
                        row.get("topic").and_then(Value::as_str).unwrap_or(""),
                        row.get("text").and_then(Value::as_str).unwrap_or(""),
                        row.get("source").and_then(Value::as_str).unwrap_or("")
                    ),
                    tokens: Vec::new(),
                    pinned: row.get("pinned").and_then(Value::as_i64).unwrap_or(0) != 0,
                    ts: row
                        .get("last_access")
                        .and_then(Value::as_f64)
                        .filter(|timestamp| *timestamp != 0.0)
                        .or_else(|| row.get("created").and_then(Value::as_f64))
                        .unwrap_or(0.0),
                    source: format!("note:{id}"),
                    importance: row.get("importance").and_then(Value::as_i64).unwrap_or(1) as i32,
                    access_count: row.get("access_count").and_then(Value::as_i64).unwrap_or(0)
                        as i32,
                    kind: row
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("semantic")
                        .into(),
                    half_life_s: None,
                }
            })
            .collect::<Vec<_>>();
        let base = self.database.parent().ok_or_else(|| {
            io::Error::new(ErrorKind::InvalidData, "project memory has no parent")
        })?;
        let markdown_root = base.to_path_buf();
        for path in [base.join("project.md")]
            .into_iter()
            .chain(recursive_markdown(&base.join("atoms")))
            .chain(recursive_markdown(&base.join("scenarios")))
        {
            let metadata = match std::fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if !metadata.is_file() || metadata.file_type().is_symlink() {
                continue;
            }
            let contents = String::from_utf8_lossy(&std::fs::read(&path)?).into_owned();
            for (line_number, line) in contents.lines().enumerate() {
                if line.contains("<!-- deleted") || line.contains("<!-- superseded") {
                    continue;
                }
                let relative = path.strip_prefix(&markdown_root).map_err(|_| {
                    io::Error::new(
                        ErrorKind::PermissionDenied,
                        "legacy Markdown path escaped project memory root",
                    )
                })?;
                let relative = relative
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                docs.push(super::recall::RecallDoc {
                    id: format!("legacy:{relative}:{}", line_number + 1),
                    text: line.into(),
                    tokens: Vec::new(),
                    pinned: false,
                    ts: 0.0,
                    source: "legacy".into(),
                    importance: 1,
                    access_count: 0,
                    kind: String::new(),
                    half_life_s: None,
                });
            }
        }
        let mut index = super::recall::Bm25Index::default();
        index.build(docs.clone());
        let ranked = index.search(query, options);
        Ok(ranked
            .into_iter()
            .take(max_results)
            .filter_map(|hit| {
                docs.iter()
                    .find(|doc| doc.id == hit.id)
                    .map(|doc| ProjectMemoryHit {
                        id: doc.id.clone(),
                        text: doc.text.clone(),
                        source: doc.source.clone(),
                        score: Some(hit.score),
                        exact_id: false,
                        kind: doc.kind.clone(),
                    })
            })
            .collect())
    }

    /// Deterministic hot-path recall over the attributed active notes, wiring
    /// the pure `recall.rs` BM25 + O1 anti-circularity filter + capped labelled
    /// one-hop expansion to this store. Atoms follow Python `context._atom_entries`
    /// (raw note id, stripped plain text, source column, last_access||created
    /// recency seat, write-time importance/access/kind); empty-text and
    /// `dead-end` atoms are lookup-only and never auto-recalled (h161). When the
    /// caller supplies no decay map the per-kind defaults apply (procedural and
    /// identity never decay). Read-only: access statistics are bumped by the
    /// staged writer, never here. Zero model calls.
    pub fn recall_notes(
        &self,
        query: &str,
        context: &str,
        limits: super::recall::RecallLimits,
        mut options: super::recall::RecallOptions,
    ) -> io::Result<Vec<super::recall::RecallResult>> {
        if options.decay_map.is_empty() {
            options.decay_map = super::recall::default_kind_decay_map();
        }
        let atoms = self.recall_atoms()?;
        Ok(super::recall::recall_with_expansion(
            query,
            &atoms,
            &[],
            context,
            limits,
            options,
            |id| {
                let neighbours = self.top_links(id, 1)?;
                Ok(neighbours
                    .iter()
                    .filter(|row| row.get("topic").and_then(Value::as_str) != Some("dead-end"))
                    .filter_map(recall_atom_doc)
                    .collect())
            },
        ))
    }

    /// F4c additive seam (read-only): the active recall atoms in the SAME order
    /// and shape `recall_notes` uses (created DESC, dead-end filtered, via the
    /// shared `recall_atom_doc` mapping). The ContextAssembler composes these
    /// with the session ledger itself (`recall_with_expansion` takes both
    /// corpora); the facade previously dropped the ledger (`ledger=&[]`), so
    /// the assembler needs the raw atoms. Never bumps access (C14).
    pub fn recall_atoms(&self) -> io::Result<Vec<super::recall::RecallDoc>> {
        let rows =
            self.query_rows("SELECT * FROM notes WHERE status='active' ORDER BY created DESC")?;
        Ok(rows
            .iter()
            .filter(|row| row.get("topic").and_then(Value::as_str) != Some("dead-end"))
            .filter_map(recall_atom_doc)
            .collect())
    }

    /// F4c additive seam (read-only): the top linked neighbours of a note as
    /// recall atoms (the 1-hop expansion feed, `top_links` per=1 in the wiring).
    /// Active-only via `top_links`; empty bodies yield none. Never bumps access.
    pub fn linked_atoms(
        &self,
        note_id: &str,
        per: i64,
    ) -> io::Result<Vec<super::recall::RecallDoc>> {
        Ok(self
            .top_links(note_id, per)?
            .iter()
            .filter(|row| row.get("topic").and_then(Value::as_str) != Some("dead-end"))
            .filter_map(recall_atom_doc)
            .collect())
    }

    /// Python `MemoryTree.reconcile` resolution view: rank active claims
    /// (pinned, source authority, newest), elide normalized duplicates, FLAG
    /// competing claims rather than silently picking a winner, mark non-pinned
    /// state claims older than 30 days, and render the keyed bitemporal history
    /// windows. Raw rows are never modified (I7). The clock is explicit.
    pub fn reconcile(&self, topic: &str, now: f64) -> io::Result<String> {
        if !now.is_finite() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "reconcile clock must be finite",
            ));
        }
        let rows = self.query_rows_params(
            "SELECT * FROM notes WHERE status='active' AND topic=?1 ORDER BY created DESC",
            [topic],
        )?;
        if rows.is_empty() {
            return Ok(format!("No attributed claims for topic \"{topic}\"."));
        }
        let rank = |row: &Map<String, Value>| {
            (
                row.get("pinned").and_then(Value::as_i64).unwrap_or(0),
                i64::from(super::project_writer::source_rank(
                    row.get("source").and_then(Value::as_str).unwrap_or(""),
                )),
                row.get("created").and_then(Value::as_f64).unwrap_or(0.0),
            )
        };
        let mut ranked = rows;
        ranked.sort_by(|left, right| {
            let (a, b) = (rank(left), rank(right));
            b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(b.2.total_cmp(&a.2))
        });
        let mut seen = HashSet::new();
        let mut current = Vec::new();
        let mut elided = Vec::new();
        for row in ranked {
            let key = reconcile_norm(row.get("text").and_then(Value::as_str).unwrap_or(""));
            if seen.insert(key) {
                current.push(row);
            } else {
                elided.push(row);
            }
        }
        let mut lines = Vec::new();
        if current.len() > 1 {
            lines.push(format!(
                "\u{26a0} {} competing claims for \"{topic}\" \u{2014} verify before relying ({} duplicate elided). To resolve: remember(corrected_text, topic=\"{topic}\", key=<shared_key>) then forget the losers:",
                current.len(),
                elided.len()
            ));
        } else {
            lines.push(format!(
                "Attributed claims for \"{topic}\" (current; {} duplicate elided):",
                elided.len()
            ));
        }
        for row in &current {
            let kind = row
                .get("kind")
                .and_then(Value::as_str)
                .filter(|kind| !kind.is_empty())
                .unwrap_or("semantic");
            let id = row.get("id").and_then(Value::as_str).unwrap_or("");
            let text = row.get("text").and_then(Value::as_str).unwrap_or("");
            let source = row.get("source").and_then(Value::as_str).unwrap_or("");
            let ts = validity_seat(row);
            let pinned = row.get("pinned").and_then(Value::as_i64).unwrap_or(0) != 0;
            let age = if ts != 0.0 && !pinned && (now - ts) > 30.0 * 86400.0 {
                format!(" [as of {}]", reconcile_date(ts)?)
            } else {
                String::new()
            };
            lines.push(format!("note:{id} [{kind}] {text} [source:{source}]{age}"));
        }
        if !elided.is_empty() {
            lines.push("Elided as duplicate/lower-rank (recoverable via history):".into());
            for row in &elided {
                let id = row.get("id").and_then(Value::as_str).unwrap_or("");
                let text = row
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .chars()
                    .take(80)
                    .collect::<String>();
                let source = row.get("source").and_then(Value::as_str).unwrap_or("");
                lines.push(format!("  ~ note:{id}: {text} [source:{source}]"));
            }
        }
        let history = self.query_rows_params(
            "SELECT * FROM notes WHERE topic=?1 AND status='superseded' AND superseded_at IS NOT NULL ORDER BY superseded_at DESC LIMIT 8",
            [topic],
        )?;
        if !history.is_empty() {
            lines.push("History (keyed supersedes \u{2014} as-of questions answerable):".into());
            for row in &history {
                let id = row.get("id").and_then(Value::as_str).unwrap_or("");
                let from = reconcile_date(validity_seat(row))?;
                let until = reconcile_date(
                    row.get("superseded_at")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0),
                )?;
                let text = row
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .chars()
                    .take(70)
                    .collect::<String>();
                lines.push(format!(
                    "  ~ note:{id} was true {from} \u{2192} {until} ({text})"
                ));
            }
        }
        Ok(lines.join("\n"))
    }

    pub fn note(&self, id: &str) -> io::Result<Option<Map<String, Value>>> {
        let mut statement = self
            .connection
            .prepare("SELECT * FROM notes WHERE id=?1")
            .map_err(sql_error)?;
        let names = statement
            .column_names()
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>();
        let mut rows = statement.query([id]).map_err(sql_error)?;
        let Some(row) = rows.next().map_err(sql_error)? else {
            return Ok(None);
        };
        decode_row(row, &names).map(Some)
    }

    pub fn all_links(&self) -> io::Result<Vec<Map<String, Value>>> {
        let exists: bool = self
            .connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='links')",
                [],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        if !exists {
            return Ok(Vec::new());
        }
        let columns = self
            .connection
            .prepare("PRAGMA table_info(links)")
            .map_err(sql_error)?
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(sql_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql_error)?;
        if !["src", "dst", "score", "created"]
            .iter()
            .all(|name| columns.iter().any(|column| column == name))
        {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "project memory links schema requires explicit review",
            ));
        }
        self.query_rows("SELECT * FROM links ORDER BY src,dst")
    }

    /// Python's active one-hop neighbour lookup in either edge direction.
    /// Link rows themselves are never removed; inactive neighbours are filtered
    /// at query time. Equal-score order follows the same SQLite query order as
    /// Python rather than an invented timestamp or ID tie-breaker.
    pub fn top_links(&self, note_id: &str, per: i64) -> io::Result<Vec<Map<String, Value>>> {
        if note_id.is_empty() {
            return Ok(Vec::new());
        }
        let rows = self.query_rows_params(
            "SELECT l.src AS src, l.dst AS dst, l.score AS score, n.*
             FROM links l JOIN notes n ON n.id = (CASE WHEN l.src = ?1 THEN l.dst ELSE l.src END)
             WHERE (l.src = ?2 OR l.dst = ?3) AND n.status = 'active'
             ORDER BY l.score DESC",
            rusqlite::params![note_id, note_id, note_id],
        )?;
        let mut seen = HashSet::new();
        let mut output = Vec::new();
        for mut row in rows {
            let id = row.get("id").and_then(Value::as_str).ok_or_else(|| {
                io::Error::new(ErrorKind::InvalidData, "linked note ID must be text")
            })?;
            if !seen.insert(id.to_owned()) {
                continue;
            }
            let score = row.remove("score").ok_or_else(|| {
                io::Error::new(ErrorKind::InvalidData, "linked note score is absent")
            })?;
            row.insert("link_score".into(), score);
            output.push(row);
            // Python appends before checking `per`: even a nonpositive limit
            // returns one matching neighbour. Keep this quirk explicit.
            if per <= 0 || output.len() as u64 >= per as u64 {
                break;
            }
        }
        Ok(output)
    }

    fn query_rows(&self, sql: &str) -> io::Result<Vec<Map<String, Value>>> {
        self.query_rows_params(sql, [])
    }

    fn query_rows_params<P: Params>(
        &self,
        sql: &str,
        params: P,
    ) -> io::Result<Vec<Map<String, Value>>> {
        let mut statement = self.connection.prepare(sql).map_err(sql_error)?;
        let names = statement
            .column_names()
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>();
        let mut rows = statement.query(params).map_err(sql_error)?;
        let mut output = Vec::new();
        while let Some(row) = rows.next().map_err(sql_error)? {
            output.push(decode_row(row, &names)?);
        }
        Ok(output)
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct ProjectNoteHit {
    /// Named row values preserve unknown and provenance columns.
    pub row: Map<String, Value>,
    pub score: Option<f64>,
    pub exact_id: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct ProjectMemoryHit {
    pub id: String,
    pub text: String,
    pub source: String,
    pub score: Option<f64>,
    pub exact_id: bool,
    pub kind: String,
}

/// Pure protected-pin projection. This returns a new message vector only; it
/// does not open SQLite, inject into the engine, or claim the daemon owns
/// context assembly. `cap` is caller-derived and clamped like Python's block.
pub fn project_pinned_facts(
    view: &[ContextMessage],
    rows: &[Map<String, Value>],
    cap: i64,
) -> Vec<ContextMessage> {
    let protected_head = view.first().is_some_and(|message| {
        let text = message.text.trim_start();
        text.starts_with("<work-anchor ") || text.starts_with("<work-state")
    });
    let head = usize::from(protected_head);
    project_pinned_facts_seated(view, rows, cap, head)
}

/// F4c additive seam: the same pin projection with an EXPLICIT seat index.
/// The `view[0]` heuristic above fails in the Tier-0 layout (tools-as-text is
/// `view[0]`, the anchor is `prefix.messages()[2]`), so the ContextAssembler
/// seats pins at `static_prefix_len()` — right AFTER the anchor, never before
/// the frozen prefix (C11/C12; recall-composition §5.1). Dedup still scans the
/// FULL passed view, so a pin already verbatim in the render is elided.
pub fn project_pinned_facts_seated(
    view: &[ContextMessage],
    rows: &[Map<String, Value>],
    cap: i64,
    seat: usize,
) -> Vec<ContextMessage> {
    if rows.is_empty() {
        return view.to_vec();
    }
    let cap = cap.max(0) as usize;
    let have = view
        .iter()
        .filter_map(|message| {
            (!super::pager::py_strip(&message.text).is_empty()).then_some(message.text.as_str())
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut lines = Vec::new();
    for row in rows {
        // F4c M4: Python `' '.join(str(r.get('text') or '').split())`
        // (`context.py:1424`) — `str.split()` splits on Python whitespace
        // INCLUDING U+001C..U+001F; `split_whitespace` (White_Space) does not,
        // so a pin carrying a separator byte rendered differently.
        let text =
            super::pager::py_split_normalize(row.get("text").and_then(Value::as_str).unwrap_or(""));
        if text.is_empty() {
            continue;
        }
        let duplicate_prefix = text.chars().take(160).collect::<String>();
        if have.contains(&duplicate_prefix) {
            continue;
        }
        let id = row.get("id").and_then(Value::as_str).unwrap_or("");
        lines.push(format!(
            "- [PIN note:{id}] {}",
            text.chars().take(240).collect::<String>()
        ));
    }
    if lines.is_empty() {
        return view.to_vec();
    }
    let mut body = lines.join("\n");
    if body.chars().count() > cap {
        body = body.chars().take(cap).collect();
        if let Some(index) = body.rfind('\n') {
            body.truncate(index);
        }
    }
    let message = ContextMessage {
        role: "user".into(),
        text: format!("<pinned-facts>\n{body}\n</pinned-facts>"),
        ..Default::default()
    };
    let head = seat.min(view.len());
    let mut output = Vec::with_capacity(view.len() + 1);
    output.extend_from_slice(&view[..head]);
    output.push(message);
    output.extend_from_slice(&view[head..]);
    output
}

pub fn render_project_memory_search(hits: &[ProjectMemoryHit], max_results: usize) -> String {
    if hits.is_empty() {
        return "(no matching memory)".into();
    }
    if hits.len() == 1 && hits[0].exact_id && hits[0].id.starts_with("note:") {
        return format!("{} {}", hits[0].id, hits[0].text);
    }
    let mut lines = Vec::new();
    for hit in hits.iter().take(max_results) {
        let line = if hit.id.starts_with("note:") {
            format!("{} {}", hit.id, hit.text)
        } else {
            format!("{}: {}", hit.id, hit.text)
        };
        lines.push(line.chars().take(1200).collect::<String>());
    }
    format!("SQLite notes: read the full record with memory(action=\"read\", path=\"note:<id>\"). These identifiers are not Markdown filenames.\n{}",lines.join("\n"))
}

/// Project one active note row as a recall atom, matching Python
/// `context._atom_entries` / `_expand`: raw note id, stripped plain text, the
/// source column (or `note:<id>` fallback), recency on last_access||created,
/// and the write-time importance/access/kind signals. Empty bodies yield none.
fn recall_atom_doc(row: &Map<String, Value>) -> Option<super::recall::RecallDoc> {
    let text = row.get("text").and_then(Value::as_str).unwrap_or("").trim();
    if text.is_empty() {
        return None;
    }
    let id = row.get("id").and_then(Value::as_str).unwrap_or("");
    let number = |key: &str| row.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let integer = |key: &str, default: i32| {
        row.get(key)
            .and_then(Value::as_i64)
            .map(|value| value.clamp(i32::MIN as i64, i32::MAX as i64) as i32)
            .unwrap_or(default)
    };
    let source = row
        .get("source")
        .and_then(Value::as_str)
        .filter(|source| !source.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("note:{id}"));
    Some(super::recall::RecallDoc {
        id: id.to_owned(),
        text: text.to_owned(),
        tokens: Vec::new(),
        pinned: integer("pinned", 0) != 0,
        ts: if number("last_access") != 0.0 {
            number("last_access")
        } else {
            number("created")
        },
        source,
        importance: integer("importance", 1),
        access_count: integer("access_count", 0),
        kind: row
            .get("kind")
            .and_then(Value::as_str)
            .filter(|kind| !kind.is_empty())
            .unwrap_or("semantic")
            .to_owned(),
        half_life_s: None,
    })
}

/// Python `float(r.get('valid_from') or r.get('created') or 0.0)`.
fn validity_seat(row: &Map<String, Value>) -> f64 {
    let valid_from = row.get("valid_from").and_then(Value::as_f64).unwrap_or(0.0);
    if valid_from != 0.0 {
        valid_from
    } else {
        row.get("created").and_then(Value::as_f64).unwrap_or(0.0)
    }
}

/// Near-duplicate key for reconcile elision. Unicode-aware lowercase + word
/// filter mirrors Python `_norm_text` for ASCII exactly; full Unicode casefold
/// (e.g. sharp-s) remains unqualified, the same boundary the staged writer keeps.
fn reconcile_norm(text: &str) -> String {
    text.chars()
        .flat_map(|ch| ch.to_lowercase())
        .filter(|ch| ch.is_alphanumeric() || *ch == '_' || ch.is_whitespace())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// `time.strftime('%Y-%m-%d', time.gmtime(ts))` — gmtime floors fractional and
/// negative Unix seconds; unsupported chrono ranges are refused, not guessed.
fn reconcile_date(ts: f64) -> io::Result<String> {
    let seconds = ts.floor();
    if seconds < i64::MIN as f64 || seconds >= i64::MAX as f64 {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "reconcile date is outside supported range",
        ));
    }
    let date = chrono::DateTime::from_timestamp(seconds as i64, 0).ok_or_else(|| {
        io::Error::new(
            ErrorKind::InvalidInput,
            "reconcile date is outside supported range",
        )
    })?;
    Ok(date.format("%Y-%m-%d").to_string())
}

fn decode_row(row: &rusqlite::Row<'_>, names: &[String]) -> io::Result<Map<String, Value>> {
    let mut fields = Map::new();
    for (index, name) in names.iter().enumerate() {
        let value = match row.get_ref(index).map_err(sql_error)? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(value) => Value::from(value),
            ValueRef::Real(value) => serde_json::Number::from_f64(value)
                .map(Value::Number)
                .ok_or_else(|| {
                    io::Error::new(
                        ErrorKind::InvalidData,
                        "memory contains a non-finite number",
                    )
                })?,
            ValueRef::Text(value) => Value::String(
                std::str::from_utf8(value)
                    .map_err(|_| {
                        io::Error::new(ErrorKind::InvalidData, "memory contains non-UTF8 text")
                    })?
                    .to_owned(),
            ),
            ValueRef::Blob(value) => serde_json::json!({"sqlite_type":"blob","bytes":value}),
        };
        // sqlite3.Row's named lookup returns the first column when a joined
        // query contains duplicate names. Preserve that Python-visible value.
        fields.entry(name.clone()).or_insert(value);
    }
    Ok(fields)
}

fn sql_error(error: rusqlite::Error) -> io::Error {
    // Do not include SQLite row data or user note bodies in diagnostics.
    io::Error::new(
        ErrorKind::InvalidData,
        format!("read-only project memory query failed: {error}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn namespace_resolver_matches_python_slug_and_is_read_only() {
        let root = tempdir().unwrap();
        let cwd = root.path().join("WorkSpace/Project");
        std::fs::create_dir_all(&cwd).unwrap();
        let home = root.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let before = std::fs::read_dir(&home).unwrap().count();
        let namespace = inspect_project_memory_namespace(&home, &cwd).unwrap();
        let normalized = std::fs::canonicalize(&cwd)
            .unwrap()
            .to_string_lossy()
            .to_string();
        // Windows keys hash a case-folded location, but the display stem keeps its case.
        #[cfg(windows)]
        let normalized = normalized.to_lowercase();
        let digest = format!("{:x}", Sha1::digest(normalized.as_bytes()));
        let basename = "Project";
        assert_eq!(
            namespace.project_root,
            home.join("memory")
                .join(format!("{basename}-{}", &digest[..6]))
        );
        assert!(!namespace.exists);
        assert!(namespace.legacy_markdown.is_empty());
        assert!(!namespace.mutation_performed);
        assert_eq!(std::fs::read_dir(&home).unwrap().count(), before);
    }

    #[test]
    fn namespace_inventory_lists_markdown_but_does_not_promote_or_create_it() {
        let root = tempdir().unwrap();
        let cwd = root.path().join("workspace/project");
        std::fs::create_dir_all(&cwd).unwrap();
        let home = root.path().join("home");
        let slug = inspect_project_memory_namespace(&home, &cwd)
            .unwrap()
            .project_root;
        std::fs::create_dir_all(slug.join("atoms/nested")).unwrap();
        std::fs::write(slug.join("project.md"), "legacy").unwrap();
        std::fs::write(slug.join("atoms/nested/a.md"), "atom").unwrap();
        let before = std::fs::read(slug.join("project.md")).unwrap();
        let result = inspect_project_memory_namespace(&home, &cwd).unwrap();
        assert_eq!(result.legacy_markdown.len(), 2);
        assert_eq!(std::fs::read(slug.join("project.md")).unwrap(), before);
        assert!(!result.mutation_performed);
    }

    #[test]
    fn active_search_keeps_history_out_preserves_rows_and_created_order_ties() {
        let root = tempdir().unwrap();
        let path = root.path().join("memory.sqlite3");
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT,text TEXT,source TEXT,created REAL,status TEXT,future TEXT);
            INSERT INTO notes VALUES('aaaaaaaaaaaaaaaa','design','current retry limit','user',2,'active','kept');
            INSERT INTO notes VALUES('bbbbbbbbbbbbbbbb','design','current retry limit','user',1,'active','kept');
            INSERT INTO notes VALUES('cccccccccccccccc','design','retry retry retry','user',3,'deleted','kept');
            INSERT INTO notes VALUES('dddddddddddddddd','design','retry retry retry','user',4,'superseded','kept');").unwrap();
        drop(connection);
        let before = std::fs::read(&path).unwrap();
        let reader = ProjectMemoryReader::open(&path).unwrap();
        let result = reader
            .search_active_notes(
                "retry",
                20,
                super::super::recall::RecallOptions {
                    recency_weight: 0.0,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].row["id"], "aaaaaaaaaaaaaaaa");
        assert_eq!(result[1].row["id"], "bbbbbbbbbbbbbbbb");
        assert_eq!(result[0].row["future"], "kept");
        let exact = reader
            .search_active_notes("note:bbbbbbbbbbbbbbbb", 0, Default::default())
            .unwrap();
        assert_eq!(exact.len(), 1);
        assert!(exact[0].exact_id);
        assert_eq!(exact[0].score, None);
        assert!(reader
            .search_active_notes("note:cccccccccccccccc", 20, Default::default())
            .unwrap()
            .is_empty());
        assert!(reader
            .search_active_notes("' OR 1=1 --", 20, Default::default())
            .unwrap()
            .is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!root.path().join("memory.sqlite3-wal").exists());
    }

    #[test]
    fn full_project_search_adds_safe_markdown_excludes_tombstones_and_keeps_exact_id_precedence() {
        let root = tempdir().unwrap();
        let base = root.path().join("memory/project");
        let atoms = base.join("atoms");
        std::fs::create_dir_all(&atoms).unwrap();
        let database = base.join("memory.sqlite3");
        let connection = Connection::open(&database).unwrap();
        connection.execute_batch("CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT,text TEXT,source TEXT,created REAL,status TEXT); INSERT INTO notes VALUES('aaaaaaaaaaaaaaaa','deploy','database parity fact','user',1,'active');").unwrap();
        drop(connection);
        std::fs::write(atoms.join("guide.md"),"deployment database parity reference\n<!-- deleted database parity -->\n<!-- superseded database parity -->\n").unwrap();
        let reader = ProjectMemoryReader::open(&database).unwrap();
        let result = reader
            .search_project_memory(
                "database parity",
                20,
                super::super::recall::RecallOptions {
                    now: 2.0,
                    half_life_s: Some(604800.0),
                    recency_weight: 0.1,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(result.len(), 2);
        assert!(result.iter().any(|hit| hit.id == "legacy:atoms/guide.md:1"));
        assert!(!result
            .iter()
            .any(|hit| hit.text.contains("deleted") || hit.text.contains("superseded")));
        let exact = reader
            .search_project_memory("note:aaaaaaaaaaaaaaaa", 0, Default::default())
            .unwrap();
        assert_eq!(exact.len(), 1);
        assert!(exact[0].exact_id);
        assert_eq!(exact[0].score, None);
    }

    #[cfg(unix)]
    #[test]
    fn full_project_search_never_follows_markdown_symlink_escape() {
        use std::os::unix::fs::symlink;
        let root = tempdir().unwrap();
        let base = root.path().join("memory/project");
        std::fs::create_dir_all(base.join("atoms/nested")).unwrap();
        let db = base.join("memory.sqlite3");
        let connection = Connection::open(&db).unwrap();
        connection.execute_batch("CREATE TABLE notes(id TEXT,topic TEXT,text TEXT,source TEXT,created REAL,status TEXT)").unwrap();
        drop(connection);
        let outside = tempdir().unwrap();
        let secret = outside.path().join("secret.md");
        std::fs::write(&secret, "outside unique token").unwrap();
        std::fs::write(base.join("atoms/nested/inside.md"), "inside unique token").unwrap();
        symlink(&secret, base.join("atoms/nested/escape.md")).unwrap();
        let reader = ProjectMemoryReader::open(&db).unwrap();
        let hits = reader
            .search_project_memory("unique token", 20, Default::default())
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "legacy:atoms/nested/inside.md:1");
        assert!(!hits.iter().any(|hit| hit.text.contains("outside")));
    }

    #[test]
    fn as_of_reader_returns_bitemporal_keyed_history_but_not_deleted_rows() {
        let root = tempdir().unwrap();
        let path = root.path().join("memory.sqlite3");
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT,key TEXT,text TEXT,source TEXT,created REAL,status TEXT,supersedes TEXT,pinned INTEGER,importance INTEGER,access_count INTEGER,last_access REAL,kind TEXT,valid_from REAL,superseded_at REAL); INSERT INTO notes VALUES('old','cfg','retry','three','receipt',10,'superseded','[]',0,1,0,NULL,'semantic',10,20); INSERT INTO notes VALUES('new','cfg','retry','five','receipt',20,'active','[\"old\"]',0,1,0,NULL,'semantic',20,NULL); INSERT INTO notes VALUES('deleted','cfg','other','gone','user',15,'deleted',NULL,0,1,0,NULL,'semantic',15,NULL);").unwrap();
        drop(connection);
        let reader = ProjectMemoryReader::open(&path).unwrap();
        let before = fs::read(&path).unwrap();
        assert_eq!(
            reader
                .notes_as_of(15.0, Some("cfg"), Some("retry"))
                .unwrap()[0]["text"],
            "three"
        );
        assert_eq!(
            reader
                .notes_as_of(25.0, Some("cfg"), Some("retry"))
                .unwrap()[0]["text"],
            "five"
        );
        assert!(reader
            .notes_as_of(25.0, Some("cfg"), Some("other"))
            .unwrap()
            .is_empty());
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn find_notes_respects_statuses_limits_null_windows_boundaries_and_literal_filters() {
        let root = tempdir().unwrap();
        let path = root.path().join("memory.sqlite3");
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT,key TEXT,text TEXT,source TEXT,created REAL,status TEXT,valid_from REAL,superseded_at REAL,future BLOB);
            INSERT INTO notes VALUES('old','cfg','retry','three','receipt',10,'superseded',10,20,x'00ff');
            INSERT INTO notes VALUES('new','cfg','retry','five','receipt',20,'active',20,NULL,x'00ff');
            INSERT INTO notes VALUES('deleted','cfg','other','gone','user',25,'deleted',NULL,NULL,x'00ff');
            INSERT INTO notes VALUES('legacy','other',NULL,'timeless','user',1,'superseded',NULL,NULL,x'00ff');
            INSERT INTO notes VALUES('empty','','','empty filter','user',2,'active',NULL,NULL,x'00ff');
            INSERT INTO notes VALUES('literal','quote','?','bound value','user',30,'active',NULL,NULL,x'00ff');").unwrap();
        drop(connection);
        let before = fs::read(&path).unwrap();
        let reader = ProjectMemoryReader::open(&path).unwrap();
        let ids = |rows: Vec<Map<String, Value>>| {
            rows.into_iter()
                .map(|row| row["id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids(reader.find_notes(None, None, 1, &[], None).unwrap()),
            vec!["literal"]
        );
        assert_eq!(
            ids(reader
                .find_notes(Some("cfg"), None, 50, &["deleted", "superseded"], None)
                .unwrap()),
            vec!["deleted", "old"]
        );
        assert_eq!(
            ids(reader
                .find_notes(Some("cfg"), Some("retry"), 50, &["deleted"], Some(10.0))
                .unwrap()),
            vec!["old"]
        );
        assert_eq!(
            ids(reader
                .find_notes(Some("cfg"), Some("retry"), 50, &["deleted"], Some(20.0))
                .unwrap()),
            vec!["new"]
        );
        assert!(reader
            .find_notes(Some("cfg"), Some("retry"), 50, &[], Some(9.0))
            .unwrap()
            .is_empty());
        assert_eq!(
            ids(reader
                .find_notes(Some("other"), None, 50, &[], Some(-100.0))
                .unwrap()),
            vec!["legacy"]
        );
        assert_eq!(
            ids(reader
                .find_notes(Some(""), Some(""), 50, &[], None)
                .unwrap()),
            vec!["empty"]
        );
        assert!(reader
            .find_notes(Some("' OR 1=1 --"), None, 50, &[], None)
            .unwrap()
            .is_empty());
        assert!(reader
            .find_notes(None, None, 50, &["active') OR 1=1 --"], None)
            .unwrap()
            .is_empty());
        assert!(reader
            .find_notes(None, None, 0, &[], None)
            .unwrap()
            .is_empty());
        assert!(reader
            .find_notes(None, None, -5, &[], Some(20.0))
            .unwrap()
            .is_empty());
        assert!(reader.notes_as_of(f64::NAN, None, None).is_err());
        assert!(reader
            .find_notes(None, None, 50, &[], Some(f64::INFINITY))
            .is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(!root.path().join("memory.sqlite3-wal").exists());
        assert!(!root.path().join("memory.sqlite3-shm").exists());
    }

    #[test]
    fn as_of_wrapper_uses_python_default_fifty_row_limit_without_schema_mutation() {
        let root = tempdir().unwrap();
        let path = root.path().join("memory.sqlite3");
        let mut connection = Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT,key TEXT,text TEXT,source TEXT,created REAL,status TEXT,valid_from REAL,superseded_at REAL)").unwrap();
        let transaction = connection.transaction().unwrap();
        for index in 0..60 {
            transaction
                .execute(
                    "INSERT INTO notes VALUES(?1,'cfg','key','body','user',?2,'active',NULL,NULL)",
                    rusqlite::params![format!("{index}"), index],
                )
                .unwrap();
        }
        transaction.commit().unwrap();
        drop(connection);
        let before = fs::read(&path).unwrap();
        let reader = ProjectMemoryReader::open(&path).unwrap();
        let results = reader.notes_as_of(100.0, None, None).unwrap();
        assert_eq!(results.len(), 50);
        assert_eq!(results[0]["id"], "59");
        assert_eq!(results[49]["id"], "10");
        assert_eq!(
            reader
                .find_notes(None, None, 55, &[], Some(100.0))
                .unwrap()
                .len(),
            55
        );
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn top_links_filters_neighbours_dedupes_bidirectional_edges_and_retains_history() {
        let root = tempdir().unwrap();
        let path = root.path().join("memory.sqlite3");
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT,text TEXT,source TEXT,created REAL,status TEXT,future TEXT);
            CREATE TABLE links(src TEXT,dst TEXT,score REAL,created REAL,PRIMARY KEY(src,dst));
            INSERT INTO notes VALUES('center','cfg','center','user',1,'active','keep');
            INSERT INTO notes VALUES('a','cfg','first','user',2,'active','keep');
            INSERT INTO notes VALUES('b','cfg','second','user',3,'active','keep');
            INSERT INTO notes VALUES('dead','cfg','deleted','user',4,'deleted','keep');
            INSERT INTO notes VALUES('old','cfg','history','user',5,'superseded','keep');
            INSERT INTO links VALUES('center','a',0.8,10),('a','center',0.9,11),('b','center',0.7,12),('center','dead',2.0,13),('old','center',1.5,14),('center','missing',3.0,15);").unwrap();
        drop(connection);
        let before = fs::read(&path).unwrap();
        let reader = ProjectMemoryReader::open(&path).unwrap();
        let result = reader.top_links("center", 20).unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0]["id"], "a");
        assert_eq!(result[0]["link_score"], 0.9);
        assert_eq!(result[0]["src"], "a");
        assert_eq!(result[0]["dst"], "center");
        assert_eq!(result[0]["future"], "keep");
        assert_eq!(result[1]["id"], "b");
        assert!(!result[0].contains_key("score"));
        assert_eq!(reader.top_links("center", 0).unwrap().len(), 1);
        assert_eq!(reader.top_links("center", -2).unwrap().len(), 1);
        assert!(reader.top_links("", 20).unwrap().is_empty());
        assert!(reader.top_links("' OR 1=1 --", 20).unwrap().is_empty());
        assert_eq!(reader.all_links().unwrap().len(), 6);
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn pinned_notes_and_pure_projection_preserve_order_dedupe_cap_and_protected_seat() {
        let root = tempdir().unwrap();
        let path = root.path().join("memory.sqlite3");
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT,key TEXT,text TEXT,source TEXT,created REAL,status TEXT,pinned INTEGER,kind TEXT,valid_from REAL,future TEXT);
            INSERT INTO notes VALUES('old','cfg',NULL,'  run   cargo test  ','user',1,'active',1,'semantic',1,'keep');
            INSERT INTO notes VALUES('new','cfg','k','deploy carefully','receipt',2,'active',1,'procedural',2,'keep');
            INSERT INTO notes VALUES('dead','cfg',NULL,'deleted pin','user',3,'deleted',1,'semantic',3,'keep');
            INSERT INTO notes VALUES('plain','cfg',NULL,'not pinned','user',4,'active',0,'semantic',4,'keep');").unwrap();
        drop(connection);
        let before = std::fs::read(&path).unwrap();
        let reader = ProjectMemoryReader::open(&path).unwrap();
        let rows = reader.pinned_notes().unwrap();
        assert_eq!(
            rows.iter()
                .map(|row| row["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["new", "old"]
        );
        assert!(!rows[0].contains_key("future"));
        let view = vec![
            ContextMessage {
                role: "user".into(),
                text: "<work-anchor version=\"x\">\nobjective\n</work-anchor>".into(),
                ..Default::default()
            },
            ContextMessage {
                role: "assistant".into(),
                text: "run cargo test".into(),
                ..Default::default()
            },
        ];
        let projected = project_pinned_facts(&view, &rows, 2000);
        assert_eq!(projected.len(), 3);
        assert_eq!(projected[1].role, "user");
        assert!(projected[1]
            .text
            .contains("[PIN note:new] deploy carefully"));
        assert!(!projected[1].text.contains("note:old"));
        assert_eq!(project_pinned_facts(&projected, &rows, 2000), projected);
        let no_anchor = project_pinned_facts(&[], &rows, 2000);
        assert_eq!(no_anchor[0].role, "user");
        let tiny = project_pinned_facts(&[], &rows, 10);
        assert_eq!(tiny[0].text, "<pinned-facts>\n- [PIN not\n</pinned-facts>");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn pin_normalization_matches_python_split_for_information_separators() {
        // Oracle (`kern/context.py:1424`): `' '.join(str(r.get('text') or '')
        // .split())` — Python `str.split()` treats U+001C..U+001F and U+0085 as
        // whitespace; `split_whitespace` (White_Space) leaves the separators
        // inline, so the pin rendered different bytes. Expected strings come
        // from fix1/oracle-out.json m4_pin_normalize.
        let view = vec![ContextMessage {
            role: "system".into(),
            text: "<work-anchor version=\"x\">\nobjective\n</work-anchor>".into(),
            ..Default::default()
        }];
        let sep =
            serde_json::json!({"id": "pin-sep", "text": "contract\u{1c}needs\u{1c}two spaces"});
        let rows = vec![sep.as_object().unwrap().clone()];
        let projected = project_pinned_facts_seated(&view, &rows, 2000, 1);
        assert_eq!(projected.len(), 2);
        assert_eq!(
            projected[1].text,
            "<pinned-facts>\n- [PIN note:pin-sep] contract needs two spaces\n</pinned-facts>"
        );
        let unit = serde_json::json!({"id": "p2", "text": "keep\u{1f}the\u{1f}pin"});
        let rows = vec![unit.as_object().unwrap().clone()];
        let projected = project_pinned_facts_seated(&view, &rows, 2000, 1);
        assert_eq!(
            projected[1].text,
            "<pinned-facts>\n- [PIN note:p2] keep the pin\n</pinned-facts>"
        );
    }

    #[test]
    fn project_search_renderer_matches_python_exact_id_no_match_and_mixed_lines() {
        let hits = vec![
            ProjectMemoryHit {
                id: "note:aaaaaaaaaaaaaaaa".into(),
                text: "[topic] fact [source:user]".into(),
                source: "note:aaaaaaaaaaaaaaaa".into(),
                score: Some(1.0),
                exact_id: false,
                kind: "semantic".into(),
            },
            ProjectMemoryHit {
                id: "legacy:atoms/guide.md:1".into(),
                text: "legacy fact".into(),
                source: "legacy".into(),
                score: Some(0.5),
                exact_id: false,
                kind: "".into(),
            },
        ];
        assert_eq!(
            render_project_memory_search(&[], 20),
            "(no matching memory)"
        );
        assert_eq!(
            render_project_memory_search(
                &[ProjectMemoryHit {
                    exact_id: true,
                    ..hits[0].clone()
                }],
                20
            ),
            "note:aaaaaaaaaaaaaaaa [topic] fact [source:user]"
        );
        assert_eq!(render_project_memory_search(&hits,20),"SQLite notes: read the full record with memory(action=\"read\", path=\"note:<id>\"). These identifiers are not Markdown filenames.\nnote:aaaaaaaaaaaaaaaa [topic] fact [source:user]\nlegacy:atoms/guide.md:1: legacy fact");
    }

    #[test]
    fn project_reader_preserves_named_unknown_and_historical_values_without_writes() {
        let root = tempdir().unwrap();
        let path = root.path().join("memory.sqlite3");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch("CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT,text TEXT,source TEXT,created REAL,status TEXT,future BLOB); CREATE TABLE links(src TEXT,dst TEXT,score REAL,created REAL);").unwrap();
            conn.execute("INSERT INTO notes VALUES('opaque','topic','old fact','user',1.25,'superseded',x'0001ff')",[]).unwrap();
            conn.execute("INSERT INTO links VALUES('opaque','other',0.5,2)", [])
                .unwrap();
        }
        let before = std::fs::read(&path).unwrap();
        let reader = ProjectMemoryReader::open(&path).unwrap();
        let note = reader.note("opaque").unwrap().unwrap();
        assert_eq!(note["status"], "superseded");
        assert_eq!(note["created"], 1.25);
        assert_eq!(
            note["future"],
            serde_json::json!({"sqlite_type":"blob","bytes":[0,1,255]})
        );
        assert_eq!(reader.all_notes().unwrap(), vec![note]);
        assert_eq!(reader.all_links().unwrap()[0]["score"], 0.5);
        assert!(reader.note("' OR 1=1 --").unwrap().is_none());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!root.path().join("memory.sqlite3-wal").exists());
        assert!(!root.path().join("memory.sqlite3-shm").exists());
    }

    #[test]
    fn project_reader_never_creates_or_reinterprets_a_missing_or_prototype_database() {
        let root = tempdir().unwrap();
        let path = root.path().join("memory.sqlite3");
        assert_eq!(
            ProjectMemoryReader::open(&path).err().unwrap().kind(),
            ErrorKind::NotFound
        );
        assert!(!path.exists());
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE notes(id INTEGER,title TEXT,content TEXT,created_at TEXT)")
            .unwrap();
        let before = std::fs::read(&path).unwrap();
        assert_eq!(
            ProjectMemoryReader::open(&path).err().unwrap().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn project_reader_refuses_uncheckpointed_wal_without_touching_it() {
        let root = tempdir().unwrap();
        let path = root.path().join("memory.sqlite3");
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TABLE notes(id TEXT,topic TEXT,text TEXT,source TEXT,created REAL,status TEXT)").unwrap();
        drop(connection);
        let wal = root.path().join("memory.sqlite3-wal");
        std::fs::write(&wal, b"not yet checkpointed").unwrap();
        let before = std::fs::read(&path).unwrap();
        assert_eq!(
            ProjectMemoryReader::open(&path).err().unwrap().kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(std::fs::read(wal).unwrap(), b"not yet checkpointed");
    }

    #[test]
    fn reconcile_flags_competing_claims_elides_dupes_and_marks_age_like_oracle() {
        let root = tempdir().unwrap();
        let path = root.path().join("memory.sqlite3");
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT,key TEXT,text TEXT,source TEXT,created REAL,status TEXT,supersedes TEXT,pinned INTEGER,importance INTEGER,access_count INTEGER,last_access REAL,kind TEXT,valid_from REAL,superseded_at REAL);").unwrap();
        let t0 = 1_767_225_600.0_f64;
        let day = 86400.0_f64;
        let ins = "INSERT INTO notes(id,topic,key,text,source,created,status,pinned,kind,valid_from) VALUES(?1,?2,?3,?4,?5,?6,'active',0,'semantic',?6)";
        connection
            .execute(
                ins,
                rusqlite::params![
                    "a".repeat(32),
                    "env",
                    None::<String>,
                    "max retries is 3",
                    "user",
                    t0
                ],
            )
            .unwrap();
        connection
            .execute(
                ins,
                rusqlite::params![
                    "b".repeat(32),
                    "env",
                    None::<String>,
                    "max retries is 5",
                    "session:s1:model-note",
                    t0 + day
                ],
            )
            .unwrap();
        connection
            .execute(
                ins,
                rusqlite::params![
                    "c".repeat(32),
                    "env",
                    None::<String>,
                    "MAX   retries is 3!",
                    "manual:unverified",
                    t0 + 2.0 * day
                ],
            )
            .unwrap();
        drop(connection);
        let reader = ProjectMemoryReader::open(&path).unwrap();
        let before = fs::read(&path).unwrap();
        let now = t0 + 100.0 * day;
        let expected = format!(
            "\u{26a0} 2 competing claims for \"env\" \u{2014} verify before relying (1 duplicate elided). To resolve: remember(corrected_text, topic=\"env\", key=<shared_key>) then forget the losers:\nnote:{a} [semantic] max retries is 3 [source:user] [as of 2026-01-01]\nnote:{b} [semantic] max retries is 5 [source:session:s1:model-note] [as of 2026-01-02]\nElided as duplicate/lower-rank (recoverable via history):\n  ~ note:{c}: MAX   retries is 3! [source:manual:unverified]",
            a = "a".repeat(32), b = "b".repeat(32), c = "c".repeat(32)
        );
        assert_eq!(reader.reconcile("env", now).unwrap(), expected);
        assert_eq!(
            reader.reconcile("nope", now).unwrap(),
            "No attributed claims for topic \"nope\"."
        );
        assert!(reader.reconcile("env", f64::NAN).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn reconcile_renders_keyed_bitemporal_history_windows_like_oracle() {
        let root = tempdir().unwrap();
        let path = root.path().join("memory.sqlite3");
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT,key TEXT,text TEXT,source TEXT,created REAL,status TEXT,supersedes TEXT,pinned INTEGER,importance INTEGER,access_count INTEGER,last_access REAL,kind TEXT,valid_from REAL,superseded_at REAL);").unwrap();
        let t0 = 1_767_225_600.0_f64;
        let day = 86400.0_f64;
        connection.execute("INSERT INTO notes(id,topic,key,text,source,created,status,pinned,kind,valid_from,superseded_at) VALUES(?1,'cfg','retry','three retries','receipt:old',?2,'superseded',0,'semantic',?2,?3)", rusqlite::params!["d".repeat(32), t0, t0 + 10.0 * day]).unwrap();
        connection.execute("INSERT INTO notes(id,topic,key,text,source,created,status,pinned,kind,valid_from) VALUES(?1,'cfg','retry','five retries','receipt:new',?2,'active',0,'semantic',?2)", rusqlite::params!["e".repeat(32), t0 + 10.0 * day]).unwrap();
        drop(connection);
        let reader = ProjectMemoryReader::open(&path).unwrap();
        let now = t0 + 100.0 * day;
        let expected = format!(
            "Attributed claims for \"cfg\" (current; 0 duplicate elided):\nnote:{e} [semantic] five retries [source:receipt:new] [as of 2026-01-11]\nHistory (keyed supersedes \u{2014} as-of questions answerable):\n  ~ note:{d} was true 2026-01-01 \u{2192} 2026-01-11 (three retries)",
            e = "e".repeat(32), d = "d".repeat(32)
        );
        assert_eq!(reader.reconcile("cfg", now).unwrap(), expected);
    }

    #[test]
    fn recall_notes_ranks_filters_echoes_excludes_dead_ends_and_expands_one_hop() {
        use super::super::recall::{RecallLimits, RecallResult};
        let root = tempdir().unwrap();
        let path = root.path().join("memory.sqlite3");
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT,key TEXT,text TEXT,source TEXT,created REAL,status TEXT,supersedes TEXT,pinned INTEGER,importance INTEGER,access_count INTEGER,last_access REAL,kind TEXT,valid_from REAL,superseded_at REAL); CREATE TABLE links(src TEXT,dst TEXT,score REAL,created REAL,PRIMARY KEY(src,dst));").unwrap();
        let ins = "INSERT INTO notes(id,topic,text,source,created,status,pinned,importance,access_count,kind,valid_from) VALUES(?1,?2,?3,?4,100.0,'active',0,1,0,'semantic',100.0)";
        connection
            .execute(
                ins,
                rusqlite::params![
                    "a".repeat(32),
                    "deploy",
                    "billing provider retry budget",
                    "user"
                ],
            )
            .unwrap();
        connection
            .execute(
                ins,
                rusqlite::params![
                    "b".repeat(32),
                    "deploy",
                    "billing provider observation",
                    "user"
                ],
            )
            .unwrap();
        // dead-end atoms are lookup-only (h161): never auto-recalled.
        connection
            .execute(
                ins,
                rusqlite::params![
                    "c".repeat(32),
                    "dead-end",
                    "billing provider dead end",
                    "user"
                ],
            )
            .unwrap();
        // a linked neighbour reachable only through the links table.
        connection
            .execute(
                ins,
                rusqlite::params![
                    "d".repeat(32),
                    "infra",
                    "compose artifact reference",
                    "user"
                ],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO links VALUES(?1,?2,0.9,100.0)",
                rusqlite::params!["a".repeat(32), "d".repeat(32)],
            )
            .unwrap();
        drop(connection);
        let reader = ProjectMemoryReader::open(&path).unwrap();
        let before = fs::read(&path).unwrap();
        let limits = RecallLimits {
            max_items: 6,
            token_budget: 800,
        };
        let items = reader
            .recall_notes("billing provider", "", limits, Default::default())
            .unwrap();
        let ids = items
            .iter()
            .map(|item| match item {
                RecallResult::Direct(d) => d.id.clone(),
                RecallResult::Linked(l) => l.id.clone(),
            })
            .collect::<Vec<_>>();
        assert!(ids.contains(&"a".repeat(32)));
        assert!(ids.contains(&"b".repeat(32)));
        assert!(
            !ids.contains(&"c".repeat(32)),
            "dead-end must not be recalled"
        );
        assert!(
            ids.contains(&"d".repeat(32)),
            "one-hop neighbour must expand"
        );
        assert!(
            matches!(&items.last().unwrap(), RecallResult::Linked(l) if l.via == "a".repeat(32))
        );
        // O1: a fact already verbatim in context is an echo and must be dropped.
        let echoed = reader
            .recall_notes(
                "billing provider",
                "billing provider retry budget",
                limits,
                Default::default(),
            )
            .unwrap();
        let echoed_ids = echoed
            .iter()
            .map(|item| match item {
                RecallResult::Direct(d) => d.id.clone(),
                RecallResult::Linked(l) => l.id.clone(),
            })
            .collect::<Vec<_>>();
        assert!(!echoed_ids.contains(&"a".repeat(32)));
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn converted_reader_requires_unique_manifest_mapping_without_global_fallback() {
        let root = tempdir().unwrap();
        let source = root.path().join("source");
        std::fs::create_dir(&source).unwrap();
        let native = root.path().join("native");
        crate::stage_legacy_root(&source, &native).unwrap();
        let project = root.path().join("project");
        std::fs::create_dir(&project).unwrap();
        assert_eq!(
            ProjectMemoryReader::open_converted(&native, &project)
                .err()
                .unwrap()
                .kind(),
            ErrorKind::NotFound
        );
        assert!(!native.join("memory.sqlite3").exists());
        let manifest_path = native.join("MIGRATION.json");
        let mut manifest: crate::native_journal::RootMigrationManifest =
            serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
        for database_path in ["memory/a/memory.sqlite3", "memory/b/memory.sqlite3"] {
            manifest
                .project_memory_mappings
                .push(crate::native_journal::ProjectMemoryMapping {
                    source_project_root: project.to_string_lossy().into_owned(),
                    native_project_root: project.to_string_lossy().into_owned(),
                    database_path: database_path.into(),
                });
        }
        std::fs::write(manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert_eq!(
            ProjectMemoryReader::open_converted(&native, &project)
                .err()
                .unwrap()
                .kind(),
            ErrorKind::NotFound
        );
        assert!(!native.join("memory").exists());
    }

    #[test]
    fn context_message_wire_shape_serializes_future_fields_default() {
        use serde_json::json;
        // None fields never serialize: the wire shape stays the pre-F6a1
        // two-key object for rows without rich fields.
        let bare = ContextMessage {
            role: "user".into(),
            text: "hi".into(),
            ..Default::default()
        };
        let value = serde_json::to_value(&bare).unwrap();
        assert_eq!(value, json!({"role": "user", "text": "hi"}));
        assert_eq!(
            serde_json::to_string(&bare).unwrap(),
            r#"{"role":"user","text":"hi"}"#
        );
        // Old wire shapes (no rich keys) deserialize with all-defaults — the
        // probe wire consumer keeps reading pre-F6a1 corpora.
        let old_shape: ContextMessage =
            serde_json::from_value(json!({"role": "assistant", "text": "answer"})).unwrap();
        assert_eq!(old_shape.role, "assistant");
        assert_eq!(old_shape.text, "answer");
        assert_eq!(old_shape.tool_calls, None);
        assert_eq!(old_shape.tool_call_id, None);
        assert_eq!(old_shape.media, None);
        assert_eq!(old_shape.thinking, None);
        assert_eq!(old_shape.thinking_signature, None);
        // A partial future shape defaults only the missing keys.
        let partial: ContextMessage = serde_json::from_value(json!({
            "role": "assistant",
            "text": "answer",
            "tool_call_id": "call_9",
            "thinking": "the plan"
        }))
        .unwrap();
        assert_eq!(partial.tool_call_id.as_deref(), Some("call_9"));
        assert_eq!(partial.thinking.as_deref(), Some("the plan"));
        assert_eq!(partial.tool_calls, None);
        assert_eq!(partial.media, None);
        assert_eq!(partial.thinking_signature, None);
        // Populated fields round-trip exactly.
        let rich = ContextMessage {
            role: "assistant".into(),
            text: "answer".into(),
            tool_calls: Some(vec![json!({"id": "call_1", "name": "exec"})]),
            tool_call_id: Some("call_1".into()),
            media: Some(json!([{"type": "image"}])),
            thinking: Some("the plan".into()),
            thinking_signature: Some("sig".into()),
        };
        let value = serde_json::to_value(&rich).unwrap();
        assert_eq!(
            value,
            json!({
                "role": "assistant",
                "text": "answer",
                "tool_calls": [{"id": "call_1", "name": "exec"}],
                "tool_call_id": "call_1",
                "media": [{"type": "image"}],
                "thinking": "the plan",
                "thinking_signature": "sig"
            })
        );
        assert_eq!(
            serde_json::from_value::<ContextMessage>(value)
                .unwrap()
                .tool_calls,
            Some(vec![json!({"id": "call_1", "name": "exec"})])
        );
    }
}

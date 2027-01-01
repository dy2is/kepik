//! Project-scoped attributed note store (F3 durable-projection foundation).
//!
//! This replaces the former global `(id, title, content)` LIKE stub. The single
//! durable notes store is the Python-shaped attributed SQLite schema, resolved
//! per project (plan A6: storage home + canonical project root). `MemoryStore`
//! is a READ-ONLY live view: it never creates a namespace or database, never
//! upgrades a live schema, and never writes. All mutation goes through an
//! explicit staged private copy (`StagedProjectMemory`), which enforces the
//! provenance gate, type-isolated bitemporal supersession, write-protection and
//! tombstone-only forgetting. Retrieval is deterministic BM25 + O1
//! anti-circularity (no LIKE, zero model calls). Staged-safe: no daemon effects,
//! no canonical-authority switch.
use std::io::{self, ErrorKind};
use std::path::Path;

pub mod blackboard;
pub mod consolidation;
pub mod context_assembly;
pub mod context_engine;
pub mod evidence;
pub mod file_slate;
pub mod fold_promotion;
pub mod knowledge;
pub mod ledger;
pub mod mission_packet;
pub mod pager;
pub mod project_reader;
pub mod project_writer;
pub mod promotion;
pub(crate) mod quoted_history;
pub mod recall;
pub mod slate_legacy;
mod tool_observations;
pub mod tool_retention;
pub mod workstate_projection;
pub mod workstate_render;
pub mod workstate_rollback;
pub use project_reader::ProjectMemoryReader;
pub use project_writer::StagedProjectMemory;

use project_reader::{inspect_project_memory_namespace, ProjectMemoryHit, ProjectMemoryNamespace};
use recall::{RecallLimits, RecallOptions, RecallResult};

pub struct MemoryStore {
    namespace: ProjectMemoryNamespace,
    reader: Option<ProjectMemoryReader>,
}

impl MemoryStore {
    /// Resolve the project namespace and open the attributed database read-only
    /// when it exists. An absent namespace yields an empty store (a memory miss
    /// renders nothing); a prototype/non-attributed database is refused, never
    /// implicitly converted. Nothing is created or written.
    pub fn open(kepik_home: &Path, project_root: &Path) -> io::Result<Self> {
        let namespace = inspect_project_memory_namespace(kepik_home, project_root)?;
        let reader = if namespace.database.is_file() {
            Some(ProjectMemoryReader::open(&namespace.database)?)
        } else {
            None
        };
        Ok(Self { namespace, reader })
    }

    pub fn namespace(&self) -> &ProjectMemoryNamespace {
        &self.namespace
    }

    pub fn reader(&self) -> Option<&ProjectMemoryReader> {
        self.reader.as_ref()
    }

    /// Deterministic BM25 search over active notes + legacy Markdown. Empty when
    /// the namespace has no database. No LIKE substring scan.
    pub fn search(
        &self,
        query: &str,
        max_results: usize,
        options: RecallOptions,
    ) -> io::Result<Vec<ProjectMemoryHit>> {
        match &self.reader {
            Some(reader) => reader.search_project_memory(query, max_results, options),
            None => Ok(Vec::new()),
        }
    }

    /// Hot-path recall: BM25 + O1 anti-circularity + capped one-hop expansion.
    /// Empty when the namespace has no database. Read-only (no access bump).
    pub fn recall(
        &self,
        query: &str,
        context: &str,
        limits: RecallLimits,
        options: RecallOptions,
    ) -> io::Result<Vec<RecallResult>> {
        match &self.reader {
            Some(reader) => reader.recall_notes(query, context, limits, options),
            None => Ok(Vec::new()),
        }
    }

    /// F4c read-view seam: the active recall atoms (created DESC, dead-end
    /// filtered) for the ContextAssembler to compose with the session ledger.
    /// Read-only — the live view NEVER bumps access; activation is staged-only
    /// (`StagedProjectMemory::recall`/`bump_access` with `Some(turn_id)`).
    pub fn recall_atoms(&self) -> io::Result<Vec<recall::RecallDoc>> {
        match &self.reader {
            Some(reader) => reader.recall_atoms(),
            None => Ok(Vec::new()),
        }
    }

    /// F4c read-view seam: top linked neighbours as recall atoms (the 1-hop
    /// expansion feed). Read-only, never bumps access.
    pub fn linked_atoms(&self, note_id: &str, per: i64) -> io::Result<Vec<recall::RecallDoc>> {
        match &self.reader {
            Some(reader) => reader.linked_atoms(note_id, per),
            None => Ok(Vec::new()),
        }
    }

    /// Snapshot the existing project database into a fresh private staged copy
    /// for attributed writes. Refuses when there is nothing to stage; never
    /// creates a live namespace. The source stays byte-identical.
    pub fn stage(&self, destination: &Path) -> io::Result<StagedProjectMemory> {
        if !self.namespace.database.is_file() {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                "no project memory database to stage; nothing was created",
            ));
        }
        StagedProjectMemory::stage(&self.namespace.database, destination)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use tempfile::tempdir;

    const DDL: &str = "CREATE TABLE notes(id TEXT PRIMARY KEY,topic TEXT NOT NULL,key TEXT,text TEXT NOT NULL,source TEXT NOT NULL,created REAL NOT NULL,status TEXT NOT NULL DEFAULT 'active',supersedes TEXT,pinned INTEGER NOT NULL DEFAULT 0,importance INTEGER NOT NULL DEFAULT 1,access_count INTEGER NOT NULL DEFAULT 0,last_access REAL,kind TEXT NOT NULL DEFAULT 'semantic',valid_from REAL,superseded_at REAL); CREATE TABLE links(src TEXT NOT NULL,dst TEXT NOT NULL,score REAL NOT NULL,created REAL NOT NULL,PRIMARY KEY(src,dst));";

    fn seed(home: &Path, cwd: &Path) -> std::path::PathBuf {
        let namespace = inspect_project_memory_namespace(home, cwd).unwrap();
        std::fs::create_dir_all(&namespace.project_root).unwrap();
        let connection = Connection::open(&namespace.database).unwrap();
        connection.execute_batch(DDL).unwrap();
        connection.execute("INSERT INTO notes(id,topic,text,source,created,status,kind,valid_from) VALUES('aaaaaaaaaaaaaaaa','deploy','billing provider retry budget','user',100.0,'active','semantic',100.0)", []).unwrap();
        drop(connection);
        namespace.database
    }

    #[test]
    fn facade_resolves_project_namespace_and_never_creates_state() {
        let root = tempdir().unwrap();
        let home = root.path().join("home");
        let cwd = root.path().join("project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let before = std::fs::read_dir(&home).unwrap().count();
        let store = MemoryStore::open(&home, &cwd).unwrap();
        assert!(!store.namespace().exists);
        assert!(store.reader().is_none());
        assert!(store
            .search("billing", 20, Default::default())
            .unwrap()
            .is_empty());
        assert!(store
            .recall(
                "billing",
                "",
                RecallLimits {
                    max_items: 6,
                    token_budget: 800
                },
                Default::default()
            )
            .unwrap()
            .is_empty());
        assert_eq!(
            store
                .stage(&root.path().join("staged"))
                .err()
                .unwrap()
                .kind(),
            ErrorKind::NotFound
        );
        assert_eq!(std::fs::read_dir(&home).unwrap().count(), before);
    }

    #[test]
    fn facade_search_and_recall_use_bm25_not_like_and_stage_preserves_source() {
        let root = tempdir().unwrap();
        let home = root.path().join("home");
        let cwd = root.path().join("project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let database = seed(&home, &cwd);
        let before = std::fs::read(&database).unwrap();
        let store = MemoryStore::open(&home, &cwd).unwrap();
        assert!(store.reader().is_some());
        let hits = store
            .search("billing provider", 20, Default::default())
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "note:aaaaaaaaaaaaaaaa");
        // A SQL-injection-shaped query is a bound BM25 term, never a LIKE wildcard.
        assert!(store
            .search("' OR 1=1 --", 20, Default::default())
            .unwrap()
            .is_empty());
        let items = store
            .recall(
                "billing provider",
                "",
                RecallLimits {
                    max_items: 6,
                    token_budget: 800,
                },
                Default::default(),
            )
            .unwrap();
        assert_eq!(items.len(), 1);
        let staged = store.stage(&root.path().join("staged")).unwrap();
        assert!(
            !staged
                .recall(
                    "billing",
                    "",
                    RecallLimits {
                        max_items: 6,
                        token_budget: 800
                    },
                    Default::default(),
                    1.0,
                    None
                )
                .unwrap()
                .activation_performed
        );
        assert_eq!(std::fs::read(&database).unwrap(), before);
    }

    #[test]
    fn facade_refuses_prototype_schema_without_converting_it() {
        let root = tempdir().unwrap();
        let home = root.path().join("home");
        let cwd = root.path().join("project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let namespace = inspect_project_memory_namespace(&home, &cwd).unwrap();
        std::fs::create_dir_all(&namespace.project_root).unwrap();
        Connection::open(&namespace.database)
            .unwrap()
            .execute_batch("CREATE TABLE notes(id INTEGER,title TEXT,content TEXT,created_at TEXT)")
            .unwrap();
        let before = std::fs::read(&namespace.database).unwrap();
        assert_eq!(
            MemoryStore::open(&home, &cwd).err().unwrap().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(std::fs::read(&namespace.database).unwrap(), before);
    }
}

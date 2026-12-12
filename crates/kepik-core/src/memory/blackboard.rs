//! Content-addressed immutable read/search blackboard for Sub-Agents vNext.
//!
//! Eliminates redundant file reads and search queries across a parent session
//! and its concurrent sibling subagents without sacrificing consistency:
//! - Entries are keyed by normalized relative path + line/byte range (`ReadKey`)
//!   or query fingerprint (`SearchKey`).
//! - File freshness is checked in O(1) via [`FileSignature`]
//!   (`dev`, `ino`, `mtime_ns`, `size`).
//! - Any successful mutation triggers targeted invalidation by path or path
//!   prefix, removing every affected read entry (and optionally clearing search
//!   entries scoped to that prefix).
//! - Memory is strictly bounded by both entry count and total cached bytes via
//!   deterministic LRU eviction.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io;
use std::path::{Component, Path};
use std::sync::{Arc, RwLock};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Default upper bound on cached entries across reads and searches.
pub const DEFAULT_MAX_ENTRIES: usize = 512;
/// Default upper bound on cached payload bytes (16 MiB).
pub const DEFAULT_MAX_BYTES: usize = 16 * 1024 * 1024;

/// O(1) filesystem identity and freshness signature for a regular file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FileSignature {
    pub dev: u64,
    pub ino: u64,
    pub mtime_ns: u128,
    pub size: u64,
}

impl FileSignature {
    /// Read the current file signature from the OS without reading file bytes.
    /// Rejects non-regular files and symlinks (`symlink_metadata`) so cached
    /// entries never alias a symlink swap or device node.
    pub fn from_path(path: &Path) -> io::Result<Self> {
        let meta = fs::symlink_metadata(path)?;
        if !meta.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "blackboard file signature requires a regular file",
            ));
        }
        Self::from_metadata(&meta)
    }

    /// Construct a signature from already-fetched metadata.
    pub fn from_metadata(meta: &fs::Metadata) -> io::Result<Self> {
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|ts| ts.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        #[cfg(unix)]
        let (dev, ino) = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        };
        #[cfg(not(unix))]
        let (dev, ino) = (0u64, 0u64);
        Ok(Self {
            dev,
            ino,
            mtime_ns,
            size: meta.len(),
        })
    }
}

/// Normalize a workspace-relative path into a canonical forward-slash key.
///
/// Strips leading `./`, collapses redundant slashes, rejects absolute paths,
/// parent traversal (`..`), NUL bytes, and empty paths. Returns `None` when
/// the path is invalid or escapes the workspace root.
pub fn normalize_rel_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return None;
    }
    let candidate = Path::new(trimmed);
    if candidate.is_absolute() {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    for component in candidate.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(seg) => {
                let s = seg.to_str()?;
                if !s.is_empty() {
                    parts.push(s.to_owned());
                }
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

/// Normalize a workspace-relative prefix (allowing `""` or `"."` to mean the
/// workspace root, which matches every path).
pub fn normalize_rel_prefix(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == "./" {
        return Some(String::new());
    }
    normalize_rel_path(trimmed)
}

/// Returns `true` when `path` equals `prefix` or lies strictly beneath it on a
/// component boundary (`src/a.rs` is under `src`, while `src2/a.rs` is NOT).
pub fn path_matches_prefix(path: &str, prefix: &str) -> bool {
    if prefix.is_empty() {
        return true;
    }
    if path == prefix {
        return true;
    }
    path.strip_prefix(prefix)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// Content-addressed key for an entry in [`SharedReadBlackboard`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BlackboardKey {
    /// A file read over a normalized workspace-relative path and optional
    /// `(offset, limit)` window (in lines or bytes, consistently by caller).
    FileRead {
        path: String,
        offset: usize,
        limit: Option<usize>,
    },
    /// A read-only search/codegraph query scoped to a normalized prefix and
    /// deterministic query fingerprint.
    SearchQuery {
        scope_prefix: String,
        fingerprint: String,
    },
}

impl BlackboardKey {
    /// Construct a normalized file-read key. Returns `None` if `path` is not a
    /// safe workspace-relative path.
    pub fn file_read(path: &str, offset: usize, limit: Option<usize>) -> Option<Self> {
        Some(Self::FileRead {
            path: normalize_rel_path(path)?,
            offset,
            limit,
        })
    }

    /// Construct a normalized search-query key with a SHA-256 fingerprint over
    /// `(tool, query, options)`.
    pub fn search_query(
        scope_prefix: &str,
        tool: &str,
        query: &str,
        options: &str,
    ) -> Option<Self> {
        let prefix = normalize_rel_prefix(scope_prefix)?;
        let fingerprint = fingerprint_query(tool, &prefix, query, options);
        Some(Self::SearchQuery {
            scope_prefix: prefix,
            fingerprint,
        })
    }

    /// Return the normalized path/prefix associated with this key, used for
    /// targeted invalidation on mutation.
    pub fn path_scope(&self) -> &str {
        match self {
            Self::FileRead { path, .. } => path.as_str(),
            Self::SearchQuery { scope_prefix, .. } => scope_prefix.as_str(),
        }
    }
}

/// Deterministic SHA-256 hex digest of UTF-8 content.
pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Deterministic fingerprint for a search/codegraph query.
pub fn fingerprint_query(tool: &str, scope_prefix: &str, query: &str, options: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(tool.as_bytes());
    hasher.update([0u8]);
    hasher.update(scope_prefix.as_bytes());
    hasher.update([0u8]);
    hasher.update(query.as_bytes());
    hasher.update([0u8]);
    hasher.update(options.as_bytes());
    format!("{:x}", hasher.finalize())
}

/// Immutable payload stored in the blackboard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlackboardEntry {
    /// Cached text payload (immutable once inserted).
    pub content: String,
    /// SHA-256 hex digest of `content.as_bytes()`.
    pub content_sha256: String,
    /// O(1) freshness signature for file-backed reads (`None` for pure search
    /// results invalidated only via mutation hooks or eviction).
    pub signature: Option<FileSignature>,
    /// Receipt ID of the original tool execution that populated this entry,
    /// so sibling cache hits preserve truthful provenance.
    pub provenance_receipt_id: Option<String>,
    /// Handle of the producer (e.g. `"parent"` or `"sub_1"`).
    pub producer_handle: String,
    /// Number of times a sibling read hit this entry.
    pub hit_count: u64,
}

impl BlackboardEntry {
    /// Approximate memory footprint in bytes used for LRU budget enforcement.
    pub fn byte_size(&self) -> usize {
        self.content.len()
            + self.content_sha256.len()
            + self.provenance_receipt_id.as_ref().map_or(0, String::len)
            + self.producer_handle.len()
    }
}

/// Result of a blackboard lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LookupOutcome {
    /// Fresh cache hit — caller can reuse the entry without re-reading disk.
    Hit(BlackboardEntry),
    /// Entry was not present in the blackboard.
    Miss,
    /// Entry existed, but its [`FileSignature`] no longer matches the live
    /// filesystem metadata (or the file disappeared); the stale entry has been
    /// evicted automatically.
    StaleEvicted,
}

/// Snapshot of blackboard telemetry counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlackboardStats {
    pub entries: usize,
    pub total_bytes: usize,
    pub max_entries: usize,
    pub max_bytes: usize,
    pub hits: u64,
    pub misses: u64,
    pub stale_evictions: u64,
    pub lru_evictions: u64,
    pub mutation_invalidations: u64,
}

#[derive(Debug)]
struct Inner {
    entries: HashMap<BlackboardKey, BlackboardEntry>,
    /// LRU recency queue: front = least recently used, back = most recently used.
    lru: VecDeque<BlackboardKey>,
    total_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
    hits: u64,
    misses: u64,
    stale_evictions: u64,
    lru_evictions: u64,
    mutation_invalidations: u64,
}

impl Inner {
    fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            lru: VecDeque::new(),
            total_bytes: 0,
            max_entries: max_entries.max(1),
            max_bytes: max_bytes.max(1),
            hits: 0,
            misses: 0,
            stale_evictions: 0,
            lru_evictions: 0,
            mutation_invalidations: 0,
        }
    }

    fn touch_lru(&mut self, key: &BlackboardKey) {
        if let Some(pos) = self.lru.iter().position(|k| k == key) {
            self.lru.remove(pos);
        }
        self.lru.push_back(key.clone());
    }

    fn remove_key(&mut self, key: &BlackboardKey) -> Option<BlackboardEntry> {
        let removed = self.entries.remove(key)?;
        self.total_bytes = self.total_bytes.saturating_sub(removed.byte_size());
        if let Some(pos) = self.lru.iter().position(|k| k == key) {
            self.lru.remove(pos);
        }
        Some(removed)
    }

    fn evict_to_budget(&mut self) {
        while self.entries.len() > self.max_entries || self.total_bytes > self.max_bytes {
            let Some(oldest) = self.lru.pop_front() else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.byte_size());
                self.lru_evictions += 1;
            }
        }
    }
}

/// Thread-safe, bounded, content-addressed read/search blackboard shared
/// across a parent session and all sibling subagents.
#[derive(Debug, Clone)]
pub struct SharedReadBlackboard {
    inner: Arc<RwLock<Inner>>,
}

impl Default for SharedReadBlackboard {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_ENTRIES, DEFAULT_MAX_BYTES)
    }
}

impl SharedReadBlackboard {
    /// Create a blackboard with explicit entry-count and byte-size caps.
    pub fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            inner: Arc::new(RwLock::new(Inner::new(max_entries, max_bytes))),
        }
    }

    /// Insert (or replace) an entry in the blackboard.
    ///
    /// Returns `false` if a single entry's byte size exceeds `max_bytes` (the
    /// entry is not cached so the memory invariant is never violated).
    pub fn insert(
        &self,
        key: BlackboardKey,
        content: impl Into<String>,
        signature: Option<FileSignature>,
        provenance_receipt_id: Option<String>,
        producer_handle: impl Into<String>,
    ) -> bool {
        let content = content.into();
        let content_sha256 = sha256_hex(content.as_bytes());
        let entry = BlackboardEntry {
            content,
            content_sha256,
            signature,
            provenance_receipt_id,
            producer_handle: producer_handle.into(),
            hit_count: 0,
        };
        let entry_bytes = entry.byte_size();

        let mut guard = self.inner.write().expect("blackboard lock poisoned");
        if entry_bytes > guard.max_bytes {
            return false;
        }
        if let Some(prev) = guard.entries.remove(&key) {
            guard.total_bytes = guard.total_bytes.saturating_sub(prev.byte_size());
            if let Some(pos) = guard.lru.iter().position(|k| k == &key) {
                guard.lru.remove(pos);
            }
        }
        guard.total_bytes += entry_bytes;
        guard.entries.insert(key.clone(), entry);
        guard.lru.push_back(key);
        guard.evict_to_budget();
        true
    }

    /// Convenience helper to record a file read directly against a workspace
    /// root, automatically capturing its O(1) [`FileSignature`].
    #[allow(clippy::too_many_arguments)]
    pub fn insert_file_read(
        &self,
        workspace_root: &Path,
        rel_path: &str,
        offset: usize,
        limit: Option<usize>,
        content: impl Into<String>,
        provenance_receipt_id: Option<String>,
        producer_handle: impl Into<String>,
    ) -> io::Result<BlackboardKey> {
        let key = BlackboardKey::file_read(rel_path, offset, limit).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid relative path for blackboard file read",
            )
        })?;
        let full_path = workspace_root.join(key.path_scope());
        let sig = FileSignature::from_path(&full_path)?;
        self.insert(
            key.clone(),
            content,
            Some(sig),
            provenance_receipt_id,
            producer_handle,
        );
        Ok(key)
    }

    /// Look up an entry and validate its O(1) [`FileSignature`] against the
    /// caller-supplied `current_signature`.
    ///
    /// For [`BlackboardKey::FileRead`]:
    /// - If the entry stores a signature, `current_signature` must equal it;
    ///   otherwise the entry is evicted immediately and [`LookupOutcome::StaleEvicted`]
    ///   is returned.
    /// - For [`BlackboardKey::SearchQuery`] without a file signature, any
    ///   present entry is returned as a hit until invalidated by mutation or
    ///   LRU eviction.
    pub fn get_with_signature(
        &self,
        key: &BlackboardKey,
        current_signature: Option<FileSignature>,
    ) -> LookupOutcome {
        let mut guard = self.inner.write().expect("blackboard lock poisoned");
        let is_stale = match guard.entries.get(key) {
            None => {
                guard.misses += 1;
                return LookupOutcome::Miss;
            }
            Some(entry) => match entry.signature {
                Some(stored_sig) => current_signature != Some(stored_sig),
                None => false,
            },
        };

        if is_stale {
            guard.remove_key(key);
            guard.stale_evictions += 1;
            return LookupOutcome::StaleEvicted;
        }

        let entry = guard
            .entries
            .get_mut(key)
            .expect("key verified present above");
        entry.hit_count += 1;
        let cloned = entry.clone();
        guard.hits += 1;
        guard.touch_lru(key);
        LookupOutcome::Hit(cloned)
    }

    /// Look up a file-read entry and perform O(1) freshness validation against
    /// `workspace_root/<path>` via `symlink_metadata`.
    pub fn get_file_read(
        &self,
        workspace_root: &Path,
        rel_path: &str,
        offset: usize,
        limit: Option<usize>,
    ) -> LookupOutcome {
        let Some(key) = BlackboardKey::file_read(rel_path, offset, limit) else {
            return LookupOutcome::Miss;
        };
        let full_path = workspace_root.join(key.path_scope());
        let current_sig = FileSignature::from_path(&full_path).ok();
        self.get_with_signature(&key, current_sig)
    }

    /// Look up a cached search query (invalidated by mutation or LRU).
    pub fn get_search(&self, key: &BlackboardKey) -> LookupOutcome {
        self.get_with_signature(key, None)
    }

    /// Targeted invalidation after a file mutation at `mutated_rel_path`.
    ///
    /// Evicts:
    /// - Every `FileRead` entry whose path matches `mutated_rel_path` (or lies
    ///   beneath it when a directory prefix is passed).
    /// - Every `SearchQuery` entry whose `scope_prefix` overlaps the mutated
    ///   path (either the search covers the mutated file, or the mutated prefix
    ///   contains the search scope).
    ///
    /// Returns the number of evicted entries.
    pub fn invalidate_path(&self, mutated_rel_path: &str) -> usize {
        let Some(norm) = normalize_rel_prefix(mutated_rel_path) else {
            return 0;
        };
        let mut guard = self.inner.write().expect("blackboard lock poisoned");
        let victims: Vec<BlackboardKey> = guard
            .entries
            .keys()
            .filter(|key| match key {
                BlackboardKey::FileRead { path, .. } => path_matches_prefix(path, &norm),
                BlackboardKey::SearchQuery { scope_prefix, .. } => {
                    path_matches_prefix(&norm, scope_prefix)
                        || path_matches_prefix(scope_prefix, &norm)
                }
            })
            .cloned()
            .collect();

        let count = victims.len();
        for victim in victims {
            guard.remove_key(&victim);
        }
        guard.mutation_invalidations += count as u64;
        count
    }

    /// Clear every entry in the blackboard.
    pub fn clear(&self) {
        let mut guard = self.inner.write().expect("blackboard lock poisoned");
        guard.entries.clear();
        guard.lru.clear();
        guard.total_bytes = 0;
    }

    /// Current entry count and telemetry counters.
    pub fn stats(&self) -> BlackboardStats {
        let guard = self.inner.read().expect("blackboard lock poisoned");
        BlackboardStats {
            entries: guard.entries.len(),
            total_bytes: guard.total_bytes,
            max_entries: guard.max_entries,
            max_bytes: guard.max_bytes,
            hits: guard.hits,
            misses: guard.misses,
            stale_evictions: guard.stale_evictions,
            lru_evictions: guard.lru_evictions,
            mutation_invalidations: guard.mutation_invalidations,
        }
    }
}

// ---------------------------------------------------------------------------
// w29 — the subagent tournament's blackboard adapter
// ---------------------------------------------------------------------------

/// The tournament-facing view of this blackboard.
///
/// The tournament module stays generic over [`ReadBlackboard`] so the shared
/// supervisor source compiles unchanged inside the `#[path]`-seam test crates
/// (whose `crate::memory` shim carries `slate_legacy` only). This is the ONE
/// adapter between the two: there is a single [`SharedReadBlackboard`] type
/// and a single implementation, never a copy.
impl crate::subagents::tournament::ReadBlackboard for SharedReadBlackboard {
    fn lookup(
        &self,
        workspace_root: &Path,
        rel_path: &str,
        offset: usize,
        limit: Option<usize>,
    ) -> crate::subagents::tournament::BoardLookup {
        use crate::subagents::tournament::BoardLookup;
        match self.get_file_read(workspace_root, rel_path, offset, limit) {
            LookupOutcome::Hit(entry) => {
                BoardLookup::Hit(crate::subagents::tournament::BoardEntry {
                    content: entry.content,
                    content_sha256: entry.content_sha256,
                    provenance_receipt_id: entry.provenance_receipt_id,
                    producer_handle: entry.producer_handle,
                })
            }
            LookupOutcome::Miss => BoardLookup::Miss,
            LookupOutcome::StaleEvicted => BoardLookup::Stale,
        }
    }

    fn store(
        &self,
        workspace_root: &Path,
        rel_path: &str,
        offset: usize,
        limit: Option<usize>,
        content: &str,
        provenance_receipt_id: Option<String>,
        producer_handle: &str,
    ) -> io::Result<String> {
        // The digest is the one the board computes for the stored entry, so a
        // fresh read and a later cache hit report the same content address.
        let digest = sha256_hex(content.as_bytes());
        self.insert_file_read(
            workspace_root,
            rel_path,
            offset,
            limit,
            content.to_owned(),
            provenance_receipt_id,
            producer_handle,
        )?;
        Ok(digest)
    }

    fn invalidate(&self, mutated_rel_path: &str) -> usize {
        self.invalidate_path(mutated_rel_path)
    }

    fn stats(&self) -> crate::subagents::tournament::BoardStats {
        let stats = self.stats();
        crate::subagents::tournament::BoardStats {
            entries: stats.entries,
            hits: stats.hits,
            stale_evictions: stats.stale_evictions,
            mutation_invalidations: stats.mutation_invalidations,
        }
    }
}

//! M8d-d1-scout — subagent permit pools (pure fold; no I/O, no tasks, no
//! provider).
//!
//! Two concurrency pools (`kern/engine/subagents.py`: `_get_subagent_semaphore`
//! and `_get_ro_semaphore`, h127 dossier C3): writers keep
//! `KEPIK_SUBAGENT_CONCURRENCY` (default 3), readers keep
//! `KEPIK_SUBAGENT_RO_CONCURRENCY` (default 6) and never wait behind a
//! mutating sibling. The fold owns lease bookkeeping only: each granted lease
//! records the grant time and the wall-clock deadline STAMPED AT ACQUISITION
//! (h127 C1 — queue time is structurally outside every budget computed from
//! the lease). Queue entries are FIFO, are dropped by a queued-cancel (the
//! zombie guard's release path, G5-C46), and re-grant when a slot frees.
//!
//! All times are SECONDS (injectable `f64` clocks, no `Instant`).

use std::collections::{BTreeMap, VecDeque};
use std::path::{Component, Path};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

/// Default writer permits (`KEPIK_SUBAGENT_CONCURRENCY`).
pub(crate) const WRITER_PERMITS: usize = 3;
/// Default reader permits (`KEPIK_SUBAGENT_RO_CONCURRENCY`).
pub(crate) const READER_PERMITS: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PermitKind {
    /// `mode="rw"` children: the write pool.
    Writer,
    /// `mode="ro"` children: the separate reader pool.
    Reader,
}

impl PermitKind {
    pub(crate) fn capacity(self) -> usize {
        match self {
            PermitKind::Writer => WRITER_PERMITS,
            PermitKind::Reader => READER_PERMITS,
        }
    }
}

/// A held permit. `deadline_s` is stamped at acquisition: the queue wait
/// happens BEFORE this struct exists, so queued time can never eat a budget.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PermitLease {
    pub handle: String,
    pub kind: PermitKind,
    pub granted_at: f64,
    pub deadline_s: Option<f64>,
}

/// The acquire outcome: a free slot grants immediately; otherwise the
/// request queues (FIFO) and may later be granted by a release, or dropped
/// by a cancel.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PermitDisposition {
    Granted(PermitLease),
    Queued { queued_at: f64 },
}

#[derive(Debug, Clone)]
struct QueuedRequest {
    handle: String,
    kind: PermitKind,
    queued_at: f64,
    timeout_s: Option<f64>,
}

/// The dual-pool registry. The clock is injectable everywhere (`now` floats;
/// no `Instant`), so stall/budget interplay is testable.
#[derive(Debug, Default)]
pub(crate) struct PermitPools {
    held: BTreeMap<String, PermitLease>,
    writers_held: usize,
    readers_held: usize,
    queue: VecDeque<QueuedRequest>,
}

impl PermitPools {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn writers_held(&self) -> usize {
        self.writers_held
    }

    pub(crate) fn readers_held(&self) -> usize {
        self.readers_held
    }

    pub(crate) fn held_count(&self) -> usize {
        self.held.len()
    }

    pub(crate) fn queued_len(&self) -> usize {
        self.queue.len()
    }

    pub(crate) fn is_held(&self, handle: &str) -> bool {
        self.held.contains_key(handle)
    }

    pub(crate) fn lease(&self, handle: &str) -> Option<&PermitLease> {
        self.held.get(handle)
    }

    pub(crate) fn queued(&self, handle: &str) -> bool {
        self.queue.iter().any(|entry| entry.handle == handle)
    }

    fn grant(
        &mut self,
        handle: String,
        kind: PermitKind,
        timeout_s: Option<f64>,
        now: f64,
    ) -> PermitLease {
        match kind {
            PermitKind::Writer => self.writers_held += 1,
            PermitKind::Reader => self.readers_held += 1,
        }
        let lease = PermitLease {
            handle: handle.clone(),
            kind,
            granted_at: now,
            // h127 C1: the wall-clock budget starts at ACQUISITION, never at
            // spawn — queue time is not the child's fault.
            deadline_s: timeout_s.map(|timeout| now + timeout),
        };
        self.held.insert(handle, lease.clone());
        lease
    }

    /// Acquire a permit at `now`. A free slot grants immediately with the
    /// deadline stamped NOW (queue time excluded by construction); otherwise
    /// the request queues FIFO.
    ///
    /// Idempotent per handle: a handle is EITHER held OR queued, never both,
    /// and never twice. A duplicate acquire returns the existing disposition
    /// instead of double-counting the pool — a double grant would leak a
    /// permit for the child's whole lifetime (permit exhaustion).
    pub(crate) fn acquire(
        &mut self,
        handle: &str,
        kind: PermitKind,
        now: f64,
        timeout_s: Option<f64>,
    ) -> PermitDisposition {
        if let Some(lease) = self.held.get(handle) {
            return PermitDisposition::Granted(lease.clone());
        }
        if let Some(request) = self.queue.iter().find(|request| request.handle == handle) {
            return PermitDisposition::Queued {
                queued_at: request.queued_at,
            };
        }
        let held_here = match kind {
            PermitKind::Writer => self.writers_held,
            PermitKind::Reader => self.readers_held,
        };
        if held_here < kind.capacity() {
            return PermitDisposition::Granted(self.grant(handle.to_owned(), kind, timeout_s, now));
        }
        self.queue.push_back(QueuedRequest {
            handle: handle.to_owned(),
            kind,
            queued_at: now,
            timeout_s,
        });
        PermitDisposition::Queued { queued_at: now }
    }

    /// Release a held lease and grant freed slots to queued requests (FIFO,
    /// per-kind capacity). Returns the released lease.
    ///
    /// This is the universal terminal path: it FIRST drops any still-queued
    /// request for the same handle, so a child cancelled while still waiting
    /// for a permit can never be granted a slot it will not use (which would
    /// otherwise leak a permit until restart). Releasing an unknown or
    /// already-released handle is a no-op — the counters can never underflow.
    pub(crate) fn release(&mut self, handle: &str, now: f64) -> Option<PermitLease> {
        let _ = self.cancel_queued(handle);
        let lease = self.held.remove(handle)?;
        match lease.kind {
            PermitKind::Writer => self.writers_held -= 1,
            PermitKind::Reader => self.readers_held -= 1,
        }
        // Grant queued requests while slots are free (FIFO, per-kind).
        while let Some(index) = self.queue.iter().position(|request| {
            let held_here = match request.kind {
                PermitKind::Writer => self.writers_held,
                PermitKind::Reader => self.readers_held,
            };
            held_here < request.kind.capacity()
        }) {
            let request = self.queue.remove(index).expect("index from position");
            self.grant(request.handle, request.kind, request.timeout_s, now);
        }
        Some(lease)
    }

    /// Drop a queued request (the queued-cancel zombie guard's release
    /// path). Returns true when a queued request was actually dropped.
    pub(crate) fn cancel_queued(&mut self, handle: &str) -> bool {
        let Some(index) = self
            .queue
            .iter()
            .position(|request| request.handle == handle)
        else {
            return false;
        };
        self.queue.remove(index).expect("index from position");
        true
    }
}

// ===========================================================================
// Sub-Agents vNext — Capability-Enforced Territory Leases (`TerritoryLeaseTable`)
// ===========================================================================

/// Maximum allowed nesting depth for subagent spawning (`depth <= 2`).
/// Depth 0 = root parent, depth 1 = child, depth 2 = leaf grandchild (cannot
/// spawn further children).
pub(crate) const MAX_SUBAGENT_DEPTH: usize = 2;

/// Maximum concurrent live children enforced by construction on the lease table.
pub(crate) const MAX_LIVE_CHILDREN: usize = super::DELEGATE_SPAWN_LIMIT;

/// Access mode for a territory lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LeaseMode {
    /// Concurrent read-only lease: may coexist with other `ReadOnly` leases on
    /// overlapping prefixes, but conflicts with any overlapping `ReadWrite`
    /// lease.
    ReadOnly,
    /// Exclusive read-write lease: conflicts with EVERY overlapping lease
    /// (both `ReadWrite` and `ReadOnly`) held by any other handle.
    ReadWrite,
}

/// A granted territory lease owned by one subagent handle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TerritoryLease {
    pub lease_id: u64,
    pub handle: String,
    /// Normalized workspace-relative path prefix (`""` denotes the entire
    /// workspace root).
    pub prefix: String,
    pub mode: LeaseMode,
    pub depth: usize,
}

/// Deterministic error returned when a territory lease request is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum LeaseError {
    #[error("invalid territory prefix '{raw}': must be workspace-relative without '..' or NUL")]
    InvalidPrefix { raw: String },
    #[error("subagent depth {depth} exceeds maximum allowed depth {max_depth}")]
    DepthExceeded { depth: usize, max_depth: usize },
    #[error("live child limit reached ({active} active >= max {max_children})")]
    MaxChildrenReached { active: usize, max_children: usize },
    #[error("handle '{handle}' already holds an active territory lease on '{existing_prefix}'")]
    DuplicateHandle {
        handle: String,
        existing_prefix: String,
    },
    #[error(
        "territory conflict for '{handle}' ({requested_mode:?} on '{requested_prefix}'): \
         overlaps '{conflict_handle}' ({conflict_mode:?} on '{conflict_prefix}')"
    )]
    Conflict {
        handle: String,
        requested_prefix: String,
        requested_mode: LeaseMode,
        conflict_handle: String,
        conflict_prefix: String,
        conflict_mode: LeaseMode,
    },
}

/// Normalize a territory prefix into a canonical workspace-relative form.
///
/// `""`, `"."`, and `"./"` normalize to `""` (the entire workspace root).
/// Rejects absolute paths, parent traversal (`..`), and NUL bytes.
pub(crate) fn normalize_territory_prefix(raw: &str) -> Result<String, LeaseError> {
    let trimmed = raw.trim();
    if trimmed.contains('\0') {
        return Err(LeaseError::InvalidPrefix {
            raw: raw.to_owned(),
        });
    }
    if trimmed.is_empty() || trimmed == "." || trimmed == "./" {
        return Ok(String::new());
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        return Err(LeaseError::InvalidPrefix {
            raw: raw.to_owned(),
        });
    }
    let mut parts: Vec<String> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(seg) => {
                let Some(s) = seg.to_str() else {
                    return Err(LeaseError::InvalidPrefix {
                        raw: raw.to_owned(),
                    });
                };
                if !s.is_empty() {
                    parts.push(s.to_owned());
                }
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(LeaseError::InvalidPrefix {
                    raw: raw.to_owned(),
                });
            }
        }
    }
    Ok(parts.join("/"))
}

/// Returns `true` when `path` equals `prefix` or sits beneath `prefix` on a
/// component boundary (`crates/kepik-core/src` is under `crates/kepik-core`,
/// while `crates/kepik-core-extra` is NOT).
pub(crate) fn prefix_contains(prefix: &str, path: &str) -> bool {
    if prefix.is_empty() {
        return true;
    }
    if path == prefix {
        return true;
    }
    path.strip_prefix(prefix)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// Two normalized prefixes overlap iff either contains the other.
pub(crate) fn prefixes_overlap(a: &str, b: &str) -> bool {
    prefix_contains(a, b) || prefix_contains(b, a)
}

#[derive(Debug)]
struct TerritoryLeaseState {
    next_id: u64,
    max_depth: usize,
    max_children: usize,
    active: BTreeMap<String, TerritoryLease>,
}

impl TerritoryLeaseState {
    fn new(max_depth: usize, max_children: usize) -> Self {
        Self {
            next_id: 1,
            max_depth,
            max_children,
            active: BTreeMap::new(),
        }
    }
}

/// Capability-enforced territory lease table.
///
/// Guarantees by construction:
/// - Exclusive `ReadWrite` leases on normalized path prefixes;
/// - Concurrent `ReadOnly` leases allowed on overlapping prefixes;
/// - Overlapping `rw-rw`, `rw-ro`, and `ro-rw` leases rejected deterministically;
/// - `depth <= 2` and `max_children <= 4` enforced on every acquisition;
/// - Automatic lease release via [`TerritoryLeaseGuard`] on drop, completion,
///   or cancellation/abort.
#[derive(Debug, Clone)]
pub(crate) struct TerritoryLeaseTable {
    state: Arc<Mutex<TerritoryLeaseState>>,
}

impl Default for TerritoryLeaseTable {
    fn default() -> Self {
        Self::new()
    }
}

impl TerritoryLeaseTable {
    /// Construct a lease table enforcing the canonical Sub-Agents vNext bounds
    /// (`depth <= 2`, `max_children <= 4`).
    pub(crate) fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(TerritoryLeaseState::new(
                MAX_SUBAGENT_DEPTH,
                MAX_LIVE_CHILDREN,
            ))),
        }
    }

    /// Construct a lease table with tighter caller-provided caps; values above
    /// the architectural ceilings (`MAX_SUBAGENT_DEPTH = 2`,
    /// `MAX_LIVE_CHILDREN = 4`) are clamped down by construction so no caller
    /// can bypass the ban list.
    pub(crate) fn with_bounds(max_depth: usize, max_children: usize) -> Self {
        Self {
            state: Arc::new(Mutex::new(TerritoryLeaseState::new(
                max_depth.min(MAX_SUBAGENT_DEPTH),
                max_children.min(MAX_LIVE_CHILDREN),
            ))),
        }
    }

    /// Acquire a territory lease and return an RAII [`TerritoryLeaseGuard`]
    /// that automatically releases the lease on drop, completion, or panic/abort.
    pub(crate) fn acquire(
        &self,
        handle: &str,
        raw_prefix: &str,
        mode: LeaseMode,
        depth: usize,
    ) -> Result<TerritoryLeaseGuard, LeaseError> {
        let prefix = normalize_territory_prefix(raw_prefix)?;
        let mut guard = self.state.lock().expect("territory lease lock poisoned");

        if depth > guard.max_depth {
            return Err(LeaseError::DepthExceeded {
                depth,
                max_depth: guard.max_depth,
            });
        }
        if let Some(existing) = guard.active.get(handle) {
            return Err(LeaseError::DuplicateHandle {
                handle: handle.to_owned(),
                existing_prefix: existing.prefix.clone(),
            });
        }
        if guard.active.len() >= guard.max_children {
            return Err(LeaseError::MaxChildrenReached {
                active: guard.active.len(),
                max_children: guard.max_children,
            });
        }

        // BTreeMap iteration order makes conflict selection deterministic.
        for existing in guard.active.values() {
            if !prefixes_overlap(&prefix, &existing.prefix) {
                continue;
            }
            let conflicts = matches!(
                (mode, existing.mode),
                (LeaseMode::ReadWrite, LeaseMode::ReadWrite)
                    | (LeaseMode::ReadWrite, LeaseMode::ReadOnly)
                    | (LeaseMode::ReadOnly, LeaseMode::ReadWrite)
            );
            if conflicts {
                return Err(LeaseError::Conflict {
                    handle: handle.to_owned(),
                    requested_prefix: prefix,
                    requested_mode: mode,
                    conflict_handle: existing.handle.clone(),
                    conflict_prefix: existing.prefix.clone(),
                    conflict_mode: existing.mode,
                });
            }
        }

        let lease_id = guard.next_id;
        guard.next_id += 1;
        let lease = TerritoryLease {
            lease_id,
            handle: handle.to_owned(),
            prefix,
            mode,
            depth,
        };
        guard.active.insert(handle.to_owned(), lease.clone());
        Ok(TerritoryLeaseGuard {
            table: Arc::clone(&self.state),
            lease,
            released: false,
        })
    }

    /// Release a lease explicitly by handle (idempotent). Returns the released
    /// lease if one was active.
    pub(crate) fn release(&self, handle: &str) -> Option<TerritoryLease> {
        let mut guard = self.state.lock().expect("territory lease lock poisoned");
        guard.active.remove(handle)
    }

    /// Verify whether `handle` currently holds write authority over
    /// `raw_rel_path` (normalized relative path inside the handle's `ReadWrite`
    /// territory). Fails closed on invalid paths, missing leases, or `ReadOnly`
    /// leases.
    pub(crate) fn check_write_access(&self, handle: &str, raw_rel_path: &str) -> bool {
        let Ok(path) = normalize_territory_prefix(raw_rel_path) else {
            return false;
        };
        if path.is_empty() {
            return false;
        }
        let guard = self.state.lock().expect("territory lease lock poisoned");
        match guard.active.get(handle) {
            Some(lease) if lease.mode == LeaseMode::ReadWrite => {
                prefix_contains(&lease.prefix, &path)
            }
            _ => false,
        }
    }

    /// Verify whether `handle` currently holds read authority over
    /// `raw_rel_path` (either `ReadOnly` or `ReadWrite` lease covering the
    /// path). Fails closed on invalid paths or missing leases.
    pub(crate) fn check_read_access(&self, handle: &str, raw_rel_path: &str) -> bool {
        let Ok(path) = normalize_territory_prefix(raw_rel_path) else {
            return false;
        };
        if path.is_empty() {
            return false;
        }
        let guard = self.state.lock().expect("territory lease lock poisoned");
        match guard.active.get(handle) {
            Some(lease) => prefix_contains(&lease.prefix, &path),
            None => false,
        }
    }

    /// Number of currently active territory leases.
    pub(crate) fn active_count(&self) -> usize {
        let guard = self.state.lock().expect("territory lease lock poisoned");
        guard.active.len()
    }

    /// Look up the active lease for `handle`, if any.
    pub(crate) fn get(&self, handle: &str) -> Option<TerritoryLease> {
        let guard = self.state.lock().expect("territory lease lock poisoned");
        guard.active.get(handle).cloned()
    }

    /// Snapshot all currently active leases in deterministic handle order.
    pub(crate) fn snapshot(&self) -> Vec<TerritoryLease> {
        let guard = self.state.lock().expect("territory lease lock poisoned");
        guard.active.values().cloned().collect()
    }
}

/// RAII lease guard that automatically releases its territory lease on drop,
/// completion, or cancellation/abort.
#[derive(Debug)]
pub(crate) struct TerritoryLeaseGuard {
    table: Arc<Mutex<TerritoryLeaseState>>,
    lease: TerritoryLease,
    released: bool,
}

impl TerritoryLeaseGuard {
    pub(crate) fn lease(&self) -> &TerritoryLease {
        &self.lease
    }

    /// Explicitly release the lease before drop (idempotent).
    pub(crate) fn release(mut self) -> Option<TerritoryLease> {
        self.release_inner()
    }

    fn release_inner(&mut self) -> Option<TerritoryLease> {
        if self.released {
            return None;
        }
        self.released = true;
        let Ok(mut guard) = self.table.lock() else {
            return None;
        };
        // Only remove if this guard's exact lease_id is still installed, so a
        // later re-acquisition by the same handle is never clobbered.
        let matches_id = guard
            .active
            .get(&self.lease.handle)
            .is_some_and(|current| current.lease_id == self.lease.lease_id);
        if matches_id {
            guard.active.remove(&self.lease.handle)
        } else {
            None
        }
    }
}

impl Drop for TerritoryLeaseGuard {
    fn drop(&mut self) {
        let _ = self.release_inner();
    }
}

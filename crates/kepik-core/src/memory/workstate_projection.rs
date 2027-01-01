//! Partial journal-derived WorkState projection for M2/M5 evidence.
//!
//! This is deliberately not the complete M5 reducer/cache. Journal events are
//! the sole input; this value is rebuilt in memory and never persisted as
//! authority. Non-task tables currently expose a reduced evidence schema, not
//! the complete Python reducer (fingerprints and freshness remain partial).
//!
//! SYN-07 slice S1 (MW-01/02/03) extends the ordered reducer toward the frozen
//! Python oracle (`kern/workstate.py`) for record identity / authority /
//! provenance: decision origin-rank protection (`fold=1`) with restate truthy
//! guards and a stable creation `ev` anchor; Python-exact `one_line`
//! (character cap, `str(v or "")` coercion, U+001C-1F whitespace) and
//! `norm_text` (keeps `_`); unique id-less hypothesis ids (`h1,h2,…` via a
//! `next_hypothesis` counter) with a create/restate split; and per-record
//! `wseq` honoring for decision/hypothesis/note.
//!
//! Scoped wseq parity boundary (S1 history): after S1 the global `wseq`
//! counter matched Python exactly for journals whose record-mutating kinds
//! were `{task, todo, note, hypothesis, decision}`; MW-05/06 below extend that
//! scope to the attempt/receipt/held-write bump sites.
//!
//! SYN-07 slice MW-05/MW-06 extends the ordered reducer to the attempt ledger
//! (cognitive-architecture mechanism C1: "stop repeating failed approaches"):
//! receipt-derived attempt rows (`_args_from_receipt` + `_attempt_for_fp`),
//! the per-tool held grammar (read/write/edit/map/exec/py-scratch with coverage
//! ranges, `of N` totals, constraint guard and role upgrades), verify promotion
//! (`VERIFY_RX_CMD` + negative-first `verification_receipt`, task `verified`
//! link incl. F-13 verify-after-link), `goalless_streak`, and the full
//! attempt-event ledger (id->call_id->fp resolution, row creation with verbatim
//! provided fingerprints, blocks, derived tries, goal/hypothesis links,
//! exit_code/evidence/touched/touched_sigs/sigs_src, last_ev=max, wseq).
//!
//! Scoped wseq parity boundary: after MW-05/06 the global `wseq` counter matches
//! Python exactly for journals whose record-mutating kinds are
//! `{task, todo, note, hypothesis, decision, action, tool_result, attempt}`
//! plus receipt-derived held writes (`record_held` bumps). `held` snapshots
//! take wseq from the payload and never bump the counter in either
//! implementation. The `episode` fold still does NOT bump (its bump sites
//! belong to MW-07), so journals containing episodes remain divergent on the
//! global counter.
//!
//! Deferred (owning later slices, NOT implemented here):
//! - MW-04 held record completeness (rel/sig/outline/content_hash/turn/
//!   attempts/wseq fields) + wseq-guarded snapshot merge. The receipt held
//!   grammar below merges the fields the record already carries; the write/edit
//!   sig re-stamp is deferred with the `sig` field (the global wseq bump IS
//!   applied, so counter parity holds).
//! - MW-07 episode/absorb_span dispatch (constraints are a tidy() product, M5).
//! - MW-08 canonical fingerprint / salient targets / args_digest port. Until
//!   then: creation-time `touched` stays empty (event-provided touched IS
//!   folded), the bridge keeps its `sha1:`-prefixed fingerprints and partial
//!   read-slice/exec-identity classes, and `py` receipts classify as "other"
//!   rather than "py" — so `goalless_streak` for py-class receipts diverges
//!   until MW-08 (exec/write/edit/mcp/read classes are exact).
//!
//! MW-06-RB intentional difference (PRESERVED, pinned by regression): the
//! oracle `_attempt_for_fp` re-coalesces a retry onto a `rolled_back` row
//! (`_fp_index` is never pruned on rollback); the native fold deliberately
//! creates a fresh row instead, so a rolled-back dead end never absorbs the
//! retried branch. Pinned by
//! `rolled_back_fingerprint_does_not_absorb_the_retried_branch_attempt` and
//! `rolled_back_fingerprint_is_not_recoalesced_by_receipt_derivation`.
//!
//! Oracle quirks reproduced + flagged (not silently fixed):
//! - Hypothesis `predicts` caps at 160 chars on creation but 240 on update
//!   (workstate.py:584 vs :593). S1 mirrors both caps for parity; candidate
//!   oracle defect for the M5 golden owner.
//! - Attempt `tries` is DERIVED, not a high-water mark: every attempt event
//!   recomputes max(1, len(evs)+blocks) and only then raises to the event's
//!   `tries`, so a later event with smaller `tries` SHRINKS the count
//!   (workstate.py:992-996). Pinned by `attempt_tries_floor_is_not_high_water`.
//! - `record_held` replaces the row: a repeat read receipt without coverage
//!   resets `total_lines` to 0 while ranges/first_ev survive the union merge
//!   (workstate.py:643-655). Pinned by
//!   `held_read_without_coverage_resets_total_oracle_quirk`.
//! - `reduce()` folds the LAST TWO events of every batch with `live=True`
//!   (workstate.py:383-388), which decides attempt `sigs_src` "live" vs
//!   "rehydrated" and receipt sig re-stamping. The native fold reproduces the
//!   same tail-live window for full replays and cache tails. A consequence,
//!   oracle-verified and reproduced: `sigs_src` is NOT cache-boundary stable —
//!   a receipt folded as the tail of a cached prefix stamps "live" while the
//!   same receipt mid-journal in a full replay stays "rehydrated". Pinned by
//!   `attempt_sigs_src_follows_the_tail_live_window` and
//!   `cache_roundtrip_carries_the_ledger_and_tail_continues_numbering`.
//!
//! SYN-07 S1 review fixes (REVIEW-SYN-07-S1 F1/F2) — coercion parity:
//! - F2: task `verified`/`blocked_by` now use the oracle's RAW `str(v)[:80]`
//!   (`py_str_scalar` + `truncate_chars`): Python str coercion with no `or ""`
//!   filter and a character cut, NO whitespace collapse and NO ellipsis
//!   (workstate.py:1059-1062). Previously they went through `one_line`. The
//!   typed fold coerces falsy scalars (0 -> "0", false -> "False"); the legacy
//!   todo fold pre-coerces `str(v or "")` first (workstate.py:1090-1091).
//!   `done_when`/`text` and decision/hypothesis/note text still use `one_line`,
//!   which the oracle genuinely uses there.
//! - F1: hypothesis `attempts` items coerce via plain `str(a)` (`py_str_scalar`,
//!   workstate.py:586/:595), so falsy items render "0"/"None"/"False" instead of
//!   collapsing to "" (the prior `str(v or "")` was S1-introduced).
//!
//! Intentional out-of-contract coercion boundaries (NOT oracle parity; the
//! emitter never stamps these shapes). Each is pinned by a regression test that
//! pins the CURRENT native behavior so it stays deliberate, not accidental:
//! - F3: task `status` is string-only (`as_str`); a non-string status keeps the
//!   prior status where the oracle coerces str(status) and falls back to
//!   "pending" (workstate.py:1052-1054).
//! - F4: task `parent_id` uses `str(v or "")` (`py_truthy_str`); a falsy
//!   non-string parent_id folds "" where the oracle uses str(v)
//!   (workstate.py:1055-1056).
//! - F5: note ids skip bool and underscore numeric strings ("1_0"); the oracle
//!   coerces int(True)=1 / int(False)=0 and int("1_0")=10 (workstate.py:556).
//! - F6: `honor_wseq` adopts only positive int payload wseq; negative/float/
//!   string/bool shapes fall back to a global bump where the oracle int()-coerces
//!   and adopts them (workstate.py:588/:596/:611/:620).
//! - F7: receipt/attempt/snapshot scalar coercions require canonical shapes
//!   (the emitter never stamps these): a bool `exit_code` is ignored (`as_i64`)
//!   where the oracle stores int(True)=1 (workstate.py:717/986); string/float
//!   `tries` are ignored where the oracle int()-coerces ('5'->5, 2.9->2,
//!   workstate.py:995-996); a string `touched` is skipped where the oracle
//!   iterates chars ('abc'->a,b,c, workstate.py:998); non-string task `evidence`
//!   items are dropped (`filter_map(as_str)`) where the oracle str()-coerces
//!   ([5,None,True]->['5','None','True'], workstate.py:1064); snapshot
//!   `role`/`stale`/`first_ev` use as_str/as_bool/as_u64 defaults where the oracle
//!   coerces (role=5->'5', stale='yes'->True, first_ev='7'->7,
//!   workstate.py:2749-2754). The task-id trim NOW uses `python_strip`
//!   (in-contract F-13 goal-link identity, fixed); these remaining coercion
//!   shapes stay deliberate boundaries, pinned by
//!   `out_of_contract_scalar_coercions_are_not_applied`.
use super::pager::{PY_I_CLASS, PY_SPACE_CLASS};
use crate::native_journal::NativeEvent;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha1::{Digest, Sha1};
use sha2::Sha256;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const TASK_STATUSES: &[&str] = &[
    "pending",
    "active",
    "done",
    "blocked",
    "dropped",
    "rolled_back",
];
// This is the Rust cache envelope version, distinct from the projected
// `kepik.workstate/2` data schema. Replay v5 prefixes from the journal because
// their inconclusive attempts may include calls that were never dispatched.
// Held keys and file fingerprints depend on the host's path semantics. A
// foreign envelope can be rebuilt from the journal, never used as a prefix.
const V6_CACHE_OWNER: &str = "kepik.rust.partial-workstate-cache/6";
const WINDOWS_CACHE_OWNER: &str = "kepik.rust.partial-workstate-cache/7-windows";
#[cfg(not(windows))]
const CACHE_OWNER: &str = V6_CACHE_OWNER;
#[cfg(windows)]
const CACHE_OWNER: &str = WINDOWS_CACHE_OWNER;
const LEGACY_CACHE_OWNER: &str = "kepik.rust.partial-workstate-cache/1";
const PREVIOUS_CACHE_OWNERS: &[&str] = &[
    LEGACY_CACHE_OWNER,
    "kepik.rust.partial-workstate-cache/2",
    "kepik.rust.partial-workstate-cache/3",
    "kepik.rust.partial-workstate-cache/4",
    "kepik.rust.partial-workstate-cache/5",
    #[cfg(windows)]
    V6_CACHE_OWNER,
    #[cfg(not(windows))]
    WINDOWS_CACHE_OWNER,
];
const CACHE_TABLES: &[&str] = &[
    "meta",
    "tasks",
    "attempts",
    "hypotheses",
    "decisions",
    "notes",
    "held",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskProjectionRecord {
    pub id: String,
    pub text: String,
    pub status: String,
    pub parent_id: String,
    pub done_when: String,
    pub verified: String,
    pub evidence: Vec<String>,
    pub blocked_by: String,
    pub created_wseq: u64,
    pub updated_wseq: u64,
    pub updated_ev: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AttemptProjectionRecord {
    pub id: String,
    pub fp: String,
    pub fp_class: String,
    pub tool: String,
    pub target: String,
    pub call_id: String,
    pub goal_id: String,
    pub hypothesis_id: String,
    pub verdict: String,
    pub tries: u64,
    pub blocks: u64,
    pub first_ev: u64,
    pub last_ev: u64,
    pub exit_code: Option<i64>,
    pub evidence: String,
    pub evs: Vec<u64>,
    pub why: String,
    pub requests: u64,
    pub verified: bool,
    pub error_kind: String,
    /// Paths this attempt acts on. Creation-time salient-target extraction is
    /// deferred to MW-08, so rows start empty; explicit attempt events may
    /// provide up to 24 paths (workstate.py:997-998).
    pub touched: Vec<String>,
    /// Freshness signatures for `touched` (size, mtime_ns); `None` means the
    /// path did not exist when stamped. Event-provided pairs are adopted
    /// verbatim; receipts re-stamp via stat when the row carries no sigs.
    pub touched_sigs: Vec<Option<[i64; 2]>>,
    /// "live" | "rehydrated" | "" — provenance of `touched_sigs`. The oracle
    /// folds the last two events of every reduce batch as live.
    pub sigs_src: String,
    pub wseq: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HypothesisProjectionRecord {
    pub id: String,
    pub statement: String,
    pub status: String,
    pub predicts: String,
    pub goal_id: String,
    pub attempts: Vec<String>,
    pub settled_by: String,
    pub ev: u64,
    pub wseq: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DecisionProjectionRecord {
    pub id: String,
    pub text: String,
    pub why: String,
    pub status: String,
    pub supersedes: String,
    pub origin: String,
    pub ev: u64,
    pub wseq: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NoteProjectionRecord {
    pub id: i64,
    pub text: String,
    pub kind: String,
    pub status: String,
    pub ev: u64,
    pub wseq: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HeldProjectionRecord {
    pub path: String,
    pub role: String,
    pub stale: bool,
    pub ranges: Vec<[u64; 2]>,
    pub total_lines: u64,
    pub content_ref: String,
    pub first_ev: u64,
    pub last_ev: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskProjection {
    pub schema: String,
    pub watermark: u64,
    pub wseq: u64,
    pub next_task: u64,
    /// Id-less hypothesis counter (Python `WorkState._next["h"]`). Independent
    /// of explicit hypothesis ids; persisted in the cache so a folded tail
    /// continues `h{n+1}` numbering after a cached prefix.
    #[serde(default)]
    pub next_hypothesis: u64,
    /// Id-less attempt counter (Python `WorkState._next["a"]`). Persisted in
    /// the cache so a folded tail continues `a{n+1}` numbering after a cached
    /// prefix.
    #[serde(default)]
    pub next_attempt: u64,
    /// Structural goal-less signal (Python `WorkState.goalless_streak`,
    /// §5.3b): consecutive receipts whose attempt serves neither a task nor a
    /// hypothesis, belongs to a goal-less class (exec/py/write/edit/mcp) and
    /// produced no verified effect. Reset by an effect, never by vocabulary.
    #[serde(default)]
    pub goalless_streak: u64,
    pub typed_task_events_seen: bool,
    /// Current objective text (Python `WorkState.objective`): the last
    /// explicit `objective` event, or the first meaningful `user` text when
    /// no objective exists. The anchor is stable: restating the same text
    /// does not move `objective_ev`.
    #[serde(default)]
    pub objective: String,
    /// Journal `n` at which the current objective text was set.
    #[serde(default)]
    pub objective_ev: u64,
    /// Competing-claim count from `wstate` events; sticky (a zero/absent
    /// value keeps the previous count, matching Python).
    #[serde(default)]
    pub conflicts: i64,
    /// Last `wstate` census: integer/boolean payload fields except n/kind,
    /// replaced wholesale on each wstate event (Python `_last_census`).
    #[serde(default)]
    pub last_census: BTreeMap<String, CensusValue>,
    pub tasks: BTreeMap<String, TaskProjectionRecord>,
    pub attempts: BTreeMap<String, AttemptProjectionRecord>,
    pub hypotheses: BTreeMap<String, HypothesisProjectionRecord>,
    pub decisions: BTreeMap<String, DecisionProjectionRecord>,
    pub notes: BTreeMap<String, NoteProjectionRecord>,
    pub held: BTreeMap<String, HeldProjectionRecord>,
    #[serde(skip)]
    call_index: HashMap<String, String>,
    /// Fingerprint -> attempt id (Python `WorkState._fp_index`). Never pruned
    /// on rollback; the MW-06-RB rolled_back skip lives in `attempt_for_fp`.
    #[serde(skip)]
    fp_index: HashMap<String, String>,
    #[serde(skip)]
    cwd: String,
}

/// One absorbed `wstate` census value. Python's filter is `isinstance(v, int)`
/// — which includes `bool` — so integer and bool shapes are preserved exactly;
/// floats and strings are not census values. `UInt` keeps positive integers
/// beyond `i64::MAX` that still fit the JSON parser's `u64` (Python ints are
/// arbitrary precision; values beyond `u64` are parsed as f64 by the workspace
/// JSON parser and are a documented parse-layer boundary).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum CensusValue {
    Int(i64),
    UInt(u64),
    Bool(bool),
}

/// Tables with partial journal-derived content. This list is not a declaration
/// of complete field/behavior parity with the Python WorkState schema. After
/// SYN-07 MW-05/06 the attempt ledger folds receipt-derived rows, the per-tool
/// held grammar, verify promotion and goalless_streak, and the global counter
/// is Python-exact for `{task,todo,note,hypothesis,decision,action,tool_result,
/// attempt}` journals plus receipt-held writes; episode bump sites (MW-07),
/// held record completeness (MW-04) and canonical fingerprints (MW-08) remain
/// deferred (see the module header).
pub const PROJECTED_TABLES: &[&str] = &[
    "tasks",
    "attempts",
    "hypotheses",
    "decisions",
    "notes",
    "held",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkStateCacheIdentity {
    pub source_journal_sha256: String,
    pub event_count: u64,
    pub branch_token: String,
}

/// Journal-authoritative cache decision. The cache may supply a projection
/// prefix only when its identity matches; the caller still folds `tail` from
/// the journal and remains responsible for committing any rebuilt cache.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum WorkStateCachePlan {
    Miss,
    Fast {
        projection: TaskProjection,
    },
    Tail {
        projection: TaskProjection,
        from_event: u64,
    },
}

/// The source selected by read-only WorkState rehydration. `JournalReplay`
/// always means a full fold from the supplied journal, including after a cache
/// inspection fault.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum WorkStateProjectionSource {
    JournalReplay,
    CacheFast,
    CacheTail { from_event: u64 },
}

/// A read-only cache inspection result. The cache is never authority: this
/// contains either a verified cache-derived projection or a full journal fold.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkStateProjectionRecovery {
    pub source: WorkStateProjectionSource,
    pub projection: TaskProjection,
}

/// Plan cache-fast/cache-tail behavior without mutating cache or journal.
/// The supplied cache identity describes the cached prefix, not necessarily
/// the current journal head. Its digest is recomputed from the corresponding
/// journal prefix before any cached rows are admitted.
pub fn plan_workstate_cache(
    path: &Path,
    identity: &WorkStateCacheIdentity,
    journal_events: &[NativeEvent],
) -> rusqlite::Result<WorkStateCachePlan> {
    if identity.event_count > journal_events.len() as u64
        || journal_events
            .iter()
            .enumerate()
            .any(|(index, event)| event.seq != index as u64)
    {
        return Ok(WorkStateCachePlan::Miss);
    }
    let prefix_digest =
        native_event_prefix_sha256(&journal_events[..identity.event_count as usize])?;
    if prefix_digest != identity.source_journal_sha256 {
        return Ok(WorkStateCachePlan::Miss);
    }
    let Some(mut projection) = load_current_workstate_cache(path, identity)? else {
        return Ok(WorkStateCachePlan::Miss);
    };
    if identity.event_count == journal_events.len() as u64
        && projection.watermark == journal_events.len() as u64
    {
        return Ok(WorkStateCachePlan::Fast { projection });
    }
    if projection.watermark == identity.event_count {
        let from_event = projection.watermark;
        projection
            .reduce_tail(&journal_events[from_event as usize..])
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        return Ok(WorkStateCachePlan::Tail {
            from_event,
            projection,
        });
    }
    Ok(WorkStateCachePlan::Miss)
}

/// Rehydrate a projection through the cache only as an optimization. Any cache
/// fault, stale identity, malformed row, or unsupported cache envelope falls
/// back to a complete journal fold without repairing or replacing either file.
pub fn rehydrate_workstate_projection(
    path: &Path,
    identity: &WorkStateCacheIdentity,
    journal_events: &[NativeEvent],
) -> io::Result<WorkStateProjectionRecovery> {
    let cached = plan_workstate_cache(path, identity, journal_events);
    match cached {
        Ok(WorkStateCachePlan::Fast { projection }) => Ok(WorkStateProjectionRecovery {
            source: WorkStateProjectionSource::CacheFast,
            projection,
        }),
        Ok(WorkStateCachePlan::Tail {
            projection,
            from_event,
        }) => Ok(WorkStateProjectionRecovery {
            source: WorkStateProjectionSource::CacheTail { from_event },
            projection,
        }),
        Ok(WorkStateCachePlan::Miss) | Err(_) => Ok(WorkStateProjectionRecovery {
            source: WorkStateProjectionSource::JournalReplay,
            projection: TaskProjection::reduce(journal_events)?,
        }),
    }
}

fn native_event_prefix_sha256(events: &[NativeEvent]) -> rusqlite::Result<String> {
    let mut digest = Sha256::new();
    for event in events {
        let bytes = serde_json::to_vec(event).map_err(|error| {
            cache_refusal(format!("cannot encode journal prefix event: {error}"))
        })?;
        digest.update(&bytes);
        digest.update(b"\n");
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn canonical_call_index(index: &HashMap<String, String>) -> BTreeMap<String, String> {
    index
        .iter()
        .map(|(call_id, attempt_id)| (call_id.clone(), attempt_id.clone()))
        .collect()
}

fn cache_projection_sha256(projection: &TaskProjection) -> rusqlite::Result<String> {
    let canonical = serde_json::json!({
        "projection": projection,
        "cwd": projection.cwd,
        "call_index": canonical_call_index(&projection.call_index),
        "fp_index": canonical_call_index(&projection.fp_index),
    });
    let bytes = serde_json::to_vec(&canonical)
        .map_err(|error| cache_refusal(format!("cannot encode cache projection: {error}")))?;
    let mut digest = Sha256::new();
    digest.update(bytes);
    Ok(format!("{:x}", digest.finalize()))
}

/// Rebuildable cache only: journal events remain the authority. Rebuilding
/// drops the old projection atomically inside one SQLite transaction, and the
/// identity metadata makes branch/restore invalidation explicit. The cache uses
/// a versioned owner marker so a loader never guesses at an older partial shape.
pub fn rebuild_workstate_cache(
    path: &Path,
    projection: &TaskProjection,
    identity: &WorkStateCacheIdentity,
) -> rusqlite::Result<()> {
    if identity.event_count != projection.watermark {
        return Err(cache_refusal(
            "cache event count does not match projection watermark",
        ));
    }
    check_cache_path(path)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
    }
    let mut connection = rusqlite::Connection::open(path)?;
    let transaction = connection.transaction()?;
    // Never DROP a project-memory or user database just because its tables
    // happen to share names with WorkState. Only our marked scratch cache may
    // be replaced. Python caches have no such marker and remain untouched.
    let tables = transaction
        .prepare("SELECT name FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !tables.is_empty() {
        let owned = transaction
            .query_row(
                "SELECT value FROM meta WHERE key='cache_owner'",
                [],
                |row| row.get::<_, String>(0),
            )
            .ok();
        let recognized_owner = owned
            .as_deref()
            .is_some_and(|owner| owner == CACHE_OWNER || PREVIOUS_CACHE_OWNERS.contains(&owner));
        if !recognized_owner
            || tables
                .iter()
                .any(|table| !CACHE_TABLES.contains(&table.as_str()))
        {
            return Err(cache_refusal(
                "unrecognized database; partial WorkState cache rebuild refused",
            ));
        }
    }
    let call_index = canonical_call_index(&projection.call_index);
    let call_index = serde_json::to_string(&call_index)
        .map_err(|error| cache_refusal(format!("cannot encode cache call index: {error}")))?;
    let fp_index = canonical_call_index(&projection.fp_index);
    let fp_index = serde_json::to_string(&fp_index)
        .map_err(|error| cache_refusal(format!("cannot encode cache fp index: {error}")))?;
    let projection_sha256 = cache_projection_sha256(projection)?;
    transaction.execute_batch(
        "DROP TABLE IF EXISTS meta; DROP TABLE IF EXISTS tasks; DROP TABLE IF EXISTS attempts; DROP TABLE IF EXISTS hypotheses; DROP TABLE IF EXISTS decisions; DROP TABLE IF EXISTS notes; DROP TABLE IF EXISTS held;
         CREATE TABLE meta(key TEXT PRIMARY KEY,value TEXT NOT NULL);
         CREATE TABLE tasks(id TEXT PRIMARY KEY,status TEXT,parent_id TEXT,text TEXT,done_when TEXT,verified TEXT,evidence TEXT,blocked_by TEXT,created_wseq INTEGER,updated_wseq INTEGER,updated_ev INTEGER);
         CREATE TABLE attempts(id TEXT PRIMARY KEY,fp TEXT,fp_class TEXT,tool TEXT,target TEXT,call_id TEXT,goal_id TEXT,hypothesis_id TEXT,verdict TEXT,tries INTEGER,blocks INTEGER,first_ev INTEGER,last_ev INTEGER,exit_code INTEGER,evidence TEXT,evs TEXT,why TEXT,requests INTEGER,verified INTEGER,error_kind TEXT,touched TEXT,touched_sigs TEXT,sigs_src TEXT,wseq INTEGER);
         CREATE TABLE hypotheses(id TEXT PRIMARY KEY,statement TEXT,status TEXT,predicts TEXT,goal_id TEXT,attempts TEXT,settled_by TEXT,ev INTEGER,wseq INTEGER);
         CREATE TABLE decisions(id TEXT PRIMARY KEY,text TEXT,why TEXT,status TEXT,supersedes TEXT,origin TEXT,ev INTEGER,wseq INTEGER);
         CREATE TABLE notes(id TEXT PRIMARY KEY,text TEXT,kind TEXT,status TEXT,ev INTEGER,wseq INTEGER);
         CREATE TABLE held(path TEXT PRIMARY KEY,role TEXT,stale INTEGER,ranges TEXT,total_lines INTEGER,content_ref TEXT,first_ev INTEGER,last_ev INTEGER);",
    )?;
    for (key, value) in [
        ("schema", "kepik.workstate/2".to_owned()),
        ("cache_owner", CACHE_OWNER.to_owned()),
        (
            "source_journal_sha256",
            identity.source_journal_sha256.clone(),
        ),
        ("event_count", identity.event_count.to_string()),
        ("branch_token", identity.branch_token.clone()),
        ("watermark", projection.watermark.to_string()),
        ("wseq", projection.wseq.to_string()),
        ("next_task", projection.next_task.to_string()),
        ("next_hypothesis", projection.next_hypothesis.to_string()),
        ("next_attempt", projection.next_attempt.to_string()),
        ("goalless_streak", projection.goalless_streak.to_string()),
        (
            "typed_task_events_seen",
            projection.typed_task_events_seen.to_string(),
        ),
        ("cwd", projection.cwd.clone()),
        ("objective", projection.objective.clone()),
        ("objective_ev", projection.objective_ev.to_string()),
        ("conflicts", projection.conflicts.to_string()),
        (
            "last_census",
            serde_json::to_string(&projection.last_census)
                .map_err(|error| cache_refusal(format!("cannot encode cache census: {error}")))?,
        ),
        ("call_index", call_index),
        ("fp_index", fp_index),
        ("projection_sha256", projection_sha256),
    ] {
        transaction.execute(
            "INSERT INTO meta(key,value) VALUES (?1,?2)",
            rusqlite::params![key, value],
        )?;
    }
    for task in projection.tasks.values() {
        transaction.execute(
            "INSERT INTO tasks VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            rusqlite::params![
                task.id,
                task.status,
                task.parent_id,
                task.text,
                task.done_when,
                task.verified,
                serde_json::to_string(&task.evidence).unwrap(),
                task.blocked_by,
                task.created_wseq,
                task.updated_wseq,
                task.updated_ev
            ],
        )?;
    }
    for attempt in projection.attempts.values() {
        transaction.execute("INSERT INTO attempts VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24)", rusqlite::params![attempt.id,attempt.fp,attempt.fp_class,attempt.tool,attempt.target,attempt.call_id,attempt.goal_id,attempt.hypothesis_id,attempt.verdict,attempt.tries,attempt.blocks,attempt.first_ev,attempt.last_ev,attempt.exit_code,attempt.evidence,serde_json::to_string(&attempt.evs).unwrap(),attempt.why,attempt.requests,attempt.verified,attempt.error_kind,serde_json::to_string(&attempt.touched).unwrap(),serde_json::to_string(&attempt.touched_sigs).unwrap(),attempt.sigs_src,attempt.wseq])?;
    }
    for item in projection.hypotheses.values() {
        transaction.execute(
            "INSERT INTO hypotheses VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            rusqlite::params![
                item.id,
                item.statement,
                item.status,
                item.predicts,
                item.goal_id,
                serde_json::to_string(&item.attempts).unwrap(),
                item.settled_by,
                item.ev,
                item.wseq
            ],
        )?;
    }
    for item in projection.decisions.values() {
        transaction.execute(
            "INSERT INTO decisions VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            rusqlite::params![
                item.id,
                item.text,
                item.why,
                item.status,
                item.supersedes,
                item.origin,
                item.ev,
                item.wseq
            ],
        )?;
    }
    for item in projection.notes.values() {
        transaction.execute(
            "INSERT INTO notes VALUES (?1,?2,?3,?4,?5,?6)",
            rusqlite::params![
                item.id.to_string(),
                item.text,
                item.kind,
                item.status,
                item.ev,
                item.wseq
            ],
        )?;
    }
    for item in projection.held.values() {
        transaction.execute(
            "INSERT INTO held VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            rusqlite::params![
                item.path,
                item.role,
                item.stale,
                serde_json::to_string(&item.ranges).unwrap(),
                item.total_lines,
                item.content_ref,
                item.first_ev,
                item.last_ev
            ],
        )?;
    }
    transaction.commit()
}

pub fn workstate_cache_is_current(
    path: &Path,
    identity: &WorkStateCacheIdentity,
) -> rusqlite::Result<bool> {
    // This legacy inspection predicate reports only whether an owned cache is
    // usable. Detailed cache faults remain available through the strict loader;
    // callers that rehydrate use the journal fallback below.
    Ok(load_current_workstate_cache(path, identity)
        .ok()
        .flatten()
        .is_some())
}

fn cache_identity_matches_connection(
    connection: &rusqlite::Connection,
    identity: &WorkStateCacheIdentity,
) -> rusqlite::Result<Option<bool>> {
    let read = |key: &str| {
        connection.query_row("SELECT value FROM meta WHERE key=?1", [key], |row| {
            row.get::<_, String>(0)
        })
    };
    let owner = read("cache_owner")
        .map_err(|_| cache_refusal("cache owner marker is missing or malformed"))?;
    if PREVIOUS_CACHE_OWNERS.contains(&owner.as_str()) {
        return Err(cache_refusal(
            "previous WorkState cache format is not loadable",
        ));
    }
    if owner != CACHE_OWNER {
        return Err(cache_refusal("foreign WorkState cache owner"));
    }
    let schema = read("schema").map_err(|_| cache_refusal("cache schema marker is missing"))?;
    if schema != "kepik.workstate/2" {
        return Err(cache_refusal("unsupported WorkState cache schema"));
    }
    Ok(Some(
        read("watermark")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            == Some(identity.event_count)
            && read("source_journal_sha256").ok().as_deref()
                == Some(identity.source_journal_sha256.as_str())
            && read("event_count")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                == Some(identity.event_count)
            && read("branch_token").ok().as_deref() == Some(identity.branch_token.as_str()),
    ))
}

/// Load a current Rust-owned WorkState projection without writing or repairing
/// cache state. This is deliberately a cache inspection primitive: callers
/// must compare it with the journal-derived projection before using it, and the
/// engine/daemon do not call it. Missing or stale cache identity returns `None`;
/// foreign, legacy, malformed or sidecar-backed cache files return an error
/// rather than being guessed into truth.
pub fn load_current_workstate_cache(
    path: &Path,
    identity: &WorkStateCacheIdentity,
) -> rusqlite::Result<Option<TaskProjection>> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(rusqlite::Error::ToSqlConversionFailure(Box::new(error))),
        Ok(metadata) if !metadata.is_file() => return Ok(None),
        Ok(_) => {}
    }
    check_cache_path(path)?;
    let mut connection =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let transaction = connection.transaction()?;
    if cache_identity_matches_connection(&transaction, identity)? != Some(true) {
        return Ok(None);
    }
    let read = |key: &str| {
        transaction.query_row("SELECT value FROM meta WHERE key=?1", [key], |row| {
            row.get::<_, String>(0)
        })
    };
    let parse_u64 = |key: &str| -> rusqlite::Result<u64> {
        read(key)?
            .parse()
            .map_err(|_| cache_refusal(format!("cache {key} is not an unsigned integer")))
    };
    let parse_bool = |key: &str| -> rusqlite::Result<bool> {
        read(key)?
            .parse()
            .map_err(|_| cache_refusal(format!("cache {key} is not a boolean")))
    };
    let mut state = TaskProjection {
        schema: read("schema")?,
        watermark: parse_u64("watermark")?,
        wseq: parse_u64("wseq")?,
        next_task: parse_u64("next_task")?,
        next_hypothesis: parse_u64("next_hypothesis")?,
        next_attempt: parse_u64("next_attempt")?,
        goalless_streak: parse_u64("goalless_streak")?,
        typed_task_events_seen: parse_bool("typed_task_events_seen")?,
        cwd: read("cwd")?,
        objective: read("objective")?,
        objective_ev: parse_u64("objective_ev")?,
        conflicts: read("conflicts")?
            .parse()
            .map_err(|_| cache_refusal("cache conflicts is not an integer"))?,
        last_census: serde_json::from_str(&read("last_census")?)
            .map_err(|_| cache_refusal("cache census is malformed"))?,
        ..TaskProjection::default()
    };
    state.tasks = read_cache_rows(
        &transaction,
        "SELECT id,text,status,parent_id,done_when,verified,evidence,blocked_by,created_wseq,updated_wseq,updated_ev FROM tasks ORDER BY id",
        |row| Ok(TaskProjectionRecord {
            id: row.get(0)?, text: row.get(1)?, status: row.get(2)?, parent_id: row.get(3)?,
            done_when: row.get(4)?, verified: row.get(5)?, evidence: parse_json_column(row.get(6)?, "task evidence")?,
            blocked_by: row.get(7)?, created_wseq: row.get(8)?, updated_wseq: row.get(9)?, updated_ev: row.get(10)?,
        }),
    )?;
    state.attempts = read_cache_rows(
        &transaction,
        "SELECT id,fp,fp_class,tool,target,call_id,goal_id,hypothesis_id,verdict,tries,blocks,first_ev,last_ev,exit_code,evidence,evs,why,requests,verified,error_kind,touched,touched_sigs,sigs_src,wseq FROM attempts ORDER BY id",
        |row| Ok(AttemptProjectionRecord {
            id: row.get(0)?, fp: row.get(1)?, fp_class: row.get(2)?, tool: row.get(3)?, target: row.get(4)?,
            call_id: row.get(5)?, goal_id: row.get(6)?, hypothesis_id: row.get(7)?, verdict: row.get(8)?,
            tries: row.get(9)?, blocks: row.get(10)?, first_ev: row.get(11)?, last_ev: row.get(12)?,
            exit_code: row.get(13)?, evidence: row.get(14)?, evs: parse_json_column(row.get(15)?, "attempt events")?,
            why: row.get(16)?, requests: row.get(17)?, verified: row.get(18)?, error_kind: row.get(19)?,
            touched: parse_json_column(row.get(20)?, "attempt touched")?,
            touched_sigs: parse_json_column(row.get(21)?, "attempt touched sigs")?,
            sigs_src: row.get(22)?, wseq: row.get(23)?,
        }),
    )?;
    state.hypotheses = read_cache_rows(
        &transaction,
        "SELECT id,statement,status,predicts,goal_id,attempts,settled_by,ev,wseq FROM hypotheses ORDER BY id",
        |row| Ok(HypothesisProjectionRecord {
            id: row.get(0)?, statement: row.get(1)?, status: row.get(2)?, predicts: row.get(3)?, goal_id: row.get(4)?,
            attempts: parse_json_column(row.get(5)?, "hypothesis attempts")?, settled_by: row.get(6)?, ev: row.get(7)?, wseq: row.get(8)?,
        }),
    )?;
    state.decisions = read_cache_rows(
        &transaction,
        "SELECT id,text,why,status,supersedes,origin,ev,wseq FROM decisions ORDER BY id",
        |row| {
            Ok(DecisionProjectionRecord {
                id: row.get(0)?,
                text: row.get(1)?,
                why: row.get(2)?,
                status: row.get(3)?,
                supersedes: row.get(4)?,
                origin: row.get(5)?,
                ev: row.get(6)?,
                wseq: row.get(7)?,
            })
        },
    )?;
    state.notes = read_cache_rows(
        &transaction,
        "SELECT id,text,kind,status,ev,wseq FROM notes ORDER BY id",
        |row| {
            Ok(NoteProjectionRecord {
                id: row
                    .get::<_, String>(0)?
                    .parse()
                    .map_err(|_| rusqlite::Error::InvalidQuery)?,
                text: row.get(1)?,
                kind: row.get(2)?,
                status: row.get(3)?,
                ev: row.get(4)?,
                wseq: row.get(5)?,
            })
        },
    )?;
    state.held = read_cache_rows(
        &transaction,
        "SELECT path,role,stale,ranges,total_lines,content_ref,first_ev,last_ev FROM held ORDER BY path",
        |row| Ok(HeldProjectionRecord {
            path: row.get(0)?, role: row.get(1)?, stale: row.get(2)?, ranges: parse_json_column(row.get(3)?, "held ranges")?,
            total_lines: row.get(4)?, content_ref: row.get(5)?, first_ev: row.get(6)?, last_ev: row.get(7)?,
        }),
    )?;
    let call_index_json = read("call_index")?;
    let call_index: BTreeMap<String, String> = serde_json::from_str(&call_index_json)
        .map_err(|_| cache_refusal("cache call index is malformed"))?;
    if call_index
        .iter()
        .any(|(call_id, attempt_id)| call_id.is_empty() || !state.attempts.contains_key(attempt_id))
    {
        return Err(cache_refusal(
            "cache call index references an invalid attempt",
        ));
    }
    state.call_index = call_index.into_iter().collect();
    let fp_index_json = read("fp_index")?;
    let fp_index: BTreeMap<String, String> = serde_json::from_str(&fp_index_json)
        .map_err(|_| cache_refusal("cache fp index is malformed"))?;
    if fp_index
        .iter()
        .any(|(fp, attempt_id)| fp.is_empty() || !state.attempts.contains_key(attempt_id))
    {
        return Err(cache_refusal(
            "cache fp index references an invalid attempt",
        ));
    }
    state.fp_index = fp_index.into_iter().collect();
    let expected_digest = read("projection_sha256")?;
    if cache_projection_sha256(&state)? != expected_digest {
        return Err(cache_refusal("cache projection digest mismatch"));
    }
    transaction.rollback()?;
    Ok(Some(state))
}

fn read_cache_rows<T>(
    connection: &rusqlite::Connection,
    query: &str,
    map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<BTreeMap<String, T>>
where
    T: CacheRowId,
{
    let mut statement = connection.prepare(query)?;
    let rows = statement.query_map([], map)?;
    let mut values = BTreeMap::new();
    for row in rows {
        let value = row?;
        let id = cache_row_id(&value)?;
        if values.insert(id, value).is_some() {
            return Err(cache_refusal("cache contains duplicate primary key"));
        }
    }
    Ok(values)
}

trait CacheRowId {
    fn cache_row_id(&self) -> String;
}

impl CacheRowId for TaskProjectionRecord {
    fn cache_row_id(&self) -> String {
        self.id.clone()
    }
}
impl CacheRowId for AttemptProjectionRecord {
    fn cache_row_id(&self) -> String {
        self.id.clone()
    }
}
impl CacheRowId for HypothesisProjectionRecord {
    fn cache_row_id(&self) -> String {
        self.id.clone()
    }
}
impl CacheRowId for DecisionProjectionRecord {
    fn cache_row_id(&self) -> String {
        self.id.clone()
    }
}
impl CacheRowId for NoteProjectionRecord {
    fn cache_row_id(&self) -> String {
        self.id.to_string()
    }
}
impl CacheRowId for HeldProjectionRecord {
    fn cache_row_id(&self) -> String {
        self.path.clone()
    }
}

fn cache_row_id<T: CacheRowId>(value: &T) -> rusqlite::Result<String> {
    let id = value.cache_row_id();
    if id.is_empty() {
        Err(cache_refusal("cache contains empty primary key"))
    } else {
        Ok(id)
    }
}

fn parse_json_column<T: serde::de::DeserializeOwned>(
    value: String,
    field: &str,
) -> rusqlite::Result<T> {
    serde_json::from_str(&value)
        .map_err(|_| cache_refusal(format!("invalid JSON in cache {field}")))
}

fn cache_refusal(message: impl Into<String>) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(io::Error::new(
        ErrorKind::InvalidData,
        message.into(),
    )))
}

fn check_cache_path(path: &Path) -> rusqlite::Result<()> {
    // No symlink ancestors or hardlinked databases: cache replacement must not
    // reach an unrelated store through an alias. Refuse nonempty WAL snapshots.
    for ancestor in path.ancestors() {
        match std::fs::symlink_metadata(ancestor) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(cache_refusal("cache path contains a symlink"))
            }
            Ok(metadata) if ancestor == path && !metadata.is_file() => {
                return Err(cache_refusal("cache target is not a regular file"))
            }
            Ok(metadata) => {
                #[cfg(unix)]
                if ancestor == path && std::os::unix::fs::MetadataExt::nlink(&metadata) != 1 {
                    return Err(cache_refusal("cache target is hardlinked"));
                }
                #[cfg(not(unix))]
                let _ = metadata;
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(rusqlite::Error::ToSqlConversionFailure(Box::new(error))),
        }
    }
    for suffix in ["-wal", "-journal"] {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        if let Ok(metadata) = std::fs::symlink_metadata(Path::new(&sidecar)) {
            if !metadata.is_file() || metadata.len() > 0 {
                return Err(cache_refusal(
                    "cache has an active or unqualified SQLite sidecar",
                ));
            }
        }
    }
    Ok(())
}

impl Default for TaskProjection {
    fn default() -> Self {
        Self {
            schema: "kepik.workstate/2".into(),
            watermark: 0,
            wseq: 0,
            next_task: 0,
            next_hypothesis: 0,
            next_attempt: 0,
            goalless_streak: 0,
            typed_task_events_seen: false,
            objective: String::new(),
            objective_ev: 0,
            conflicts: 0,
            last_census: BTreeMap::new(),
            tasks: BTreeMap::new(),
            attempts: BTreeMap::new(),
            hypotheses: BTreeMap::new(),
            decisions: BTreeMap::new(),
            notes: BTreeMap::new(),
            held: BTreeMap::new(),
            call_index: HashMap::new(),
            fp_index: HashMap::new(),
            cwd: String::new(),
        }
    }
}

impl TaskProjection {
    /// Render this projection as a full `kepik.workstate/2` snapshot shape so
    /// the documented rollback transformation can consume it. Non-projected
    /// tables are present but empty, and `projected_tables` states exactly
    /// which tables carry real journal-derived content.
    pub fn to_workstate_snapshot(&self) -> Value {
        let mut snapshot = Map::new();
        snapshot.insert("schema".into(), Value::String(self.schema.clone()));
        snapshot.insert("watermark".into(), Value::from(self.watermark));
        snapshot.insert("wseq".into(), Value::from(self.wseq));
        snapshot.insert("next".into(), Value::from(self.next_task));
        snapshot.insert(
            "projected_tables".into(),
            Value::Array(
                PROJECTED_TABLES
                    .iter()
                    .map(|table| Value::String((*table).into()))
                    .collect(),
            ),
        );
        snapshot.insert(
            "typed_task_events_seen".into(),
            Value::Bool(self.typed_task_events_seen),
        );
        snapshot.insert("objective".into(), Value::String(self.objective.clone()));
        snapshot.insert("objective_ev".into(), Value::from(self.objective_ev));
        snapshot.insert("conflicts".into(), Value::from(self.conflicts));
        snapshot.insert(
            "last_census".into(),
            serde_json::to_value(&self.last_census).unwrap_or_else(|_| Value::Object(Map::new())),
        );
        snapshot.insert(
            "tasks".into(),
            serde_json::to_value(&self.tasks).unwrap_or_else(|_| Value::Object(Map::new())),
        );
        snapshot.insert(
            "attempts".into(),
            serde_json::to_value(&self.attempts).unwrap(),
        );
        snapshot.insert(
            "hypotheses".into(),
            serde_json::to_value(&self.hypotheses).unwrap(),
        );
        snapshot.insert(
            "decisions".into(),
            serde_json::to_value(&self.decisions).unwrap(),
        );
        snapshot.insert("notes".into(), serde_json::to_value(&self.notes).unwrap());
        snapshot.insert("held".into(), serde_json::to_value(&self.held).unwrap());
        Value::Object(snapshot)
    }
}

impl TaskProjection {
    pub fn reduce(events: &[NativeEvent]) -> io::Result<Self> {
        let mut state = Self::default();
        state.reduce_tail(events)?;
        Ok(state)
    }

    /// The accepted snapshot is flat. Its position, including malformed
    /// rows, supplies the dense sequence. Never trust a row's own `n`.
    pub(crate) fn reduce_snapshot(rows: &[Value]) -> io::Result<Self> {
        let empty = Map::new();
        let events = rows.iter().enumerate().map(|(index, row)| {
            let fields = row.as_object().unwrap_or(&empty);
            let kind = fields.get("kind").and_then(Value::as_str).unwrap_or("");
            (index as u64, kind, fields)
        });
        let mut state = Self::default();
        state.fold_batch(events, true)?;
        Ok(state)
    }

    /// Fold a journal suffix onto a projection whose watermark identifies the
    /// exact next dense sequence position. This mutates only the in-memory
    /// projection; callers must have independently verified prefix identity.
    ///
    /// Oracle quirk reproduced: `WorkState.reduce` folds the LAST TWO events
    /// of every batch with `live=True` (workstate.py:383-388), which decides
    /// attempt sig provenance ("live" vs "rehydrated") and receipt sig
    /// re-stamping. The window is computed over the full batch position
    /// (watermark + suffix length), so full replays and cache tails match.
    pub fn reduce_tail(&mut self, events: &[NativeEvent]) -> io::Result<()> {
        self.fold_batch(
            events
                .iter()
                .map(|event| (event.seq, event.kind.as_str(), &event.payload)),
            false,
        )
    }

    fn fold_batch<'a>(
        &mut self,
        events: impl ExactSizeIterator<Item = (u64, &'a str, &'a Map<String, Value>)>,
        flat: bool,
    ) -> io::Result<()> {
        let tail_from = (self.watermark + events.len() as u64).saturating_sub(2);
        for (seq, kind, payload) in events {
            if seq != self.watermark {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "task projection tail does not begin at its dense watermark",
                ));
            }
            let live = seq >= tail_from;
            // Typed records select named payload fields (items, notes,
            // arguments, etc.). Only the census enumerates the envelope.
            match kind {
                "task" => {
                    self.typed_task_events_seen = true;
                    self.fold_typed(payload, seq)?;
                }
                "todo" => {
                    // Legacy engines paired task changes with a lossy todo
                    // mirror. A combined session snapshot is authoritative.
                    if !self.typed_task_events_seen
                        || payload.get("notes").is_some_and(Value::is_array)
                    {
                        self.fold_legacy(payload, seq)?;
                    }
                    // Session plans persist both sections in a single append.
                    self.fold_note_field(payload, seq, "notes");
                }
                "objective" => self.fold_objective(payload, seq),
                "user" => self.fold_user_objective(payload, seq),
                "wstate" => self.fold_wstate(payload, flat),
                "note" => self.fold_note(payload, seq),
                "hypothesis" => self.fold_hypothesis(payload, seq),
                "decision" => self.fold_decision(payload, seq),
                "held" => self.fold_held(payload, seq),
                "meta" => {
                    if let Some(cwd) = payload.get("cwd").and_then(Value::as_str) {
                        self.cwd = cwd.to_owned();
                    }
                }
                "action" => self.fold_action(payload, seq, live),
                "effect_started" => {
                    // This fence survives a cache split before the receipt.
                    // A contradictory cancellation must stay inconclusive.
                    if let Some(att) = payload
                        .get("call_id")
                        .and_then(Value::as_str)
                        .and_then(|cid| self.call_index.get(cid))
                        .and_then(|id| self.attempts.get_mut(id))
                        .filter(|att| att.verdict != "rolled_back")
                    {
                        // A retry shares its fingerprint with the previous
                        // receipt, but that exit code belongs to the old run.
                        att.verdict = "open".into();
                        att.exit_code = None;
                        att.verified = false;
                        att.evidence.clear();
                        att.requests = 1;
                    }
                }
                "tool_result" => self.fold_result(payload, seq, live),
                "attempt" => self.fold_attempt(payload, seq, live),
                _ => {}
            }
            self.watermark = seq + 1;
        }
        Ok(())
    }

    /// Python: `str(ev.get("text") or "").strip()`. Falsy scalars (None, "",
    /// 0, False) become the empty string BEFORE str(). Integers that fit
    /// i64/u64 stringify exactly like Python ints; floats use Python's
    /// float-str formatting (see `py_float_str`). Integers beyond u64/i64
    /// range are parsed as f64 by the workspace JSON parser (no
    /// arbitrary_precision) and stringify as floats — a documented
    /// parse-layer boundary. Array/object text shapes are outside the journal
    /// contract and fold as empty rather than guessing a Python repr.
    fn objective_text(payload: &Map<String, Value>) -> String {
        let raw = match payload.get("text") {
            Some(Value::String(text)) if !text.is_empty() => text.clone(),
            Some(Value::Number(number)) if number.as_f64() != Some(0.0) => {
                if let Some(int) = number.as_i64() {
                    int.to_string()
                } else if let Some(uint) = number.as_u64() {
                    uint.to_string()
                } else {
                    Self::py_float_str(&number.to_string())
                }
            }
            Some(Value::Bool(true)) => "True".to_owned(),
            _ => return String::new(),
        };
        Self::python_strip(&raw)
    }

    /// Python `str.strip()`: Unicode whitespace plus U+001C..U+001F (the
    /// information separators), which Rust's `White_Space` property excludes.
    fn python_strip(text: &str) -> String {
        text.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
            .to_owned()
    }

    /// Python `str(float)` from the JSON parser's shortest-roundtrip rendering
    /// (ryu): fixed notation when the first digit's decimal exponent is
    /// -4..=15, scientific otherwise with a signed exponent of at least two
    /// digits. The input is ryu's fixed ("0.00001", "4.5") or scientific
    /// ("1e20", "1.23e-7") form.
    fn py_float_str(rendered: &str) -> String {
        let (negative, unsigned) = match rendered.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, rendered),
        };
        let (mantissa, mut exponent) = match unsigned.split_once('e') {
            Some((mantissa, exp)) => (mantissa.to_owned(), exp.parse::<i32>().unwrap_or(0)),
            None => {
                let (int_part, frac_part) = unsigned.split_once('.').unwrap_or((unsigned, ""));
                (format!("{int_part}{frac_part}"), int_part.len() as i32 - 1)
            }
        };
        let mantissa = mantissa.replace('.', "");
        let leading = mantissa.len() - mantissa.trim_start_matches('0').len();
        let digits = mantissa.trim_start_matches('0').trim_end_matches('0');
        exponent -= leading as i32;
        if digits.is_empty() {
            return if negative { "-0.0" } else { "0.0" }.to_owned();
        }
        let mut out = String::new();
        if negative {
            out.push('-');
        }
        if (-4..=15).contains(&exponent) {
            if exponent >= 0 {
                let point = exponent as usize + 1;
                if digits.len() <= point {
                    out.push_str(digits);
                    for _ in digits.len()..point {
                        out.push('0');
                    }
                    out.push_str(".0");
                } else {
                    out.push_str(&digits[..point]);
                    out.push('.');
                    out.push_str(&digits[point..]);
                }
            } else {
                out.push_str("0.");
                for _ in 0..(-exponent as usize - 1) {
                    out.push('0');
                }
                out.push_str(digits);
            }
        } else {
            out.push_str(&digits[..1]);
            if digits.len() > 1 {
                out.push('.');
                out.push_str(&digits[1..]);
            }
            out.push('e');
            out.push(if exponent < 0 { '-' } else { '+' });
            out.push_str(&format!("{:02}", exponent.abs()));
        }
        out
    }

    fn fold_objective(&mut self, payload: &Map<String, Value>, ev: u64) {
        let text = Self::objective_text(payload);
        if !text.is_empty() && text != self.objective {
            self.objective = text;
            self.objective_ev = ev;
        }
    }

    fn fold_user_objective(&mut self, payload: &Map<String, Value>, ev: u64) {
        let text = Self::objective_text(payload);
        if !text.is_empty() && self.objective.is_empty() {
            self.objective = text;
            self.objective_ev = ev;
        }
    }

    fn fold_wstate(&mut self, payload: &Map<String, Value>, flat: bool) {
        let mut census = BTreeMap::new();
        for (key, value) in payload {
            // A flat timestamp is envelope metadata. A native event may
            // independently carry a payload field named ts.
            if key == "n" || key == "kind" || (flat && key == "ts") {
                continue;
            }
            if let Some(int) = value.as_i64() {
                census.insert(key.clone(), CensusValue::Int(int));
            } else if let Some(uint) = value.as_u64() {
                census.insert(key.clone(), CensusValue::UInt(uint));
            } else if let Some(flag) = value.as_bool() {
                census.insert(key.clone(), CensusValue::Bool(flag));
            }
        }
        self.last_census = census;
        // Python: int(ev.get("conflicts") or self.conflicts) — zero/absent
        // keeps the previous count. Non-integer conflict shapes are outside
        // the journal contract and keep the previous count as well.
        if let Some(conflicts) = payload.get("conflicts").and_then(Value::as_i64) {
            if conflicts != 0 {
                self.conflicts = conflicts;
            }
        }
    }

    /// Python `_nid("h")`: allocate the next id-less hypothesis id. The counter
    /// is independent of explicit ids, so `h1,h2,h9,h3` is a valid sequence.
    fn nid_hypothesis(&mut self) -> String {
        self.next_hypothesis += 1;
        format!("h{}", self.next_hypothesis)
    }

    /// Python `int(ev.get("wseq") or self._bump_wseq())`: a positive integer
    /// payload wseq is adopted verbatim WITHOUT bumping the global counter;
    /// absent/falsy shapes bump and return the global counter. Negative, float,
    /// string and bool wseq shapes are outside the journal contract (the emitter
    /// stamps nonnegative ints) and fall back to a bump rather than guessing.
    fn honor_wseq(&mut self, payload: &Map<String, Value>) -> u64 {
        if let Some(value) = payload.get("wseq") {
            if let Some(int) = value.as_i64() {
                if int > 0 {
                    return int as u64;
                }
            } else if let Some(uint) = value.as_u64() {
                if uint > 0 {
                    return uint;
                }
            }
        }
        self.wseq += 1;
        self.wseq
    }

    fn fold_note(&mut self, event: &Map<String, Value>, ev: u64) {
        self.fold_note_field(event, ev, "items");
    }

    fn fold_note_field(&mut self, event: &Map<String, Value>, ev: u64, field: &str) {
        let has_list = event.get(field).and_then(Value::as_array);
        let retire = event.get("retire_notes").and_then(Value::as_array);
        let adds = event.get("add_notes").and_then(Value::as_array);
        if has_list.is_none() && retire.is_none() && adds.is_none() {
            return;
        }
        if let Some(items) = has_list {
            let mut active = HashSet::new();
            for raw in items.iter().filter_map(Value::as_object) {
                let Some(id) = py_note_id(raw.get("id")) else {
                    continue;
                };
                let text = one_line(&py_truthy_str(raw.get("text")), 220);
                if text.is_empty() {
                    continue;
                }
                let key = id.to_string();
                active.insert(key.clone());
                // Python `str(raw.get("kind") or (old.kind if old else "finding"))`.
                let kind = {
                    let coerced = py_truthy_str(raw.get("kind"));
                    if !coerced.is_empty() {
                        coerced
                    } else {
                        self.notes
                            .get(&key)
                            .map(|x| x.kind.clone())
                            .unwrap_or_else(|| "finding".to_owned())
                    }
                };
                if let Some(old) = self.notes.get_mut(&key) {
                    // Update: text/kind/status/ev move; wseq is preserved (oracle
                    // :569 updates only those four fields).
                    old.text = text;
                    old.kind = kind;
                    old.status = "active".into();
                    old.ev = ev;
                } else {
                    // Create: always bump the global counter; a payload wseq is
                    // ignored here (oracle :567 uses `_bump_wseq()`, not honoring).
                    self.wseq += 1;
                    let wseq = self.wseq;
                    self.notes.insert(
                        key,
                        NoteProjectionRecord {
                            id,
                            text,
                            kind,
                            status: "active".into(),
                            ev,
                            wseq,
                        },
                    );
                }
            }
            for (id, note) in self.notes.iter_mut() {
                if !active.contains(id) && note.status == "active" {
                    note.status = "stale".into();
                }
            }
        }
        if let Some(retire_items) = retire {
            for raw_id in retire_items {
                if let Some(id) = py_note_id(Some(raw_id)) {
                    let key = id.to_string();
                    if let Some(note) = self.notes.get_mut(&key) {
                        if note.status == "active" {
                            note.status = "stale".into();
                        }
                    }
                }
            }
        }
        if let Some(add_items) = adds {
            let mut next_id = self
                .notes
                .values()
                .map(|n| n.id)
                .filter(|&id| id > 0)
                .max()
                .unwrap_or(0)
                + 1;
            for raw in add_items.iter().filter_map(Value::as_object) {
                let id = match py_note_id(raw.get("id")) {
                    Some(id) if id > 0 => id,
                    _ => {
                        let allocated = next_id;
                        next_id += 1;
                        allocated
                    }
                };
                if id >= next_id {
                    next_id = id + 1;
                }
                let text = one_line(&py_truthy_str(raw.get("text")), 220);
                if text.is_empty() {
                    continue;
                }
                let key = id.to_string();
                let kind = {
                    let coerced = py_truthy_str(raw.get("kind"));
                    if !coerced.is_empty() {
                        coerced
                    } else {
                        self.notes
                            .get(&key)
                            .map(|x| x.kind.clone())
                            .unwrap_or_else(|| "finding".to_owned())
                    }
                };
                if let Some(old) = self.notes.get_mut(&key) {
                    old.text = text;
                    old.kind = kind;
                    old.status = "active".into();
                    old.ev = ev;
                } else {
                    self.wseq += 1;
                    let wseq = self.wseq;
                    self.notes.insert(
                        key,
                        NoteProjectionRecord {
                            id,
                            text,
                            kind,
                            status: "active".into(),
                            ev,
                            wseq,
                        },
                    );
                }
            }
        }
    }
    fn fold_hypothesis(&mut self, event: &Map<String, Value>, ev: u64) {
        let id = {
            let explicit = Self::python_strip(&py_truthy_str(event.get("id")));
            if explicit.is_empty() {
                self.nid_hypothesis()
            } else {
                explicit
            }
        };
        let wseq = self.honor_wseq(event);
        if let Some(old) = self.hypotheses.get_mut(&id) {
            // Restate: truthy guards only; the creation ev anchor never moves
            // (oracle :590-596 never sets ev). supersedes/goal fields keep old
            // values when the incoming value is falsy.
            let statement = py_truthy_str(event.get("statement"));
            if !statement.is_empty() {
                old.statement = one_line(&statement, 240);
            }
            let status = py_truthy_str(event.get("status"));
            if !status.is_empty() {
                old.status = status;
            }
            let predicts = py_truthy_str(event.get("predicts"));
            if !predicts.is_empty() {
                // ORACLE QUIRK (reproduced + flagged, not silently fixed):
                // creation caps predicts at 160 but the update path caps at 240
                // (workstate.py:584 vs :593). Kept for parity; candidate oracle
                // defect for the M5 golden owner.
                old.predicts = one_line(&predicts, 240);
            }
            let goal_id = py_truthy_str(event.get("goal_id"));
            if !goal_id.is_empty() {
                old.goal_id = goal_id;
            }
            let settled_by = py_truthy_str(event.get("settled_by"));
            if !settled_by.is_empty() {
                old.settled_by = settled_by;
            }
            if let Some(items) = event.get("attempts").and_then(Value::as_array) {
                if !items.is_empty() {
                    // Order-preserving dedup union over old+new (dict.fromkeys),
                    // which also collapses any creation-time duplicates. Items
                    // coerce via plain str(a) (oracle :595), so falsy items keep
                    // their Python rendering (0 -> "0", null -> "None",
                    // false -> "False") rather than collapsing to "" (F1 fix).
                    let mut combined = old.attempts.clone();
                    combined.extend(items.iter().map(|item| py_str_scalar(Some(item))));
                    let mut seen = HashSet::new();
                    old.attempts = combined
                        .into_iter()
                        .filter(|a| seen.insert(a.clone()))
                        .collect();
                }
            }
            old.wseq = wseq;
            return;
        }
        // Create: attempts are stringified IN ORDER with NO dedup (oracle :586),
        // via plain str(a) so falsy items keep their Python rendering
        // (0 -> "0", null -> "None", false -> "False") rather than "" (F1 fix).
        let attempts = event
            .get("attempts")
            .and_then(Value::as_array)
            .map(|items| items.iter().map(|item| py_str_scalar(Some(item))).collect())
            .unwrap_or_default();
        let status = {
            let coerced = py_truthy_str(event.get("status"));
            if coerced.is_empty() {
                "open".to_owned()
            } else {
                coerced
            }
        };
        self.hypotheses.insert(
            id.clone(),
            HypothesisProjectionRecord {
                id,
                statement: one_line(&py_truthy_str(event.get("statement")), 240),
                status,
                predicts: one_line(&py_truthy_str(event.get("predicts")), 160),
                goal_id: py_truthy_str(event.get("goal_id")),
                attempts,
                settled_by: py_truthy_str(event.get("settled_by")),
                ev,
                wseq,
            },
        );
    }
    fn fold_decision(&mut self, event: &Map<String, Value>, ev: u64) {
        let text = one_line(&py_truthy_str(event.get("text")), 240);
        if text.is_empty() {
            return;
        }
        let id = {
            let explicit = Self::python_strip(&py_truthy_str(event.get("id")));
            if explicit.is_empty() {
                format!("d{}", simple_hash(&norm_text(&text)))
            } else {
                explicit
            }
        };
        let origin = {
            let coerced = py_truthy_str(event.get("origin"));
            if coerced.is_empty() {
                "model".to_owned()
            } else {
                coerced
            }
        };
        let rank = origin_rank(&origin);
        // Honored/bumped unconditionally, even when the restate is rank-protected
        // (oracle :620). Computed before the mutable borrow of the record.
        let wseq = self.honor_wseq(event);
        if let Some(old) = self.decisions.get_mut(&id) {
            // A higher-or-equal authority may restate; a lower one may not erase.
            if rank >= origin_rank(&old.origin) {
                old.text = text;
                // Absent/falsy origin keeps the old origin (`or old.origin`).
                let new_origin = py_truthy_str(event.get("origin"));
                if !new_origin.is_empty() {
                    old.origin = new_origin;
                }
                let why = py_truthy_str(event.get("why"));
                if !why.is_empty() {
                    old.why = one_line(&why, 240);
                }
                let status = py_truthy_str(event.get("status"));
                if !status.is_empty() {
                    old.status = status;
                }
            }
            // The creation ev anchor NEVER moves on restate; supersedes is a
            // write-API concern and is untouched by the fold (oracle :613-619).
            old.wseq = wseq;
            return;
        }
        let status = {
            let coerced = py_truthy_str(event.get("status"));
            if coerced.is_empty() {
                "active".to_owned()
            } else {
                coerced
            }
        };
        self.decisions.insert(
            id.clone(),
            DecisionProjectionRecord {
                id,
                text,
                why: one_line(&py_truthy_str(event.get("why")), 240),
                status,
                supersedes: py_truthy_str(event.get("supersedes")),
                origin,
                ev,
                wseq,
            },
        );
    }
    fn fold_held(&mut self, event: &Map<String, Value>, _ev: u64) {
        let Some(entries) = event.get("entries").and_then(Value::as_array) else {
            return;
        };
        for raw in entries.iter().filter_map(Value::as_object) {
            let Some(path) = raw
                .get("path")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            #[cfg(windows)]
            let path = windows_snapshot_key(&self.cwd, path);
            #[cfg(not(windows))]
            let path = path.to_owned();
            self.held.insert(
                path.clone(),
                HeldProjectionRecord {
                    path,
                    role: raw
                        .get("role")
                        .and_then(Value::as_str)
                        .unwrap_or("read")
                        .into(),
                    stale: raw.get("stale").and_then(Value::as_bool).unwrap_or(false),
                    ranges: parse_held_ranges(raw.get("ranges")),
                    total_lines: raw.get("total_lines").and_then(Value::as_u64).unwrap_or(0),
                    content_ref: raw
                        .get("content_ref")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .into(),
                    first_ev: raw.get("first_ev").and_then(Value::as_u64).unwrap_or(0),
                    last_ev: raw.get("last_ev").and_then(Value::as_u64).unwrap_or(0),
                },
            );
        }
        // Python _fold_held_snapshot: a positive integer watermark MERGES
        // held_watermark into the last census (bool True is an int in Python
        // and True > 0, so the bool shape is preserved). Runs only when the
        // entries array was present, matching the oracle's early return.
        match event.get("watermark") {
            Some(Value::Bool(true)) => {
                self.last_census
                    .insert("held_watermark".into(), CensusValue::Bool(true));
            }
            Some(value) => {
                if let Some(wm) = value.as_i64().filter(|wm| *wm > 0) {
                    self.last_census
                        .insert("held_watermark".into(), CensusValue::Int(wm));
                } else if let Some(wm) = value.as_u64().filter(|wm| *wm > 0) {
                    self.last_census
                        .insert("held_watermark".into(), CensusValue::UInt(wm));
                }
            }
            None => {}
        }
    }
    fn fold_action(&mut self, event: &Map<String, Value>, ev: u64, live: bool) {
        // Oracle reads `name` only; the native fold keeps the historical
        // `tool` alias as a truthy fallback (the emitter stamps `name`).
        let tool = {
            let name = py_truthy_str(event.get("name"));
            if name.is_empty() {
                py_truthy_str(event.get("tool"))
            } else {
                name
            }
        };
        if tool.is_empty() || ledger_exempt_tool(&tool) {
            return;
        }
        let cid = py_truthy_str(event.get("call_id"));
        let args = match event.get("arguments") {
            Some(Value::Object(map)) => Value::Object(map.clone()),
            _ => Value::Object(Map::new()),
        };
        let fingerprint = attempt_fingerprint(&tool, &args, &self.cwd, None);
        let id = self.attempt_for_fp(fingerprint, &tool, &cid, ev, live);
        if !cid.is_empty() {
            // First-wins (oracle `_call_index.setdefault`, workstate.py:685):
            // a reused call_id never steals the alias from the first row.
            self.call_index.entry(cid).or_insert(id);
        }
    }
    fn fold_result(&mut self, event: &Map<String, Value>, ev: u64, live: bool) {
        let tool = {
            let name = py_truthy_str(event.get("name"));
            if name.is_empty() {
                py_truthy_str(event.get("tool"))
            } else {
                name
            }
        };
        // Oracle gates only the exempt-tool case at the top (workstate.py:689);
        // an empty name is NOT exempt and must still resolve through _call_index.
        if ledger_exempt_tool(&tool) {
            return;
        }
        let cid = py_truthy_str(event.get("call_id"));
        let status = py_truthy_str(event.get("status"));
        let text = py_truthy_str(event.get("text"));
        // Oracle resolves receipts ONLY through `_call_index` (workstate.py:697),
        // regardless of name; a legacy/crash-gap receipt may omit name but carry a
        // known call_id. An empty/unknown call_id never scans rows by call_id.
        let mut att_id = if cid.is_empty() {
            None
        } else {
            self.call_index.get(&cid).cloned()
        };
        if att_id
            .as_ref()
            .is_some_and(|id| !self.attempts.contains_key(id))
        {
            att_id = None;
        }
        if att_id.is_none() {
            // Derivation is gated on a non-empty name (oracle workstate.py:699):
            // a nameless receipt with no resolvable intent has no identity.
            if tool.is_empty() {
                return;
            }
            // A receipt with no journaled intent (crash gap, absorbed hit emitted
            // by a gate, or a legacy journal): derive the row from the receipt.
            // No derivable arguments means a GATE-refused call with no identity —
            // the gate's own `attempt` event is its durable record, so inventing
            // a row here would pollute the ledger (workstate.py:699-712).
            let args = args_from_receipt(event);
            if args.is_empty() {
                return;
            }
            let fingerprint = attempt_fingerprint(&tool, &Value::Object(args), &self.cwd, None);
            att_id = Some(self.attempt_for_fp(fingerprint, &tool, &cid, ev, live));
        }
        let Some(id) = att_id else {
            return;
        };
        if receipt_not_run(event) {
            let att = self.attempts.get_mut(&id).expect("resolved attempt row");
            if let Some(&last) = att.evs.last().filter(|_| att.verdict != "open") {
                // A skipped repeat must not overwrite an actual result for
                // this fingerprint or shift its provenance to the new intent.
                att.last_ev = last;
                return;
            }
            if att.requests == 0 && matches!(att.verdict.as_str(), "open" | "not_run") {
                // Keep the receipt pointer, but exclude it from the execution
                // count, held files, verification and the goal-less streak.
                att.verdict = "not_run".into();
                att.last_ev = ev;
                att.evidence = format!("ev:{ev}");
                att.tries = att.blocks;
                return;
            }
        }
        let verdict = receipt_verdict(event);
        let (att_tool, att_target, att_goal_id, att_verified_before) = {
            let att = self.attempts.get_mut(&id).expect("resolved attempt row");
            att.verdict = verdict.into();
            if let Some(code) = event.get("exit_code").and_then(Value::as_i64) {
                att.exit_code = Some(code);
            }
            // h138: the failure category of the LAST failed/inconclusive receipt.
            if matches!(verdict, "failed" | "inconclusive") {
                let kind = py_truthy_str(event.get("error_kind"));
                if !kind.is_empty() {
                    att.error_kind = kind;
                }
            }
            att.last_ev = ev;
            if !att.evs.contains(&ev) {
                att.evs.push(ev);
            }
            if att.evs.len() > 12 {
                att.evs.drain(..att.evs.len() - 12);
            }
            recount(att);
            let content_ref = py_truthy_str(event.get("content_ref"));
            att.evidence = if content_ref.is_empty() {
                format!("ev:{ev}")
            } else {
                format!("ev:{ev} {content_ref}")
            };
            att.requests = if matches!(
                status.as_str(),
                "denied"
                    | "rejected"
                    | "slate"
                    | "cached"
                    | "knowledge_hit"
                    | "dedup"
                    | "attempt_repeat"
            ) {
                0
            } else {
                1
            };
            if live || att.touched_sigs.is_empty() {
                stamp_sigs(att, live);
            }
            (
                att.tool.clone(),
                att.target.clone(),
                att.goal_id.clone(),
                att.verified,
            )
        };
        // The held index is derived from receipts, exactly like the ledger:
        // zero model cooperation, restart re-derives it from the journal (I1).
        self.fold_held_from_receipt(event, ev, &tool);
        let mut verified_now = att_verified_before;
        if verdict == "worked" && is_verify(&att_tool, &att_target, &text) {
            verified_now = true;
            let att = self.attempts.get_mut(&id).expect("resolved attempt row");
            att.verified = true;
            att.evidence = Self::python_strip(&format!("{} ✓verify", att.evidence));
            if !att_goal_id.is_empty() {
                if let Some(task) = self.tasks.get_mut(&att_goal_id) {
                    if task.verified.is_empty() {
                        task.verified = format!("a:{id}");
                        for item in [format!("ev:{ev}"), format!("a:{id}")] {
                            if !task.evidence.contains(&item) {
                                task.evidence.push(item);
                            }
                        }
                        self.wseq += 1;
                        task.updated_wseq = self.wseq;
                    }
                }
            }
        }
        // Structural goal-less signal (§5.3b): an attempt serving neither a task
        // nor a hypothesis AND producing no verified effect is a loop candidate.
        // Reset by an effect, not by vocabulary (workstate.py:750-761).
        let effect =
            verified_now || (matches!(tool.as_str(), "write" | "edit") && verdict == "worked");
        let att = self.attempts.get(&id).expect("resolved attempt row");
        if att.goal_id.is_empty()
            && att.hypothesis_id.is_empty()
            && GOALLESS_CLASSES.contains(&att.fp_class.as_str())
            && !effect
        {
            self.goalless_streak += 1;
        } else {
            self.goalless_streak = 0;
        }
    }
    /// Explicit `attempt` event: annotation-first, no double counting
    /// (workstate.py:927-1009). Resolves id -> call_id -> fp, CREATES a row
    /// when none resolves (gate-refusal events are the durable record of
    /// refused calls), then enriches verdict/why/links/blocks/tries/sigs.
    fn fold_attempt(&mut self, event: &Map<String, Value>, ev: u64, live: bool) {
        let tool = {
            let name = py_truthy_str(event.get("tool"));
            if name.is_empty() {
                py_truthy_str(event.get("name"))
            } else {
                name
            }
        };
        if ledger_exempt_tool(&tool) {
            return;
        }
        let fp = py_truthy_str(event.get("fp"));
        let cid = py_truthy_str(event.get("call_id"));
        let aid = {
            let explicit = py_truthy_str(event.get("attempt_id"));
            if explicit.is_empty() {
                py_truthy_str(event.get("id"))
            } else {
                explicit
            }
        };
        let mut resolved = if !aid.is_empty() && self.attempts.contains_key(&aid) {
            Some(aid)
        } else {
            None
        };
        if resolved.is_none() && !cid.is_empty() {
            if let Some(id) = self.call_index.get(&cid) {
                if self.attempts.contains_key(id) {
                    resolved = Some(id.clone());
                }
            }
        }
        if resolved.is_none() && !fp.is_empty() {
            if let Some(id) = self.fp_index.get(&fp) {
                if self.attempts.contains_key(id) {
                    resolved = Some(id.clone());
                }
            }
        }
        let id = match resolved {
            Some(id) => id,
            None => {
                let args = event
                    .get("args")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let fingerprint = if fp.is_empty() {
                    attempt_fingerprint(&tool, &Value::Object(args), &self.cwd, None)
                } else {
                    // A provided fingerprint is adopted VERBATIM (no "sha1:"
                    // prefix, no recompute): merge_child keeps the identity it
                    // was recorded with (workstate.py:956-960).
                    let class = {
                        let class = py_truthy_str(event.get("fp_class"));
                        if class.is_empty() {
                            "other".to_owned()
                        } else {
                            class
                        }
                    };
                    let target = {
                        let target = py_truthy_str(event.get("target"));
                        if target.is_empty() {
                            tool.clone()
                        } else {
                            target
                        }
                    };
                    (fp, class, target)
                };
                let first_ev = event
                    .get("first_ev")
                    .and_then(Value::as_u64)
                    .filter(|value| *value > 0)
                    .unwrap_or(ev);
                self.attempt_for_fp(fingerprint, &tool, &cid, first_ev, live)
            }
        };
        let verdict = py_truthy_str(event.get("verdict"));
        if !verdict.is_empty() {
            self.attempts
                .get_mut(&id)
                .expect("resolved attempt row")
                .verdict = verdict;
        }
        let why = py_truthy_str(event.get("why"));
        if !why.is_empty() {
            self.attempts
                .get_mut(&id)
                .expect("resolved attempt row")
                .why = one_line(&why, 240);
        }
        let goal_id = py_truthy_str(event.get("goal_id"));
        if !goal_id.is_empty() {
            let (att_verified, att_last_ev) = {
                let att = self.attempts.get_mut(&id).expect("resolved attempt row");
                att.goal_id = goal_id.clone();
                (att.verified, att.last_ev)
            };
            // F-13: a ✓verify attempt linked to a task AFTER its receipt still
            // proves that task done — the link is the missing piece, not the
            // proof (workstate.py:970-978).
            if att_verified {
                if let Some(task) = self.tasks.get_mut(&goal_id) {
                    if task.verified.is_empty() {
                        task.verified = format!("a:{id}");
                        for item in [format!("ev:{att_last_ev}"), format!("a:{id}")] {
                            if !task.evidence.contains(&item) {
                                task.evidence.push(item);
                            }
                        }
                        self.wseq += 1;
                        task.updated_wseq = self.wseq;
                    }
                }
            }
        }
        let hypothesis_id = py_truthy_str(event.get("hypothesis_id"));
        if !hypothesis_id.is_empty() {
            let att_verdict = {
                let att = self.attempts.get_mut(&id).expect("resolved attempt row");
                att.hypothesis_id = hypothesis_id.clone();
                att.verdict.clone()
            };
            if let Some(hyp) = self.hypotheses.get_mut(&hypothesis_id) {
                if !hyp.attempts.contains(&id) {
                    hyp.attempts.push(id.clone());
                }
                if matches!(att_verdict.as_str(), "failed" | "worked") && hyp.status == "open" {
                    // Non-destructive: never auto-settled (workstate.py:984-985).
                    hyp.status = "testing".into();
                }
            }
        }
        if let Some(code) = event.get("exit_code").and_then(Value::as_i64) {
            self.attempts
                .get_mut(&id)
                .expect("resolved attempt row")
                .exit_code = Some(code);
        }
        let evidence = py_truthy_str(event.get("evidence"));
        if !evidence.is_empty() {
            // Raw str(v)[:200] character cut — no one_line (workstate.py:988-989).
            self.attempts
                .get_mut(&id)
                .expect("resolved attempt row")
                .evidence = truncate_chars(&evidence, 200);
        }
        if py_is_truthy(event.get("blocked")) {
            self.attempts
                .get_mut(&id)
                .expect("resolved attempt row")
                .blocks += 1;
        }
        {
            let att = self.attempts.get_mut(&id).expect("resolved attempt row");
            // tries is DERIVED, not a high-water mark: the event floor applies,
            // then _recount recomputes max(1, len(evs)+blocks), then the event
            // value raises it again — so a later smaller `tries` shrinks the
            // count back to max(derivation, ev.tries) (workstate.py:992-996).
            let ev_tries = event.get("tries").and_then(Value::as_i64).unwrap_or(0);
            if ev_tries > att.tries as i64 {
                att.tries = ev_tries as u64;
            }
            recount(att);
            if ev_tries > 0 && att.tries < ev_tries as u64 {
                att.tries = ev_tries as u64;
            }
            if py_is_truthy(event.get("touched")) {
                if let Some(items) = event.get("touched").and_then(Value::as_array) {
                    att.touched = items
                        .iter()
                        .take(24)
                        .map(|path| py_str_scalar(Some(path)))
                        .collect();
                    let mut sigs: Vec<Option<[i64; 2]>> = Vec::new();
                    if let Some(raw) = event.get("touched_sigs").and_then(Value::as_array) {
                        for sig in raw {
                            match sig.as_array() {
                                Some(pair) if pair.len() == 2 => {
                                    match (py_note_id(Some(&pair[0])), py_note_id(Some(&pair[1]))) {
                                        (Some(size), Some(mtime)) => sigs.push(Some([size, mtime])),
                                        _ => sigs.push(None),
                                    }
                                }
                                _ => sigs.push(None),
                            }
                        }
                    }
                    if !sigs.is_empty() {
                        att.touched_sigs = sigs;
                    }
                    let src = py_truthy_str(event.get("sigs_src"));
                    att.sigs_src = if !src.is_empty() {
                        src
                    } else if !att.sigs_src.is_empty() {
                        att.sigs_src.clone()
                    } else {
                        "live".to_owned()
                    };
                }
            }
            att.last_ev = att.last_ev.max(ev);
        }
        let wseq = self.honor_wseq(event);
        self.attempts
            .get_mut(&id)
            .expect("resolved attempt row")
            .wseq = wseq;
    }

    /// One row per fingerprint (COALESCE by construction, workstate.py:847-876):
    /// a repeat of the same experiment updates `last_ev` instead of adding a
    /// row; `evs` stays receipt-only. Creation bumps the global wseq and
    /// registers the fingerprint + first-wins call alias.
    ///
    /// MW-06-RB intentional difference: the oracle `_attempt_for_fp` has NO
    /// verdict filter and re-coalesces retries onto rolled_back rows; the
    /// native fold skips them so a rolled-back dead end never absorbs the
    /// retried branch. Pinned by the rolled_back regression tests.
    fn attempt_for_fp(
        &mut self,
        fingerprint: (String, String, String),
        tool: &str,
        cid: &str,
        ev: u64,
        live: bool,
    ) -> String {
        let (fp, fp_class, target) = fingerprint;
        if let Some(aid) = self.fp_index.get(&fp).cloned() {
            if let Some(att) = self.attempts.get_mut(&aid) {
                if att.verdict != "rolled_back" {
                    if att.verdict == "not_run" {
                        att.verdict = "open".into();
                        att.evidence.clear();
                    }
                    att.last_ev = ev;
                    if !cid.is_empty() && att.call_id.is_empty() {
                        att.call_id = cid.into();
                    }
                    return aid;
                }
            }
        }
        self.next_attempt += 1;
        let id = format!("a{}", self.next_attempt);
        self.wseq += 1;
        let wseq = self.wseq;
        let mut record = AttemptProjectionRecord {
            id: id.clone(),
            fp: fp.clone(),
            fp_class,
            tool: tool.into(),
            target: one_line(&target, 120),
            call_id: cid.into(),
            goal_id: String::new(),
            hypothesis_id: String::new(),
            verdict: "open".into(),
            tries: 1,
            blocks: 0,
            first_ev: ev,
            last_ev: ev,
            exit_code: None,
            evidence: String::new(),
            evs: Vec::new(),
            why: String::new(),
            requests: 0,
            verified: false,
            error_kind: String::new(),
            // Creation-time salient targets are deferred to MW-08; explicit
            // attempt events may provide touched paths before then.
            touched: Vec::new(),
            touched_sigs: Vec::new(),
            sigs_src: String::new(),
            wseq,
        };
        stamp_sigs(&mut record, live);
        self.attempts.insert(id.clone(), record);
        self.fp_index.insert(fp, id.clone());
        if !cid.is_empty() {
            self.call_index
                .entry(cid.to_owned())
                .or_insert_with(|| id.clone());
        }
        id
    }

    /// Python `record_held` (workstate.py:643-655): bump the global wseq, then
    /// union-merge the fields the held record carries (first_ev keeps the
    /// oldest, ranges sorted-union, content_ref keep-old-if-new-empty) and
    /// REPLACE the row — role/stale/total_lines come from the new receipt.
    /// Per-held wseq/outline/content_hash/attempts fields are deferred to
    /// MW-04; the global bump is applied so counter parity holds.
    fn record_held(&mut self, mut held: HeldProjectionRecord) {
        if held.path.is_empty() {
            return;
        }
        self.wseq += 1;
        if let Some(cur) = self.held.get(&held.path) {
            held.first_ev = if cur.first_ev != 0 {
                cur.first_ev
            } else {
                held.first_ev
            };
            let mut ranges = cur.ranges.clone();
            ranges.extend(held.ranges.iter().copied());
            ranges.sort_unstable();
            ranges.dedup();
            held.ranges = ranges;
            if held.content_ref.is_empty() {
                held.content_ref = cur.content_ref.clone();
            }
        }
        self.held.insert(held.path.clone(), held);
    }

    /// Per-tool held grammar (workstate.py:783-826). Receipt-derived index
    /// rows keyed by `canonical_path`; bodies stay in FileSlate/scratch.
    fn fold_held_from_receipt(&mut self, event: &Map<String, Value>, ev: u64, tool: &str) {
        let status = py_truthy_str(event.get("status"));
        if matches!(status.as_str(), "denied" | "rejected" | "failed" | "error") {
            return;
        }
        let args = args_from_receipt(event);
        let path = {
            let direct = py_truthy_str(event.get("path"));
            if direct.is_empty() {
                py_truthy_str(args.get("path"))
            } else {
                direct
            }
        };
        let coverage = py_truthy_str(event.get("coverage"));
        let content_ref = py_truthy_str(event.get("content_ref"));
        if tool == "read" && !path.is_empty() && !py_is_truthy(event.get("constraint")) {
            // `of N` is read off the FIRST text line only (_TOTAL_RE); the
            // "(N lines, ...)" header shape is NOT a total source.
            let text = py_truthy_str(event.get("text"));
            let first_line = text.split('\n').next().unwrap_or("");
            let total = total_re()
                .captures(first_line)
                .and_then(|caps| caps.get(1))
                .and_then(|m| parse_py_uint(m.as_str()))
                .unwrap_or(0);
            let held =
                held_from_receipt(&path, &self.cwd, "read", &coverage, total, &content_ref, ev);
            self.record_held(held);
        } else if matches!(tool, "write" | "edit") && !path.is_empty() {
            let ap = canonical_path(&self.cwd, &path);
            let role = if tool == "write" { "written" } else { "edited" };
            if let Some(row) = self.held.get_mut(&ap) {
                // A mutation only moves role/stale/last_ev (I7): ranges,
                // total_lines and content_ref survive the upgrade untouched.
                // The sig re-stamp is deferred to MW-04 (no sig field yet);
                // the global wseq bump IS applied for counter parity.
                row.role = role.into();
                row.stale = false;
                row.last_ev = ev;
                self.wseq += 1;
            } else {
                let held = held_from_receipt(&path, &self.cwd, role, "", 0, &content_ref, ev);
                self.record_held(held);
            }
        } else if tool == "map" && !path.is_empty() {
            let held = held_from_receipt(&path, &self.cwd, "map", "", 0, "", ev);
            self.record_held(held);
        } else if tool == "exec" && !path.is_empty() {
            let held = held_from_receipt(&path, &self.cwd, "exec", &coverage, 0, &content_ref, ev);
            self.record_held(held);
        } else if tool == "py" && !content_ref.is_empty() {
            let ap = canonical_path(&self.cwd, &content_ref);
            let held = HeldProjectionRecord {
                path: ap,
                role: "scratch".into(),
                stale: false,
                ranges: Vec::new(),
                total_lines: 0,
                content_ref,
                first_ev: ev,
                last_ev: ev,
            };
            self.record_held(held);
        }
    }

    fn fold_typed(&mut self, event: &Map<String, Value>, event_n: u64) -> io::Result<()> {
        let op = event.get("op").and_then(Value::as_str).unwrap_or("upsert");
        let Some(items) = event.get("items").and_then(Value::as_array) else {
            return Ok(());
        };
        if op == "clear" {
            self.drop_unless_terminal(event_n);
            return Ok(());
        }
        let mut listed = std::collections::HashSet::new();
        for raw in items {
            let Some(raw) = raw.as_object() else {
                continue;
            };
            let text = one_line(&py_truthy_str(raw.get("text")), 220);
            let id = raw
                .get("id")
                .and_then(Value::as_str)
                .map(Self::python_strip)
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| self.id_for_text(&text));
            listed.insert(id.clone());
            self.upsert(&id, raw, event_n);
        }
        if op == "replace" {
            let ids = self
                .tasks
                .keys()
                .filter(|id| !listed.contains(*id))
                .cloned()
                .collect::<Vec<_>>();
            for id in ids {
                if let Some(task) = self.tasks.get_mut(&id) {
                    if !matches!(task.status.as_str(), "done" | "dropped" | "rolled_back") {
                        task.status = "dropped".into();
                        task.updated_ev = event_n;
                        self.wseq += 1;
                        task.updated_wseq = self.wseq;
                    }
                }
            }
        }
        Ok(())
    }

    fn fold_legacy(&mut self, event: &Map<String, Value>, event_n: u64) -> io::Result<()> {
        let Some(items) = event.get("items").and_then(Value::as_array) else {
            return Ok(());
        };
        let mut seen = std::collections::HashSet::new();
        if items.is_empty() {
            let ids = self.tasks.keys().cloned().collect::<Vec<_>>();
            for id in ids {
                if let Some(task) = self.tasks.get_mut(&id) {
                    if !matches!(task.status.as_str(), "done" | "dropped" | "rolled_back") {
                        task.status = "dropped".into();
                        task.updated_ev = event_n;
                        self.wseq += 1;
                        task.updated_wseq = self.wseq;
                    }
                }
            }
            return Ok(());
        }
        for (index, raw) in items.iter().enumerate() {
            let Some(raw) = raw.as_object() else {
                continue;
            };
            let id = raw
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("t{}", index + 1));
            seen.insert(id.clone());
            // Legacy todo pre-coerces verified/blocked_by via str(v or "") before
            // the shared upsert (oracle _fold_todo_legacy, workstate.py:1090-1091),
            // so a falsy scalar folds "" here even though the typed fold keeps its
            // raw str(v). upsert then applies the raw str[:80] cut (F2). Only these
            // two keys are pre-coerced; every other field keeps the shared path.
            let mut legacy_raw = raw.clone();
            for key in ["verified", "blocked_by"] {
                if let Some(value) = raw.get(key) {
                    legacy_raw.insert(key.into(), Value::String(py_truthy_str(Some(value))));
                }
            }
            self.upsert(&id, &legacy_raw, event_n);
        }
        let ids = self
            .tasks
            .keys()
            .filter(|id| !seen.contains(*id))
            .cloned()
            .collect::<Vec<_>>();
        for id in ids {
            if let Some(task) = self.tasks.get_mut(&id) {
                if !matches!(task.status.as_str(), "done" | "dropped" | "rolled_back") {
                    task.status = "dropped".into();
                    task.updated_ev = event_n;
                    self.wseq += 1;
                    task.updated_wseq = self.wseq;
                }
            }
        }
        Ok(())
    }

    fn upsert(&mut self, id: &str, raw: &Map<String, Value>, event_n: u64) {
        if !self.tasks.contains_key(id) {
            self.next_task = self.next_task.max(
                id.strip_prefix('t')
                    .and_then(|suffix| suffix.parse().ok())
                    .unwrap_or(0),
            );
            self.wseq += 1;
            self.tasks.insert(
                id.into(),
                TaskProjectionRecord {
                    id: id.into(),
                    text: String::new(),
                    status: "pending".into(),
                    parent_id: String::new(),
                    done_when: String::new(),
                    verified: String::new(),
                    evidence: Vec::new(),
                    blocked_by: String::new(),
                    created_wseq: self.wseq,
                    updated_wseq: self.wseq,
                    updated_ev: event_n,
                },
            );
        }
        let task = self.tasks.get_mut(id).unwrap();
        // The fold passes a field only when it is present and not None; a falsy
        // scalar still coerces (one_line does `str(v or "")`), matching Python.
        if let Some(value) = raw.get("text").filter(|v| !v.is_null()) {
            task.text = one_line(&py_truthy_str(Some(value)), 220);
        }
        if let Some(value) = raw.get("status").and_then(Value::as_str) {
            task.status = if TASK_STATUSES.contains(&value) {
                value
            } else {
                "pending"
            }
            .into();
        }
        // parent_id: raw coerced str, no one_line. Falsy non-string parent_id is
        // an out-of-contract documented boundary (F4): the oracle uses str(v)
        // (workstate.py:1055-1056) but the native fold keeps str(v or ""); the
        // emitter stamps string ids. Pinned by a boundary regression.
        if let Some(value) = raw.get("parent_id").filter(|v| !v.is_null()) {
            task.parent_id = py_truthy_str(Some(value));
        }
        // done_when genuinely uses _one_line (workstate.py:1058).
        if let Some(value) = raw.get("done_when").filter(|v| !v.is_null()) {
            task.done_when = one_line(&py_truthy_str(Some(value)), 160);
        }
        // verified / blocked_by: the oracle uses RAW str(v)[:80] — Python str
        // coercion (no `or ""` filter) then a character cut, with NO whitespace
        // collapse and NO ellipsis (workstate.py:1059-1062). F2 fix: these
        // previously went through one_line, which collapsed internal whitespace
        // runs and capped with "…". The typed fold passes the raw value, so
        // falsy scalars coerce (0 -> "0", false -> "False"); the legacy todo fold
        // pre-coerces str(v or "") before calling upsert (see fold_legacy).
        for (key, target) in [
            ("verified", &mut task.verified),
            ("blocked_by", &mut task.blocked_by),
        ] {
            if let Some(value) = raw.get(key).filter(|v| !v.is_null()) {
                *target = truncate_chars(&py_str_scalar(Some(value)), 80);
            }
        }
        if let Some(evidence) = raw.get("evidence").and_then(Value::as_array) {
            for item in evidence.iter().filter_map(Value::as_str) {
                if !task.evidence.iter().any(|known| known == item) {
                    task.evidence.push(item.into());
                }
            }
        }
        task.updated_ev = event_n;
    }

    fn drop_unless_terminal(&mut self, event_n: u64) {
        for task in self.tasks.values_mut() {
            if !matches!(task.status.as_str(), "done" | "dropped" | "rolled_back") {
                task.status = "dropped".into();
                task.updated_ev = event_n;
                self.wseq += 1;
                task.updated_wseq = self.wseq;
            }
        }
    }

    fn id_for_text(&mut self, text: &str) -> String {
        let key = norm_text(text).chars().take(80).collect::<String>();
        if !key.is_empty() {
            if let Some((id, _)) = self
                .tasks
                .iter()
                .find(|(_, task)| norm_text(&task.text).chars().take(80).collect::<String>() == key)
            {
                return id.clone();
            }
        }
        self.next_task += 1;
        format!("t{}", self.next_task)
    }
}

fn ledger_exempt_tool(tool: &str) -> bool {
    // `task` is retained as the existing native typed-state alias. Python's
    // todo/note/deepthink/memory exemption applies at every journal entry path.
    matches!(tool, "todo" | "task" | "note" | "deepthink" | "memory")
}

/// Classes whose attempts SHOULD serve a task or a hypothesis (§5.3b). Reads
/// and research are deliberately excluded: a long diverse read run is progress
/// (Python `_GOALLESS_CLASSES`, workstate.py:67). The native fingerprint bridge
/// classifies `py` as "other" until MW-08, so py receipts are a documented
/// scoped boundary of goalless parity (see the module header).
const GOALLESS_CLASSES: &[&str] = &["exec", "py", "write", "edit", "mcp"];

/// Python `_recount` (workstate.py:400-401): tries is DERIVED from receipt
/// provenance plus gate refusals, never an independent counter.
fn recount(att: &mut AttemptProjectionRecord) {
    att.tries = (att.evs.len() as u64 + att.blocks).max(1);
}

/// Python `_stamp_sigs` (workstate.py:878-884): stat every touched path and
/// record the provenance of the signatures. Journal replay folds the last two
/// events of each batch as live (see `reduce_tail`).
fn stamp_sigs(att: &mut AttemptProjectionRecord, live: bool) {
    att.touched_sigs = att.touched.iter().map(|path| sig_of(path)).collect();
    att.sigs_src = if live { "live" } else { "rehydrated" }.into();
}

/// Python `_sig` (workstate.py:82-92): (size, mtime_ns); None means "does not
/// exist", itself a comparable freshness state. Pre-epoch mtimes fold None
/// (a documented boundary; Python would report a negative nanosecond count).
fn sig_of(path: &str) -> Option<[i64; 2]> {
    let metadata = std::fs::metadata(path).ok()?;
    let modified = metadata.modified().ok()?;
    let mtime_ns = modified
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos() as i64;
    Some([metadata.len() as i64, mtime_ns])
}

// A replay from a POSIX host has no Windows drive. Looking up its cwd on
// this host would silently attach the current process's drive to every key.
#[cfg(windows)]
fn posix_journal_path(cwd: &str, path: &str) -> Option<String> {
    if !cwd.starts_with('/')
        || cwd.starts_with("//")
        || cwd.contains('\\')
        || path.starts_with("//")
        || path.contains('\\')
        || matches!(
            Path::new(path).components().next(),
            Some(std::path::Component::Prefix(_))
        )
    {
        return None;
    }
    let base = if path.starts_with('/') { "" } else { cwd };
    let mut parts = Vec::new();
    for part in base.split('/').chain(path.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    Some(format!("/{}", parts.join("/")))
}

// Native drive paths in a snapshot and relative receipts for those files
// must use the same key. Leave foreign and device/UNC snapshot names alone.
#[cfg(windows)]
fn windows_snapshot_key(cwd: &str, path: &str) -> String {
    use std::path::{Component, Prefix};
    let full = Path::new(cwd).join(path);
    if full.is_absolute()
        && matches!(
            full.components().next(),
            Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        )
    {
        return canonical_path(cwd, path);
    }
    path.to_owned()
}

#[cfg(windows)]
fn relative_file_key(base: &Path, key: &Path) -> String {
    key.strip_prefix(base)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| key.to_string_lossy().into_owned())
}

/// Python `storage.canonical_path` (storage.py:74-97): ONE path normalizer for
/// bookkeeping keys. Relative spellings resolve against the SESSION cwd (never
/// the process cwd), symlinks and `..` collapse, and an empty path stays empty.
/// Infallible: when resolution fails the slash-normalized input is the fallback
/// (bookkeeping must never raise).
fn canonical_path(cwd: &str, path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    #[cfg(windows)]
    if let Some(key) = posix_journal_path(cwd, path) {
        return key;
    }
    let expanded = expanduser(path);
    let raw = Path::new(&expanded);
    let joined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        let base = if cwd.is_empty() {
            std::env::current_dir().unwrap_or_default()
        } else {
            resolve_non_strict(Path::new(cwd))
        };
        base.join(raw)
    };
    resolve_non_strict(&joined).to_string_lossy().into_owned()
}

/// Python `os.path.expanduser` for the `~` / `~/...` shapes: HOME substitution
/// only. `~user/...` forms are outside the journal contract and stay verbatim.
fn expanduser(path: &str) -> String {
    let home = std::env::var("HOME").ok();
    if path == "~" {
        return home.unwrap_or_else(|| "~".to_owned());
    }
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = home {
            return format!("{}/{}", home.trim_end_matches('/'), rest);
        }
    }
    path.to_owned()
}

/// `Path.resolve()` with Python's default `strict=False`: canonicalize when the
/// path exists; otherwise canonicalize the longest existing ancestor and
/// normalize the remaining components lexically (`.` dropped, `..` popped).
/// This keeps one key per file for the fixture paths the corpus uses, which do
/// not exist on disk.
fn resolve_non_strict(path: &Path) -> PathBuf {
    if let Ok(resolved) = path.canonicalize() {
        return resolved;
    }
    let mut ancestor = path.to_path_buf();
    let mut tail: Vec<OsString> = Vec::new();
    while !ancestor.exists() {
        match ancestor.file_name() {
            Some(name) => {
                tail.push(name.to_os_string());
                ancestor.pop();
            }
            None => break,
        }
    }
    let mut base = ancestor.canonicalize().unwrap_or(ancestor);
    for component in tail.iter().rev() {
        if component == "." {
            continue;
        }
        if component == ".." {
            base.pop();
            continue;
        }
        base.push(component);
    }
    base
}

/// Python `_args_from_receipt` (workstate.py:828-838): best-effort args for a
/// receipt whose `action` was never journaled. Truthy top-level path/cmd first,
/// then the receipt's own arguments dict merged over them.
fn args_from_receipt(event: &Map<String, Value>) -> Map<String, Value> {
    let mut args = Map::new();
    for key in ["path", "cmd"] {
        if let Some(value) = event.get(key) {
            if py_is_truthy(Some(value)) {
                args.insert(key.into(), value.clone());
            }
        }
    }
    if let Some(Value::Object(extra)) = event.get("arguments") {
        for (key, value) in extra {
            args.insert(key.clone(), value.clone());
        }
    }
    args
}

/// Python `held_from_receipt` (workstate.py:2801-2823) for the fields the
/// native held record carries: canonical key, coverage ranges (`0 < lo <= hi`,
/// sorted dedup) and the `of N` total. rel/sig/outline/content_hash/turn/
/// attempts are deferred to MW-04.
fn held_from_receipt(
    path: &str,
    cwd: &str,
    role: &str,
    coverage: &str,
    total_lines: u64,
    content_ref: &str,
    ev: u64,
) -> HeldProjectionRecord {
    let ap = canonical_path(cwd, path);
    let mut total = total_lines;
    let mut ranges: Vec<[u64; 2]> = Vec::new();
    if !coverage.is_empty() {
        if total == 0 {
            if let Some(caps) = total_re().captures(coverage) {
                total = caps
                    .get(1)
                    .and_then(|m| parse_py_uint(m.as_str()))
                    .unwrap_or(0);
            }
        }
        let head = coverage.split(" of ").next().unwrap_or("");
        for caps in range_re().captures_iter(head) {
            let lo = caps.get(1).and_then(|m| parse_py_uint(m.as_str()));
            let hi = caps.get(2).and_then(|m| parse_py_uint(m.as_str()));
            if let (Some(lo), Some(hi)) = (lo, hi) {
                if lo > 0 && lo <= hi {
                    ranges.push([lo, hi]);
                }
            }
        }
        ranges.sort_unstable();
        ranges.dedup();
    }
    HeldProjectionRecord {
        path: ap,
        role: role.into(),
        stale: false,
        ranges,
        total_lines: total,
        content_ref: content_ref.into(),
        first_ev: ev,
        last_ev: ev,
    }
}

/// Python truthiness for the JSON shapes the journal contract allows:
/// null/false/0/""/[]/{} are falsy; everything else truthy.
fn py_is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
    }
}

/// Python `_TOTAL_RE` (workstate.py:70): `of\s+(\d+)`. C1: Python's `\s`
/// includes U+001C..U+001F, which Rust's `\s` omits (`PY_SPACE_CLASS`).
fn total_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(&format!(r"of[{sp}]+(\d+)", sp = PY_SPACE_CLASS)).expect("static total regex")
    })
}

/// Python `_RANGE_RE` (workstate.py:69): `(\d+)\s*-\s*(\d+)` (C1 class).
fn range_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(&format!(r"(\d+)[{sp}]*-[{sp}]*(\d+)", sp = PY_SPACE_CLASS))
            .expect("static range regex")
    })
}

/// Python `context.VERIFY_RX_CMD` (context.py:268-275): is this command
/// plausibly a test run? POSITIVE filter only — it never decides "verified".
/// C1: Python `\s`; C2: CPython re.I folds U+0130/U+0131 onto i/I.
fn verify_rx_cmd() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(&format!(
            "(?i)pytest|un{i}ttest|nose2|tox|nox|make{sp}+test|just{sp}+test|\
             cargo{sp}+test|go{sp}+test|npm{sp}+(run{sp}+)?test|pnpm{sp}+test|\
             yarn{sp}+test|bun{sp}+test|v{i}test|jest|mvn{sp}+test|gradle{sp}+?test|\
             gradlew{sp}+test|dotnet{sp}+test|rake{sp}+test|phpun{i}t|rspec|ctest",
            sp = format!("[{PY_SPACE_CLASS}]"),
            i = PY_I_CLASS
        ))
        .expect("static verify-cmd regex")
    })
}

/// Python `context.verification_receipt` (context.py:321-340), text-only form
/// (the workstate caller passes no exit code).
///
/// This delegates to the ONE canonical implementation in
/// [`super::evidence::verification_receipt`] rather than keeping a second copy
/// of the three marker regexes. The two copies were byte-identical in their
/// patterns and differed only in that this one pre-normalized U+001C..U+001F to
/// spaces — which the canonical regexes already accept directly through
/// `PY_SPACE_CLASS`. `the_local_receipt_copy_agreed_with_the_canonical_one`
/// pinned that equivalence over a generated corpus before the copy was removed,
/// so the deletion is evidence-backed, not a guess.
fn verification_receipt(text: &str) -> bool {
    super::evidence::verification_receipt(text, None)
}

/// Python `WorkState._is_verify` (workstate.py:906-925): read off the ATTEMPT
/// row (tool + human target), not the receipt — a tool_result carries no cmd.
///
/// `task.verified` is what the completion review reads as `unverified_done`, so
/// this is a THIRD completion decision path, not display decoration. It must
/// therefore apply the same evidence rules as the other two
/// (`engine::review::verified` and `engine::verified_effect`): the command has
/// to invoke a test runner directly, its exit status has to belong to that
/// program, and the run has to have collected a test. A printed claim, a pipe
/// that masks failure, or an empty collection is not verification here either.
fn is_verify(tool: &str, target: &str, text: &str) -> bool {
    tool == "exec"
        && verify_rx_cmd().is_match(target)
        && super::evidence::is_direct_test_command(target)
        && super::evidence::exit_status_is_authoritative(target)
        && verification_receipt(text)
        && super::evidence::collected_a_test(text)
}

/// Narrow deterministic Python fingerprint bridge for the common journaled
/// tool families. It deliberately does not yet implement Python's command/path
/// salient-target extractors, URL normalization, or all extension classes.
fn attempt_fingerprint(
    tool: &str,
    args: &Value,
    cwd: &str,
    provided: Option<&str>,
) -> (String, String, String) {
    let args = args.as_object();
    let text = |key: &str| {
        args.and_then(|map| map.get(key))
            .and_then(Value::as_str)
            .unwrap_or("")
    };
    #[cfg(windows)]
    let relative = |path: &str| {
        if path.is_empty() || cwd.is_empty() {
            return path.to_owned();
        }
        if let Some(key) = posix_journal_path(cwd, path) {
            return relative_file_key(Path::new(cwd), Path::new(&key));
        }
        // Resolve once for both the join and the prefix comparison.
        let base = resolve_non_strict(Path::new(cwd));
        let key = resolve_non_strict(&base.join(expanduser(path)));
        relative_file_key(&base, &key)
    };
    #[cfg(not(windows))]
    let relative = |path: &str| {
        if path.is_empty() {
            return String::new();
        }
        let raw = Path::new(path);
        let full = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            Path::new(cwd).join(raw)
        };
        let resolved = full.canonicalize().unwrap_or(full);
        resolved
            .strip_prefix(cwd)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| resolved.to_string_lossy().replace('\\', "/"))
    };
    let sha =
        |value: &str, len: usize| format!("{:x}", Sha1::digest(value.as_bytes()))[..len].to_owned();
    let (identity, class, target) = match tool {
        "read" => {
            let path = relative(text("path"));
            let offset = args
                .and_then(|a| a.get("offset"))
                .and_then(Value::as_i64)
                .unwrap_or(1);
            let full = args
                .and_then(|a| a.get("full"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let slice = if full || offset <= 1 { "head" } else { "mid" };
            (
                format!("read|{path}|{slice}"),
                "read".to_owned(),
                format!("{path} ({slice})"),
            )
        }
        "write" | "edit" => {
            let path = relative(text("path"));
            let body = if tool == "write" {
                text("content")
            } else {
                text("new_str")
            };
            let mut identity = format!("{tool}|{path}|{}", sha(body, 12));
            if tool == "edit" {
                identity.push_str(&format!("|{}", sha(text("old_str"), 8)));
            }
            (identity, tool.to_owned(), path)
        }
        "exec" => {
            let cmd = text("cmd");
            let normalized = normalize_py_separators(cmd)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let argv = normalized
                .split_whitespace()
                .next()
                .unwrap_or("")
                .chars()
                .take(60)
                .collect::<String>();
            (
                format!("exec|{argv}||{normalized}"),
                "exec".into(),
                normalized.chars().take(120).collect(),
            )
        }
        "map" | "memory" => {
            let action = text("action");
            let target = args
                .and_then(|a| {
                    a.get("path")
                        .or_else(|| a.get("pattern"))
                        .or_else(|| a.get("key"))
                        .or_else(|| a.get("topic"))
                        .or_else(|| a.get("text"))
                })
                .and_then(Value::as_str)
                .unwrap_or("")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let target = target.chars().take(200).collect::<String>();
            (
                format!("{tool}|{action}|{target}"),
                tool.into(),
                format!("{tool}:{action} {target}")
                    .chars()
                    .take(120)
                    .collect(),
            )
        }
        _ => {
            let canonical = args
                .map(|object| {
                    let mut sorted = object
                        .iter()
                        .filter(|(key, _)| !key.starts_with("_kepik_") && !key.starts_with("_cu_"))
                        .collect::<Vec<_>>();
                    sorted.sort_by_key(|(key, _)| *key);
                    serde_json::to_string(&sorted).unwrap_or_default()
                })
                .unwrap_or_default();
            let mcp = tool.contains("__");
            // Oracle fingerprint.py:290-295 hashes the FULL canonical blob for the
            // mcp class; only the other class coarsens to 2000 chars. Truncating
            // mcp args coalesces distinct large experiments into one ledger row,
            // erasing a failed dead-end. Keep the full identity for mcp. (The mcp
            // identity FORMAT parity — `mcp|name|blob` prefix and canonical_args —
            // remains the documented MW-08 deferral; this fixes the coalescing.)
            let body = if mcp {
                canonical.clone()
            } else {
                canonical.chars().take(2000).collect::<String>()
            };
            (
                format!("{tool}|{body}"),
                if mcp { "mcp".into() } else { "other".into() },
                format!("{tool} {canonical}").chars().take(120).collect(),
            )
        }
    };
    let fingerprint = provided
        .map(str::to_owned)
        .filter(|fp| fp.starts_with("sha1:"))
        .unwrap_or_else(|| format!("sha1:{}", sha(&identity, 16)));
    (fingerprint, class, target)
}

/// Only explicit non-execution is neutral. An aborted process may already
/// have run. Never infer dispatch from the tool's free-form output.
pub(super) fn receipt_not_run(event: &Map<String, Value>) -> bool {
    let meta = event.get("meta").unwrap_or(&Value::Null);
    matches!(
        event.get("status").and_then(Value::as_str),
        Some("not_executed" | "not_started" | "aborted")
    ) && event.get("executed") == Some(&Value::Bool(false))
        && event.get("exit_code").is_none_or(Value::is_null)
        && meta["exit_code"].is_null()
        && meta["cancelled_after_action"].is_null()
        && event.get("error_kind").and_then(Value::as_str) != Some("uncertain")
}

fn receipt_verdict(event: &Map<String, Value>) -> &'static str {
    let status = event
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    if status == "benign_no_match" {
        return "worked";
    }
    let nonzero = event.get("exit_code").is_some_and(|value| {
        value.as_i64().is_some_and(|code| code != 0) || value == &Value::Bool(true)
    });
    if matches!(status.as_str(), "failed" | "error" | "denied" | "rejected") || nonzero {
        return "failed";
    }
    if status == "uncertain" {
        return "inconclusive";
    }
    if matches!(
        status.as_str(),
        "cached"
            | "slate"
            | "knowledge_hit"
            | "dedup"
            | "attempt_repeat"
            | "succeeded"
            | "ok"
            | "success"
            | "running"
            | ""
    ) {
        let text = event.get("text").and_then(Value::as_str).unwrap_or("");
        return if text.starts_with("error:") || text.starts_with("denied") {
            "failed"
        } else {
            "worked"
        };
    }
    "inconclusive"
}

/// Python `str.split()` / `str.strip()` whitespace: the Unicode `White_Space`
/// property PLUS the information separators U+001C..U+001F, which Rust's
/// `char::is_whitespace` excludes. Same predicate slice-1 uses in `python_strip`.
fn is_py_whitespace(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Map ONLY the information separators U+001C..U+001F to a space. These are the
/// sole code points Python's `re` `\s` / `str.split()` treat as whitespace that
/// Rust's Unicode `\s` / `split_whitespace` exclude. Standard whitespace
/// (including newlines) is left untouched so line-anchored regexes keep working.
/// Used by verify-promotion and exec-target normalization for oracle parity.
fn normalize_py_separators(s: &str) -> String {
    if s.chars().any(|c| ('\u{1c}'..='\u{1f}').contains(&c)) {
        s.chars()
            .map(|c| {
                if ('\u{1c}'..='\u{1f}').contains(&c) {
                    ' '
                } else {
                    c
                }
            })
            .collect()
    } else {
        s.to_string()
    }
}

/// Oracle `_held_from_json` ranges (workstate.py:2757-2759): a tuple of
/// (int(r[0]), int(r[1])) for each 2-element list entry; non-pair entries are
/// skipped. The snapshot fold must carry these instead of wiping them.
fn parse_held_ranges(value: Option<&Value>) -> Vec<[u64; 2]> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|r| {
            let Value::Array(pair) = r else { return None };
            if pair.len() != 2 {
                return None;
            }
            let lo = pair[0].as_u64()?;
            let hi = pair[1].as_u64()?;
            Some([lo, hi])
        })
        .collect()
}

/// Python `int()` accepts any Unicode decimal digit (Nd); Rust's
/// `str::parse::<u64>` accepts only ASCII 0-9. Normalize the standard decimal
/// scripts to ASCII before parsing so localized coverage totals/ranges replay
/// like the oracle. Each Unicode decimal block is ten contiguous code points
/// starting at a "digit zero"; a character outside these blocks (or a non-digit)
/// fails the parse, matching the prior ASCII-only behavior for exotic scripts.
fn parse_py_uint(s: &str) -> Option<u64> {
    const ZEROES: &[u32] = &[
        0x0660, 0x06F0, 0x07C0, 0x0966, 0x09E6, 0x0A66, 0x0AE6, 0x0B66, 0x0BE6, 0x0C66, 0x0CE6,
        0x0D66, 0x0DE6, 0x0E50, 0x0ED0, 0x0F20, 0x1040, 0x1090, 0x17E0, 0x1810, 0x1946, 0x19D0,
        0x1A80, 0x1A90, 0x1B50, 0x1BB0, 0x1C40, 0x1C50, 0xA620, 0xA8D0, 0xA900, 0xA9D0, 0xA9F0,
        0xAA50, 0xABF0, 0xFF10, 0x104A0, 0x10D30, 0x11066, 0x110F0, 0x11136, 0x111D0, 0x112F0,
        0x11450, 0x114D0, 0x11650, 0x116C0, 0x11730, 0x118E0, 0x11950, 0x11C50, 0x11D50, 0x11DA0,
        0x16A60, 0x16AC0, 0x16B50, 0x1D7CE, 0x1D7D8, 0x1D7E2, 0x1D7EC, 0x1D7F6, 0x1E140, 0x1E2F0,
        0x1E950, 0x1FBF0,
    ];
    let mut ascii = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii_digit() {
            ascii.push(c);
            continue;
        }
        let cp = c as u32;
        let digit = ZEROES
            .iter()
            .find_map(|&z| (cp >= z && cp < z + 10).then_some((cp - z) as u8));
        let d = digit?;
        ascii.push((b'0' + d) as char);
    }
    ascii.parse::<u64>().ok()
}

/// Python `str(v or "")` for the scalar shapes the journal contract allows.
/// Falsy scalars (null, false, 0, 0.0, "") become "" BEFORE str(); truthy strings
/// clone; truthy integers render exact i64/u64 digits and floats use Python's
/// float-str formatting (`py_float_str`); true -> "True". Array/object shapes are
/// outside the journal contract and fold as "" rather than guessing a Python
/// repr — a documented boundary pinned by test (slice-1 `objective_text`
/// precedent). This generalizes slice-1's scalar coercion without refactoring it.
fn py_truthy_str(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => {
            if number.as_f64() == Some(0.0) {
                String::new()
            } else if let Some(int) = number.as_i64() {
                int.to_string()
            } else if let Some(uint) = number.as_u64() {
                uint.to_string()
            } else {
                TaskProjection::py_float_str(&number.to_string())
            }
        }
        Some(Value::Bool(true)) => "True".to_owned(),
        _ => String::new(),
    }
}

/// Python `str(v)` with NO `or ""` truthy filter, for the scalar shapes the
/// journal contract allows. Unlike `py_truthy_str`, falsy scalars keep their
/// Python rendering: null -> "None", false -> "False", 0 -> "0", 0.0 -> "0.0",
/// "" -> "". Truthy strings clone; integers render exact i64/u64 digits; floats
/// use `py_float_str`; true -> "True". Array/object shapes are outside the
/// journal contract and fold as "" rather than guessing a Python repr (the same
/// documented boundary as `py_truthy_str`). Used where the oracle calls plain
/// `str(v)`: task `verified`/`blocked_by` (workstate.py:1059-1062) and
/// hypothesis `attempts` items (:586/:595).
pub(crate) fn py_str_scalar(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(true)) => "True".to_owned(),
        Some(Value::Bool(false)) => "False".to_owned(),
        Some(Value::Number(number)) => {
            if let Some(int) = number.as_i64() {
                int.to_string()
            } else if let Some(uint) = number.as_u64() {
                uint.to_string()
            } else {
                TaskProjection::py_float_str(&number.to_string())
            }
        }
        _ => String::new(),
    }
}

/// Python `s[:limit]`: a raw CHARACTER slice — no whitespace collapse and no
/// ellipsis. Distinct from `one_line`, which collapses whitespace and appends
/// "…" when over the cap. The oracle uses this raw cut for task `verified` /
/// `blocked_by` (`str(v)[:80]`, workstate.py:1059-1062).
pub(crate) fn truncate_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// Python `int(raw.get("id"))` for the note-id shapes the journal emits:
/// integers, integer-valued floats (truncated toward zero) and base-10 numeric
/// strings (whitespace-trimmed). Bool/array/object/null ids are outside the
/// contract and skipped (F5 boundary: the oracle coerces int(True)=1 /
/// int(False)=0, the native fold skips bools). Underscore numeric strings such
/// as "1_0" are also skipped: Rust's `parse::<i64>` rejects them where Python
/// `int("1_0")` accepts 10 (F5 boundary). The emitter stamps plain int ids, so
/// neither shape is reachable in-contract; both are pinned by a boundary
/// regression. Floats beyond i64 range saturate (a parse boundary; Python ints
/// are arbitrary precision).
fn py_note_id(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                Some(int)
            } else if let Some(uint) = number.as_u64() {
                i64::try_from(uint).ok()
            } else {
                number.as_f64().map(|f| f.trunc() as i64)
            }
        }
        Value::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// Python `_one_line`: `" ".join(str(text or "").split())` then a CHARACTER cap
/// (`len(s)` / `s[:cap-1]` are char-based, not byte-based). Callers pass the
/// already-coerced `py_truthy_str` text. Splitting uses Python whitespace
/// (including U+001C-1F), unlike Rust `split_whitespace`.
pub(crate) fn one_line(text: &str, limit: usize) -> String {
    let normalized = text
        .split(is_py_whitespace)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if normalized.chars().count() <= limit {
        normalized
    } else {
        normalized
            .chars()
            .take(limit.saturating_sub(1))
            .collect::<String>()
            + "…"
    }
}
/// Python `_norm_text`: lowercase, replace every non-`[\w\s]` char with a space,
/// then collapse whitespace. `\w` keeps `_`, so the keep predicate adds it.
/// Unicode boundary (documented): Rust `Alphabetic` includes some
/// Other_Alphabetic marks that Python `\w` excludes; the hermetic corpus is
/// ASCII and the battery's combining-mark case matches.
pub(crate) fn norm_text(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || ch.is_whitespace() || ch == '_' {
                ch
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn simple_hash(text: &str) -> String {
    use sha1::{Digest, Sha1};
    format!("{:x}", Sha1::digest(text.as_bytes()))[..8].to_owned()
}
/// Python `_ORIGIN_RANK` (workstate.py:61). The previous catch-all mapped
/// `fold -> 0`, inverting decision protection; the explicit map restores it.
pub(crate) fn origin_rank(origin: &str) -> u8 {
    match origin {
        "model" => 0,
        "fold" => 1,
        "user" => 2,
        "receipt" | "verified" => 3,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NativeJournal;
    use tempfile::tempdir;

    /// T-04 through the THIRD decision path. `task.verified` is what the
    /// completion review reads as `unverified_done`, so a spoof here marks a
    /// completed task verified without any test having run.
    #[test]
    fn workstate_verify_refuses_spoofed_and_masked_commands() {
        // Printed claim: the command never ran a test runner.
        assert!(!is_verify(
            "exec",
            "echo \"cargo test: 3 passed\"",
            "3 passed"
        ));
        assert!(!is_verify(
            "exec",
            "python -c \"print('3 passed')\"",
            "3 passed"
        ));
        // Masked exit status: the pipeline reports tail's status.
        assert!(!is_verify("exec", "cargo test | tail -5", "3 passed"));
        assert!(!is_verify("exec", "cargo test || echo failed", "3 passed"));
        // Zero collection: nothing was evaluated.
        assert!(!is_verify("exec", "cargo test", "running 0 tests"));
        assert!(!is_verify(
            "exec",
            "cargo test",
            "test result: ok. 0 passed; 0 failed; 1497 filtered out"
        ));
        // The real thing still verifies.
        assert!(is_verify("exec", "cargo test", "3 passed"));
        assert!(is_verify("exec", "pytest -q", "12 passed in 0.4s"));
        assert!(is_verify("exec", "uv run pytest tests/ -q", "5 passed"));
    }

    #[test]
    fn task_projection_matches_typed_upsert_replace_clear_and_paired_legacy_todo_contract() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal.append("todo",serde_json::json!({"items":[{"text":"old one","status":"active"},{"text":"old two"}]}).as_object().unwrap().clone()).unwrap();
        journal.append("task",serde_json::json!({"op":"upsert","items":[{"id":"t2","text":"new text","status":"done","evidence":["ev:3"]}]}).as_object().unwrap().clone()).unwrap();
        journal
            .append(
                "todo",
                serde_json::json!({"items":[{"text":"ignored after typed task"}]})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.tasks["t1"].status, "active");
        assert_eq!(state.tasks["t2"].status, "done");
        assert!(state.typed_task_events_seen);
        assert_eq!(state.tasks["t2"].evidence, vec!["ev:3"]);
    }

    #[test]
    fn task_replace_and_clear_mark_nonterminal_statuses_without_deleting_or_rewinding_ids() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal.append("task",serde_json::json!({"op":"replace","items":[{"id":"t1","text":"one","status":"done"},{"id":"t2","text":"two","status":"active"},{"id":"t3","text":"three","status":"pending"}]}).as_object().unwrap().clone()).unwrap();
        journal
            .append(
                "task",
                serde_json::json!({"op":"replace","items":[{"id":"t1","status":"done"}]})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.tasks["t1"].status, "done");
        assert_eq!(state.tasks["t2"].status, "dropped");
        assert_eq!(state.tasks["t3"].status, "dropped");
        journal
            .append(
                "task",
                serde_json::json!({"op":"clear","items":[]})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.tasks.len(), 3);
        assert_eq!(state.tasks["t1"].status, "done");
        assert_eq!(state.tasks["t2"].status, "dropped");
        assert_eq!(state.next_task, 3);
    }

    #[test]
    fn task_text_identity_and_fields_are_normalized_and_merged_like_python() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal.append("task",serde_json::json!({"op":"upsert","items":[{"text":"Fix, the WATCHDOG!","status":"active","done_when":"first\ncondition","evidence":["one"]}]}).as_object().unwrap().clone()).unwrap();
        journal.append("task",serde_json::json!({"op":"upsert","items":[{"text":"fix the watchdog","evidence":["two"]}]}).as_object().unwrap().clone()).unwrap();
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.tasks.len(), 1);
        let task = &state.tasks["t1"];
        assert_eq!(task.text, "fix the watchdog");
        assert_eq!(task.status, "active");
        assert_eq!(task.done_when, "first condition");
        assert_eq!(task.evidence, vec!["one", "two"]);
        assert_eq!(task.created_wseq, task.updated_wseq);
    }

    #[test]
    fn task_clear_legacy_todo_remains_full_replace_not_typed_clear_semantics() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal.append("todo",serde_json::json!({"items":[{"text":"first","status":"active"},{"text":"finished","status":"done"}]}).as_object().unwrap().clone()).unwrap();
        journal
            .append(
                "todo",
                serde_json::json!({"items":[]}).as_object().unwrap().clone(),
            )
            .unwrap();
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.tasks["t1"].status, "dropped");
        assert_eq!(state.tasks["t2"].status, "done");
    }

    #[test]
    fn full_schema_snapshot_declares_only_projected_tables_and_stays_rollback_shaped() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal.append("task",serde_json::json!({"op":"upsert","items":[{"id":"t1","text":"one","status":"active"}]}).as_object().unwrap().clone()).unwrap();
        let projection = TaskProjection::reduce(journal.events()).unwrap();
        let snapshot = projection.to_workstate_snapshot();
        assert_eq!(snapshot["schema"], "kepik.workstate/2");
        assert_eq!(
            snapshot["projected_tables"],
            serde_json::json!([
                "tasks",
                "attempts",
                "hypotheses",
                "decisions",
                "notes",
                "held"
            ])
        );
        assert_eq!(snapshot["tasks"]["t1"]["status"], "active");
        let rolled = crate::memory::workstate_rollback::rollback_from_event(&snapshot, 1).unwrap();
        assert_eq!(rolled.changed_records, 1);
        assert_eq!(rolled.snapshot["tasks"]["t1"]["status"], "rolled_back");
        let repeated =
            crate::memory::workstate_rollback::rollback_from_event(&rolled.snapshot, 1).unwrap();
        assert_eq!(repeated.changed_records, 0);
    }

    #[test]
    fn receipt_verdict_respects_structural_failure_prefixes_and_absorbed_requests() {
        for (status, text, exit, verdict, requests) in [
            ("succeeded", "ok", Some(1), "failed", 1),
            ("benign_no_match", "error: no matches", Some(1), "worked", 1),
            ("running", "started", None, "worked", 1),
            ("", "error: missing", None, "failed", 1),
            ("ok", "denied by policy", None, "failed", 1),
            ("knowledge_hit", "held", None, "worked", 0),
            ("dedup", "held", None, "worked", 0),
            ("attempt_repeat", "held", None, "worked", 0),
            ("SUCCEEDED", "body", None, "worked", 1),
            ("unknown", "body", None, "inconclusive", 1),
        ] {
            let root = tempdir().unwrap();
            let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
            journal
                .append(
                    "action",
                    serde_json::json!({"name":"exec","call_id":"c","arguments":{"cmd":"observe"}})
                        .as_object()
                        .unwrap()
                        .clone(),
                )
                .unwrap();
            journal.append("tool_result",serde_json::json!({"name":"exec","call_id":"c","status":status,"text":text,"exit_code":exit,"content_ref":"scratch/ref","error_kind":"input"}).as_object().unwrap().clone()).unwrap();
            let state = TaskProjection::reduce(journal.events()).unwrap();
            let att = &state.attempts["a1"];
            assert_eq!(att.verdict, verdict, "{status}/{text}");
            assert_eq!(att.requests, requests);
            assert_eq!(att.exit_code, exit);
            assert_eq!(att.evidence, "ev:2 scratch/ref");
            assert_eq!(
                att.error_kind,
                if matches!(verdict, "failed" | "inconclusive") {
                    "input"
                } else {
                    ""
                }
            );
        }
    }

    #[test]
    fn state_tool_actions_results_and_explicit_annotations_never_pollute_attempts() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal
            .append(
                "action",
                serde_json::json!({"name":"read","call_id":"read","arguments":{"path":"a"}})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        for tool in ["todo", "note", "deepthink", "memory", "task"] {
            journal
                .append(
                    "action",
                    serde_json::json!({"name":tool,"call_id":tool,"arguments":{}})
                        .as_object()
                        .unwrap()
                        .clone(),
                )
                .unwrap();
            // A malicious/old annotation naming a real attempt must not turn a
            // state-tool error into a durable failed world experiment.
            journal
                .append(
                    "attempt",
                    serde_json::json!({"tool":tool,"id":"a1","verdict":"failed"})
                        .as_object()
                        .unwrap()
                        .clone(),
                )
                .unwrap();
            journal.append("tool_result",serde_json::json!({"name":tool,"call_id":"read","status":"failed","path":"fake"}).as_object().unwrap().clone()).unwrap();
        }
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.attempts.len(), 1);
        assert_eq!(state.attempts["a1"].verdict, "open");
        assert!(state.held.is_empty());
    }

    #[test]
    fn not_run_is_neutral_across_cache_replay_rollback_and_retries() {
        use serde_json::json;
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        let action = |call| json!({"tool":"exec","call_id":call,"arguments":{"cmd":"pytest"}});
        let skip = |call| {
            json!({"tool":"exec","call_id":call,"status":"not_executed","executed":false,
                "exit_code":null,"error_kind":"constraint","text":"3 passed"})
        };
        append_obj(&mut journal, "action", action("a"));
        append_obj(&mut journal, "tool_result", skip("a"));
        let prefix = journal.events();
        let state = TaskProjection::reduce(prefix).unwrap();
        let row = &state.attempts["a1"];
        assert_eq!(row.verdict, "not_run");
        assert_eq!((row.tries, row.requests, state.goalless_streak), (0, 0, 0));
        assert!(!row.verified);
        assert_eq!(row.evidence, "ev:2");
        let view = state.render_state(1200, "", &Default::default());
        assert!(
            view.contains("NOT_RUN (1 distinct) · latest a1 exec ev:2"),
            "{view}"
        );
        assert!(!view.contains("INCONCLUSIVE") && !view.contains("dead-end"));
        let rolled = crate::memory::workstate_rollback::rollback_from_event(
            &state.to_workstate_snapshot(),
            2,
        )
        .unwrap();
        assert_eq!(rolled.snapshot["attempts"]["a1"]["verdict"], "rolled_back");

        let cache = root.path().join("work.sqlite3");
        let identity = WorkStateCacheIdentity {
            source_journal_sha256: native_event_prefix_sha256(prefix).unwrap(),
            event_count: prefix.len() as u64,
            branch_token: "branch".into(),
        };
        rebuild_workstate_cache(&cache, &state, &identity).unwrap();
        append_obj(&mut journal, "action", action("b"));
        assert_eq!(
            TaskProjection::reduce(journal.events()).unwrap().attempts["a1"].verdict,
            "open"
        );
        append_obj(
            &mut journal,
            "tool_result",
            json!({
                "tool":"exec","call_id":"b","status":"failed","executed":true,"exit_code":1
            }),
        );
        append_obj(&mut journal, "action", action("c"));
        append_obj(&mut journal, "tool_result", skip("c"));
        let replay = TaskProjection::reduce(journal.events()).unwrap();
        let recovered =
            rehydrate_workstate_projection(&cache, &identity, journal.events()).unwrap();
        assert_eq!(
            recovered.source,
            WorkStateProjectionSource::CacheTail { from_event: 3 }
        );
        for projection in [recovered.projection, replay] {
            let row = &projection.attempts["a1"];
            assert_eq!(row.verdict, "failed");
            assert_eq!(
                (row.tries, row.requests, projection.goalless_streak),
                (1, 1, 1)
            );
            assert_eq!(row.evs, [4]);
            assert_eq!(row.last_ev, 4);
            assert_eq!(row.evidence, "ev:4");
        }
    }

    #[test]
    fn not_run_needs_explicit_non_execution_without_contradictory_evidence() {
        use serde_json::json;
        for (fields, skipped) in [
            (json!({"status":"not_executed"}), false),
            (json!({"status":"not_started","executed":false}), true),
            (json!({"status":"aborted","executed":false}), true),
            (json!({"status":"aborted","executed":true}), false),
            (json!({"status":"uncertain","executed":false}), false),
            (
                json!({"status":"not_executed","executed":false,"exit_code":0}),
                false,
            ),
            (
                json!({"status":"not_executed","executed":false,"meta":{"exit_code":1}}),
                false,
            ),
        ] {
            assert_eq!(
                receipt_not_run(fields.as_object().unwrap()),
                skipped,
                "{fields}"
            );
        }
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "action",
            json!({"tool":"exec","call_id":"c","arguments":{"cmd":"inspect"}}),
        );
        append_obj(
            &mut journal,
            "effect_started",
            json!({"tool":"exec","call_id":"c","executed":true}),
        );
        let mut state = TaskProjection::reduce(journal.events()).unwrap();
        append_obj(
            &mut journal,
            "tool_result",
            json!({"tool":"exec","call_id":"c","status":"not_executed","executed":false}),
        );
        state.reduce_tail(&journal.events()[3..]).unwrap();
        assert_eq!(state.attempts["a1"].verdict, "inconclusive");
    }

    #[test]
    fn not_run_cannot_hide_a_started_retry_behind_an_older_success() {
        use serde_json::json;
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        let action = |call| json!({"tool":"exec","call_id":call,"arguments":{"cmd":"pytest"}});
        let skip =
            |call| json!({"tool":"exec","call_id":call,"status":"not_executed","executed":false});
        append_obj(&mut journal, "action", action("a"));
        append_obj(
            &mut journal,
            "tool_result",
            json!({
                "tool":"exec","call_id":"a","status":"succeeded","executed":true,"exit_code":0,"text":"3 passed in 0.5s"
            }),
        );
        append_obj(&mut journal, "action", action("b"));
        append_obj(&mut journal, "tool_result", skip("b"));
        let mut state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.attempts["a1"].verdict, "worked");
        assert_eq!(state.attempts["a1"].last_ev, 2);
        assert!(state.attempts["a1"].verified);
        append_obj(&mut journal, "action", action("c"));
        append_obj(
            &mut journal,
            "effect_started",
            json!({"tool":"exec","call_id":"c","executed":true}),
        );
        state.reduce_tail(&journal.events()[5..]).unwrap();
        append_obj(&mut journal, "tool_result", skip("c"));
        state.reduce_tail(&journal.events()[7..]).unwrap();
        let row = &state.attempts["a1"];
        assert_eq!(row.verdict, "inconclusive");
        assert!(!row.verified);
        assert_eq!(row.exit_code, None);
        assert_eq!(row.evs, [2, 7]);
    }

    #[test]
    fn repeated_receipts_keep_one_call_row_and_monotonic_receipt_try_count() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal
            .append(
                "action",
                serde_json::json!({"name":"exec","call_id":"c1","arguments":{"cmd":"pytest"}})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        journal.append("tool_result",serde_json::json!({"name":"exec","call_id":"c1","status":"failed","exit_code":1,"text":"failed"}).as_object().unwrap().clone()).unwrap();
        journal
            .append(
                "action",
                serde_json::json!({"name":"exec","call_id":"c2","arguments":{"cmd":"pytest"}})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        journal.append("tool_result",serde_json::json!({"name":"exec","call_id":"c2","status":"succeeded","text":"1 passed"}).as_object().unwrap().clone()).unwrap();
        let projection = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(projection.attempts.len(), 1);
        let attempt = &projection.attempts["a1"];
        assert_eq!(attempt.tries, 2);
        assert_eq!(attempt.evs, vec![2, 4]);
        assert_eq!(attempt.verdict, "worked");
        assert_eq!(attempt.call_id, "c1");
    }

    #[test]
    fn rolled_back_fingerprint_does_not_absorb_the_retried_branch_attempt() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal
            .append(
                "meta",
                serde_json::json!({"cwd":"/fixture/project"})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        journal
            .append(
                "user",
                serde_json::json!({"text":"branch one"})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        journal.append("action",serde_json::json!({"name":"exec","call_id":"old","arguments":{"cmd":"pytest tests/test_one.py"}}).as_object().unwrap().clone()).unwrap();
        journal.append("tool_result",serde_json::json!({"name":"exec","call_id":"old","status":"failed","exit_code":1,"text":"failed"}).as_object().unwrap().clone()).unwrap();
        journal
            .append(
                "user",
                serde_json::json!({"text":"branch two"})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        journal.append("action",serde_json::json!({"name":"exec","call_id":"new","arguments":{"cmd":"pytest tests/test_one.py"}}).as_object().unwrap().clone()).unwrap();
        journal.append("tool_result",serde_json::json!({"name":"exec","call_id":"new","status":"succeeded","text":"1 passed"}).as_object().unwrap().clone()).unwrap();
        let mut projection = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(projection.attempts.len(), 1);
        projection.attempts.get_mut("a1").unwrap().verdict = "rolled_back".into();
        projection.fold_action(serde_json::json!({"name":"exec","call_id":"retry","arguments":{"cmd":"pytest tests/test_one.py"}}).as_object().unwrap(),7,true);
        assert_eq!(projection.attempts.len(), 2);
        assert_eq!(projection.attempts["a1"].verdict, "rolled_back");
        assert_eq!(projection.attempts["a2"].verdict, "open");
    }

    #[test]
    fn workstate_cache_rebuild_is_rebuildable_and_branch_identity_invalidates_it() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal
            .append(
                "task",
                serde_json::json!({"items":[{"id":"t1","text":"one","status":"active"}]})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        let projection = TaskProjection::reduce(journal.events()).unwrap();
        let cache = root.path().join("work.sqlite3");
        let identity = WorkStateCacheIdentity {
            source_journal_sha256: "journal-a".into(),
            event_count: 2,
            branch_token: "branch-a".into(),
        };
        rebuild_workstate_cache(&cache, &projection, &identity).unwrap();
        assert!(workstate_cache_is_current(&cache, &identity).unwrap());
        assert!(!workstate_cache_is_current(
            &cache,
            &WorkStateCacheIdentity {
                branch_token: "branch-b".into(),
                ..identity.clone()
            }
        )
        .unwrap());
        let connection = rusqlite::Connection::open(&cache).unwrap();
        assert_eq!(
            connection
                .query_row("SELECT count(*) FROM tasks", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            1
        );
        drop(connection);
        let empty_identity = WorkStateCacheIdentity {
            event_count: 0,
            ..identity.clone()
        };
        rebuild_workstate_cache(&cache, &TaskProjection::default(), &empty_identity).unwrap();
        let connection = rusqlite::Connection::open(&cache).unwrap();
        assert_eq!(
            connection
                .query_row("SELECT count(*) FROM tasks", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn current_owned_cache_loads_exact_projection_without_becoming_authority() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal
            .append(
                "meta",
                serde_json::json!({"cwd":"/fixture/project"})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        journal
            .append(
                "task",
                serde_json::json!({"items":[{"id":"t1","text":"one","status":"active","evidence":["ev:1"]}]})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        journal
            .append(
                "action",
                serde_json::json!({"name":"read","call_id":"c1","arguments":{"path":"a.txt"}})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        journal
            .append(
                "tool_result",
                serde_json::json!({"name":"read","call_id":"c1","status":"succeeded","text":"a.txt  (1 lines, showing 1-1)\n    1\tvalue"})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        journal
            .append(
                "note",
                serde_json::json!({"items":[{"id":1,"text":"fact","kind":"finding"}]})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        let projection = TaskProjection::reduce(journal.events()).unwrap();
        let cache = root.path().join("work.sqlite3");
        let identity = WorkStateCacheIdentity {
            source_journal_sha256: "fixture-hash".into(),
            event_count: projection.watermark,
            branch_token: "branch".into(),
        };
        rebuild_workstate_cache(&cache, &projection, &identity).unwrap();
        let before = std::fs::read(&cache).unwrap();
        assert_eq!(
            load_current_workstate_cache(&cache, &identity).unwrap(),
            Some(projection)
        );
        assert_eq!(
            std::fs::read(&cache).unwrap(),
            before,
            "loader wrote cache bytes"
        );
        assert_eq!(
            load_current_workstate_cache(
                &cache,
                &WorkStateCacheIdentity {
                    branch_token: "other-branch".into(),
                    ..identity
                }
            )
            .unwrap(),
            None
        );
    }

    #[test]
    fn current_cache_loader_refuses_malformed_rows_without_repairing_them() {
        let root = tempdir().unwrap();
        let cache = root.path().join("work.sqlite3");
        let identity = WorkStateCacheIdentity {
            source_journal_sha256: "fixture-hash".into(),
            event_count: 0,
            branch_token: "branch".into(),
        };
        rebuild_workstate_cache(&cache, &TaskProjection::default(), &identity).unwrap();
        let connection = rusqlite::Connection::open(&cache).unwrap();
        connection
            .execute(
                "INSERT INTO tasks VALUES ('t1','active','','one','','','not-json','',1,1,0)",
                [],
            )
            .unwrap();
        drop(connection);
        let before = std::fs::read(&cache).unwrap();
        assert!(load_current_workstate_cache(&cache, &identity).is_err());
        assert_eq!(
            std::fs::read(&cache).unwrap(),
            before,
            "loader repaired malformed cache"
        );
    }

    #[test]
    fn current_cache_loader_refuses_previous_owners_and_rehydrates_from_journal() {
        let (local, foreign) = if cfg!(windows) {
            (WINDOWS_CACHE_OWNER, V6_CACHE_OWNER)
        } else {
            (V6_CACHE_OWNER, WINDOWS_CACHE_OWNER)
        };
        assert_eq!(CACHE_OWNER, local);
        assert!(PREVIOUS_CACHE_OWNERS.contains(&foreign));
        let root = tempdir().unwrap();
        let cache = root.path().join("work.sqlite3");
        let identity = WorkStateCacheIdentity {
            source_journal_sha256: native_event_prefix_sha256(&[]).unwrap(),
            event_count: 0,
            branch_token: "branch".into(),
        };
        for owner in PREVIOUS_CACHE_OWNERS {
            rebuild_workstate_cache(&cache, &TaskProjection::default(), &identity).unwrap();
            let connection = rusqlite::Connection::open(&cache).unwrap();
            connection
                .execute("UPDATE meta SET value=?1 WHERE key='cache_owner'", [owner])
                .unwrap();
            drop(connection);
            let before = std::fs::read(&cache).unwrap();
            assert!(load_current_workstate_cache(&cache, &identity).is_err());
            assert!(plan_workstate_cache(&cache, &identity, &[]).is_err());
            let recovered = rehydrate_workstate_projection(&cache, &identity, &[]).unwrap();
            assert_eq!(recovered.source, WorkStateProjectionSource::JournalReplay);
            assert_eq!(recovered.projection, TaskProjection::default());
            assert_eq!(std::fs::read(&cache).unwrap(), before);
        }
        rebuild_workstate_cache(&cache, &TaskProjection::default(), &identity).unwrap();
        assert!(matches!(
            plan_workstate_cache(&cache, &identity, &[]).unwrap(),
            WorkStateCachePlan::Fast { .. }
        ));
    }

    #[test]
    fn cache_tail_rehydration_preserves_coalesced_call_aliases_and_replays_on_digest_fault() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal
            .append(
                "action",
                serde_json::json!({"name":"exec","call_id":"first","arguments":{"cmd":"pytest tests/test_cache.py"}})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        journal
            .append(
                "tool_result",
                serde_json::json!({"name":"exec","call_id":"first","status":"failed","exit_code":1,"text":"failed"})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        journal
            .append(
                "action",
                serde_json::json!({"name":"exec","call_id":"second","arguments":{"cmd":"pytest tests/test_cache.py"}})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        let prefix = journal.events().to_vec();
        journal
            .append(
                "tool_result",
                serde_json::json!({"name":"exec","call_id":"second","status":"succeeded","text":"1 passed"})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        let full = TaskProjection::reduce(journal.events()).unwrap();
        let cache = root.path().join("work.sqlite3");
        // Every boundary includes cuts before/after action, receipt, and a
        // coalesced action alias. The last boundary must select cache-fast.
        for boundary in 0..=journal.events().len() {
            let cached_events = &journal.events()[..boundary];
            let identity = WorkStateCacheIdentity {
                source_journal_sha256: native_event_prefix_sha256(cached_events).unwrap(),
                event_count: boundary as u64,
                branch_token: "branch".into(),
            };
            let cached = TaskProjection::reduce(cached_events).unwrap();
            rebuild_workstate_cache(&cache, &cached, &identity).unwrap();
            let recovered =
                rehydrate_workstate_projection(&cache, &identity, journal.events()).unwrap();
            assert_eq!(recovered.projection, full, "cache boundary {boundary}");
            assert_eq!(
                recovered.source,
                if boundary == journal.events().len() {
                    WorkStateProjectionSource::CacheFast
                } else {
                    WorkStateProjectionSource::CacheTail {
                        from_event: boundary as u64,
                    }
                }
            );
        }
        let identity = WorkStateCacheIdentity {
            source_journal_sha256: native_event_prefix_sha256(&prefix).unwrap(),
            event_count: prefix.len() as u64,
            branch_token: "branch".into(),
        };
        rebuild_workstate_cache(&cache, &TaskProjection::reduce(&prefix).unwrap(), &identity)
            .unwrap();

        let cache_before = std::fs::read(&cache).unwrap();
        let recovered =
            rehydrate_workstate_projection(&cache, &identity, journal.events()).unwrap();
        assert_eq!(
            recovered.source,
            WorkStateProjectionSource::CacheTail {
                from_event: prefix.len() as u64
            }
        );
        assert_eq!(recovered.projection, full);
        assert_eq!(recovered.projection.attempts["a1"].evs, vec![2, 4]);
        assert_eq!(recovered.projection.attempts["a1"].verdict, "worked");
        assert_eq!(std::fs::read(&cache).unwrap(), cache_before);

        let connection = rusqlite::Connection::open(&cache).unwrap();
        connection
            .execute("UPDATE attempts SET verdict='tampered' WHERE id='a1'", [])
            .unwrap();
        drop(connection);
        let corrupt_before = std::fs::read(&cache).unwrap();
        assert!(load_current_workstate_cache(&cache, &identity).is_err());
        let recovered =
            rehydrate_workstate_projection(&cache, &identity, journal.events()).unwrap();
        assert_eq!(recovered.source, WorkStateProjectionSource::JournalReplay);
        assert_eq!(recovered.projection, full);
        assert_eq!(std::fs::read(&cache).unwrap(), corrupt_before);
    }

    #[test]
    fn cache_plan_verifies_prefix_and_returns_only_the_dense_tail() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal
            .append(
                "task",
                serde_json::json!({"items":[{"id":"t1","text":"first","status":"active"}]})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        let prefix = journal.events().to_vec();
        journal
            .append(
                "task",
                serde_json::json!({"items":[{"id":"t2","text":"tail","status":"pending"}]})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        let cache = root.path().join("work.sqlite3");
        let identity = WorkStateCacheIdentity {
            source_journal_sha256: native_event_prefix_sha256(&prefix).unwrap(),
            event_count: prefix.len() as u64,
            branch_token: "branch".into(),
        };
        let prefix_projection = TaskProjection::reduce(&prefix).unwrap();
        rebuild_workstate_cache(&cache, &prefix_projection, &identity).unwrap();
        let plan = plan_workstate_cache(&cache, &identity, journal.events()).unwrap();
        let WorkStateCachePlan::Tail {
            projection,
            from_event,
        } = plan
        else {
            panic!("expected a verified tail plan");
        };
        assert_eq!(from_event, prefix.len() as u64);
        assert_eq!(projection.watermark, journal.events().len() as u64);
        assert_eq!(projection.tasks["t1"].text, "first");
        assert_eq!(projection.tasks["t2"].text, "tail");

        let full_identity = WorkStateCacheIdentity {
            source_journal_sha256: native_event_prefix_sha256(journal.events()).unwrap(),
            event_count: journal.events().len() as u64,
            branch_token: "branch".into(),
        };
        let full_projection = TaskProjection::reduce(journal.events()).unwrap();
        rebuild_workstate_cache(&cache, &full_projection, &full_identity).unwrap();
        assert!(matches!(
            plan_workstate_cache(&cache, &full_identity, journal.events()).unwrap(),
            WorkStateCachePlan::Fast { .. }
        ));

        let mut rewritten = journal.events().to_vec();
        rewritten[0]
            .payload
            .insert("tampered".into(), Value::Bool(true));
        assert!(matches!(
            plan_workstate_cache(&cache, &full_identity, &rewritten).unwrap(),
            WorkStateCachePlan::Miss
        ));
    }

    #[test]
    fn cache_inspection_never_creates_state_and_rebuild_preserves_foreign_data() {
        let root = tempdir().unwrap();
        let path = root.path().join("missing/work.sqlite3");
        let identity = WorkStateCacheIdentity {
            source_journal_sha256: "fixture".into(),
            event_count: 0,
            branch_token: "branch".into(),
        };
        assert!(!workstate_cache_is_current(&path, &identity).unwrap());
        assert!(!path.parent().unwrap().exists());
        let path = root.path().join("project.sqlite3");
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TABLE notes(id TEXT,text TEXT); INSERT INTO notes VALUES ('keep','user work');").unwrap();
        drop(connection);
        let before = std::fs::read(&path).unwrap();
        assert!(rebuild_workstate_cache(&path, &TaskProjection::default(), &identity).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!workstate_cache_is_current(&path, &identity).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn cache_rebuild_refuses_symlink_and_hardlink_aliases() {
        use std::os::unix::fs::symlink;
        let root = tempdir().unwrap();
        let path = root.path().join("work.sqlite3");
        let identity = WorkStateCacheIdentity {
            source_journal_sha256: "fixture".into(),
            event_count: 0,
            branch_token: "branch".into(),
        };
        rebuild_workstate_cache(&path, &TaskProjection::default(), &identity).unwrap();
        let before = std::fs::read(&path).unwrap();
        let alias = root.path().join("alias.sqlite3");
        symlink(&path, &alias).unwrap();
        assert!(rebuild_workstate_cache(&alias, &TaskProjection::default(), &identity).is_err());
        assert!(!workstate_cache_is_current(&alias, &identity).unwrap());
        let hard = root.path().join("hard.sqlite3");
        std::fs::hard_link(&path, &hard).unwrap();
        assert!(rebuild_workstate_cache(&hard, &TaskProjection::default(), &identity).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn malformed_task_sequences_and_shapes_fail_instead_of_claiming_projection() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        journal
            .append(
                "task",
                serde_json::json!({"op":"replace","items":[{"text":"one"}]})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        assert_eq!(
            TaskProjection::reduce(journal.events())
                .unwrap()
                .tasks
                .len(),
            1
        );
        let mut events = journal.events().to_vec();
        events[1].seq = 20;
        assert_eq!(
            TaskProjection::reduce(&events).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }

    fn append_obj(journal: &mut NativeJournal, kind: &str, payload: Value) {
        journal
            .append(kind, payload.as_object().unwrap().clone())
            .unwrap();
    }

    #[test]
    fn objective_anchor_is_stable_under_restatement_and_moves_on_change() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "objective",
            serde_json::json!({"text": "  build the parser  "}),
        );
        append_obj(
            &mut journal,
            "objective",
            serde_json::json!({"text": "build the parser"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.objective, "build the parser");
        // create_session journals meta at seq 0; the first objective is seq 1
        // and the restatement at seq 2 must not move the anchor (Python §4.1).
        assert_eq!(state.objective_ev, 1);
        append_obj(
            &mut journal,
            "objective",
            serde_json::json!({"text": "ship the parser"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.objective, "ship the parser");
        assert_eq!(state.objective_ev, 3);
    }

    #[test]
    fn user_text_sets_objective_only_when_none_exists() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "user",
            serde_json::json!({"text": "first question"}),
        );
        append_obj(
            &mut journal,
            "user",
            serde_json::json!({"text": "later turn"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.objective, "first question");
        assert_eq!(state.objective_ev, 1);
        append_obj(&mut journal, "objective", serde_json::json!({"text": ""}));
        append_obj(
            &mut journal,
            "objective",
            serde_json::json!({"text": "explicit goal"}),
        );
        append_obj(
            &mut journal,
            "user",
            serde_json::json!({"text": "after explicit"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.objective, "explicit goal");
        assert_eq!(state.objective_ev, 4);
    }

    #[test]
    fn wstate_absorbs_integer_census_and_keeps_conflicts_sticky() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "wstate",
            serde_json::json!({"conflicts": 3, "tasks_open": 5, "flag": true, "note": "ignored"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.conflicts, 3);
        // Python absorbs isinstance(v, int) — bool included — excluding n/kind;
        // strings/floats are not census values.
        assert_eq!(
            state.last_census.get("tasks_open"),
            Some(&CensusValue::Int(5))
        );
        assert_eq!(
            state.last_census.get("flag"),
            Some(&CensusValue::Bool(true))
        );
        assert!(!state.last_census.contains_key("note"));
        assert!(!state.last_census.contains_key("n"));
        assert!(!state.last_census.contains_key("kind"));
        append_obj(
            &mut journal,
            "wstate",
            serde_json::json!({"conflicts": 0, "tasks_open": 7}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        // Zero conflicts keeps the previous count; the census is REPLACED
        // (and includes the conflicts field itself, like Python's filter).
        assert_eq!(state.conflicts, 3);
        assert_eq!(state.last_census.len(), 2);
        assert_eq!(
            state.last_census.get("tasks_open"),
            Some(&CensusValue::Int(7))
        );
        assert_eq!(
            state.last_census.get("conflicts"),
            Some(&CensusValue::Int(0))
        );
    }

    #[test]
    fn objective_text_coercion_matches_python_truthiness_and_strip() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        // Python: str(ev.get("text") or "").strip() — falsy 0/False/""/None
        // become the empty string before str(); whitespace-only never sets.
        append_obj(&mut journal, "objective", serde_json::json!({"text": 0}));
        append_obj(
            &mut journal,
            "objective",
            serde_json::json!({"text": false}),
        );
        append_obj(&mut journal, "user", serde_json::json!({"text": "   "}));
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.objective, "");
        assert_eq!(state.objective_ev, 0);
        append_obj(&mut journal, "objective", serde_json::json!({"text": 42}));
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.objective, "42");
        assert_eq!(state.objective_ev, 4);
        append_obj(&mut journal, "objective", serde_json::json!({"text": null}));
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.objective, "42");
    }

    #[test]
    fn combined_plan_survives_typed_history_cache_and_explicit_clear() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "task",
            serde_json::json!({"op":"replace","items":[]}),
        );
        append_obj(
            &mut journal,
            "todo",
            serde_json::json!({
                "items":[{"id":"s1","text":"Measure","status":"active"}],
                "notes":[{"id":1,"kind":"finding","text":"Quiet at rest"}]
            }),
        );
        let projection = TaskProjection::reduce(journal.events()).unwrap();
        let cache = root.path().join("plan.sqlite3");
        let identity = WorkStateCacheIdentity {
            source_journal_sha256: native_event_prefix_sha256(journal.events()).unwrap(),
            event_count: journal.events().len() as u64,
            branch_token: "fixture-branch".into(),
        };
        rebuild_workstate_cache(&cache, &projection, &identity).unwrap();
        let mut loaded = load_current_workstate_cache(&cache, &identity)
            .unwrap()
            .unwrap();
        assert_eq!(loaded.tasks["s1"].status, "active");
        assert_eq!(loaded.notes["1"].text, "Quiet at rest");
        append_obj(
            &mut journal,
            "todo",
            serde_json::json!({"items":[],"notes":[]}),
        );
        loaded
            .reduce_tail(&journal.events()[identity.event_count as usize..])
            .unwrap();
        assert_eq!(loaded.tasks["s1"].status, "dropped");
        assert_eq!(loaded.notes["1"].status, "stale");
    }

    #[test]
    fn snapshot_and_cache_roundtrip_carry_objective_fields() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "user",
            serde_json::json!({"text": "anchor question"}),
        );
        append_obj(
            &mut journal,
            "wstate",
            serde_json::json!({"conflicts": 2, "tasks_open": 4}),
        );
        let projection = TaskProjection::reduce(journal.events()).unwrap();
        let snapshot = projection.to_workstate_snapshot();
        assert_eq!(snapshot["objective"], "anchor question");
        assert_eq!(snapshot["objective_ev"], 1);
        assert_eq!(snapshot["conflicts"], 2);
        assert_eq!(snapshot["last_census"]["tasks_open"], 4);
        let cache = root.path().join("ws-cache.sqlite3");
        let identity = WorkStateCacheIdentity {
            source_journal_sha256: native_event_prefix_sha256(journal.events()).unwrap(),
            event_count: journal.events().len() as u64,
            branch_token: "fixture-branch".into(),
        };
        rebuild_workstate_cache(&cache, &projection, &identity).unwrap();
        let loaded = load_current_workstate_cache(&cache, &identity)
            .unwrap()
            .expect("current cache must load");
        assert_eq!(loaded, projection);
        let recovery = rehydrate_workstate_projection(&cache, &identity, journal.events()).unwrap();
        assert_eq!(recovery.source, WorkStateProjectionSource::CacheFast);
        assert_eq!(recovery.projection, projection);
    }

    #[test]
    fn objective_float_text_matches_python_str_formatting() {
        // Oracle-verified battery (independent review F1): Python str(float)
        // uses fixed notation for decimal exponents -4..=15 and scientific
        // with a signed two-digit exponent otherwise.
        for (text, expected) in [
            (serde_json::json!(1e20), "1e+20"),
            (serde_json::json!(1e16), "1e+16"),
            (serde_json::json!(1e15), "1000000000000000.0"),
            (serde_json::json!(0.0001), "0.0001"),
            (serde_json::json!(1e-5), "1e-05"),
            (serde_json::json!(1e-7), "1e-07"),
            (serde_json::json!(1.23e-7), "1.23e-07"),
            (serde_json::json!(4.5), "4.5"),
            (serde_json::json!(-1.5), "-1.5"),
            (serde_json::json!(100.0), "100.0"),
        ] {
            let root = tempdir().unwrap();
            let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
            append_obj(&mut journal, "objective", serde_json::json!({"text": text}));
            let state = TaskProjection::reduce(journal.events()).unwrap();
            assert_eq!(state.objective, expected, "text={text}");
        }
    }

    #[test]
    fn objective_integer_text_is_exact_at_i64_u64_boundaries() {
        for (text, expected) in [
            (serde_json::json!(u64::MAX), "18446744073709551615"),
            (serde_json::json!(i64::MIN), "-9223372036854775808"),
        ] {
            let root = tempdir().unwrap();
            let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
            append_obj(&mut journal, "objective", serde_json::json!({"text": text}));
            let state = TaskProjection::reduce(journal.events()).unwrap();
            assert_eq!(state.objective, expected);
        }
    }

    #[test]
    fn objective_strip_covers_python_information_separators() {
        // Independent review F2: Python str.strip() removes U+001C..U+001F,
        // which Rust's White_Space property excludes.
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(&mut journal, "objective", serde_json::json!({"text": "x"}));
        append_obj(
            &mut journal,
            "objective",
            serde_json::json!({"text": "\u{1c}x\u{1d}"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.objective, "x");
        // The separator-wrapped restatement must not move the anchor.
        assert_eq!(state.objective_ev, 1);
        append_obj(
            &mut journal,
            "user",
            serde_json::json!({"text": "\u{1e}  \u{1f}"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.objective, "x");
    }

    #[test]
    fn wstate_census_absorbs_u64_values_beyond_i64() {
        // Independent review F5: Python ints are arbitrary precision; values
        // that fit u64 but not i64 must not be dropped.
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "wstate",
            serde_json::json!({"big": u64::MAX, "small": -3}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(
            state.last_census.get("big"),
            Some(&CensusValue::UInt(u64::MAX))
        );
        assert_eq!(state.last_census.get("small"), Some(&CensusValue::Int(-3)));
    }

    #[test]
    fn held_watermark_merges_into_the_last_census() {
        // Independent review F3: Python _fold_held_snapshot merges a positive
        // integer watermark into _last_census (bool True is an int there).
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "wstate",
            serde_json::json!({"conflicts": 2, "tasks_open": 4}),
        );
        append_obj(
            &mut journal,
            "held",
            serde_json::json!({"entries": [{"path": "/fixture/a.txt", "role": "read"}], "watermark": 7}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(
            state.last_census.get("conflicts"),
            Some(&CensusValue::Int(2))
        );
        assert_eq!(
            state.last_census.get("tasks_open"),
            Some(&CensusValue::Int(4))
        );
        assert_eq!(
            state.last_census.get("held_watermark"),
            Some(&CensusValue::Int(7))
        );
        // Zero watermark does not merge; the census keeps its previous keys.
        append_obj(
            &mut journal,
            "held",
            serde_json::json!({"entries": [], "watermark": 0}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(
            state.last_census.get("held_watermark"),
            Some(&CensusValue::Int(7))
        );
        // Python isinstance(True, int) and True > 0: the bool shape is kept.
        append_obj(
            &mut journal,
            "held",
            serde_json::json!({"entries": [], "watermark": true}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(
            state.last_census.get("held_watermark"),
            Some(&CensusValue::Bool(true))
        );
        // Without an entries array Python returns before the watermark merge.
        append_obj(&mut journal, "held", serde_json::json!({"watermark": 9}));
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(
            state.last_census.get("held_watermark"),
            Some(&CensusValue::Bool(true))
        );
    }

    #[test]
    fn conflicts_non_integer_shapes_keep_previous_documented_boundary() {
        // Independent review F4 (documented intentional boundary): kern emits
        // int conflicts; Python int() would coerce 2.7/"3"/True, the native
        // fold keeps the previous count for non-integer shapes instead of
        // guessing. Pinned so the choice stays visible.
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(&mut journal, "wstate", serde_json::json!({"conflicts": 5}));
        for shape in [
            serde_json::json!(2.7),
            serde_json::json!("3"),
            serde_json::json!(true),
        ] {
            append_obj(
                &mut journal,
                "wstate",
                serde_json::json!({"conflicts": shape}),
            );
            let state = TaskProjection::reduce(journal.events()).unwrap();
            assert_eq!(state.conflicts, 5);
        }
    }

    #[test]
    fn pre_objective_cache_is_refused_and_replayed_not_silently_truncated() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "objective",
            serde_json::json!({"text": "durable goal"}),
        );
        let projection = TaskProjection::reduce(journal.events()).unwrap();
        let cache = root.path().join("ws-old-cache.sqlite3");
        let identity = WorkStateCacheIdentity {
            source_journal_sha256: "fixture-source".into(),
            event_count: journal.events().len() as u64,
            branch_token: "fixture-branch".into(),
        };
        rebuild_workstate_cache(&cache, &projection, &identity).unwrap();
        // Simulate a cache written before the objective fields existed: its
        // meta lacks the new keys. The strict loader must refuse it (never
        // guess defaults into truth) and rehydration must fall back to a full
        // journal fold that still carries the objective.
        rusqlite::Connection::open(&cache)
            .unwrap()
            .execute(
                "DELETE FROM meta WHERE key IN ('objective','objective_ev','conflicts','last_census')",
                [],
            )
            .unwrap();
        assert!(load_current_workstate_cache(&cache, &identity).is_err());
        let recovery = rehydrate_workstate_projection(&cache, &identity, journal.events()).unwrap();
        assert_eq!(recovery.source, WorkStateProjectionSource::JournalReplay);
        assert_eq!(recovery.projection.objective, "durable goal");
        assert_eq!(recovery.projection, projection);
    }

    // ---- SYN-07 S1 (MW-01/02/03) battery-mirrored regressions ----
    // Expected values pinned against the frozen Python oracle battery
    // (design-SYN-07-b-oracle/battery-out.json). These assert behavior on the
    // existing record fields so they compile before the schema grows.

    #[test]
    fn decision_fold_origin_survives_model_restate() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "decision",
            serde_json::json!({"id":"d1","text":"Use X","origin":"fold","why":"because","status":"active"}),
        );
        append_obj(
            &mut journal,
            "decision",
            serde_json::json!({"id":"d1","text":"Use Y","origin":"model","why":"","status":""}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let d = &state.decisions["d1"];
        // fold(1) outranks model(0): text/why/status/origin all preserved and the
        // creation ev anchor never moves on restate.
        assert_eq!(d.text, "Use X");
        assert_eq!(d.why, "because");
        assert_eq!(d.status, "active");
        assert_eq!(d.origin, "fold");
        assert_eq!(d.ev, 1);
    }

    #[test]
    fn decision_restate_absent_origin_keeps_old() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "decision",
            serde_json::json!({"id":"d1","text":"Use X","origin":"fold"}),
        );
        append_obj(
            &mut journal,
            "decision",
            serde_json::json!({"id":"d1","text":"Use Z"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let d = &state.decisions["d1"];
        assert_eq!(d.origin, "fold");
        assert_eq!(d.text, "Use X");
        assert_eq!(d.ev, 1);
    }

    #[test]
    fn decision_user_overwrites_fold_but_ev_anchor_stays() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "decision",
            serde_json::json!({"id":"d1","text":"Use X","origin":"fold","why":"because","status":"active"}),
        );
        append_obj(
            &mut journal,
            "decision",
            serde_json::json!({"id":"d1","text":"Use W","origin":"user","why":"new why","status":"revoked"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let d = &state.decisions["d1"];
        assert_eq!(d.text, "Use W");
        assert_eq!(d.why, "new why");
        assert_eq!(d.status, "revoked");
        assert_eq!(d.origin, "user");
        assert_eq!(d.ev, 1, "restate must not move the creation anchor");
    }

    #[test]
    fn decision_model_same_rank_updates_text_not_ev_and_empty_fields_do_not_erase() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "decision",
            serde_json::json!({"id":"d2","text":"Same","origin":"model","why":"keep","status":"active"}),
        );
        append_obj(
            &mut journal,
            "decision",
            serde_json::json!({"id":"d2","text":"Same restated","origin":"model","why":"","status":""}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let d = &state.decisions["d2"];
        assert_eq!(d.text, "Same restated");
        assert_eq!(d.why, "keep", "empty why must not erase");
        assert_eq!(d.status, "active", "empty status must not erase");
        assert_eq!(d.ev, 1);
    }

    #[test]
    fn norm_text_keeps_underscore_in_decision_identity() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "decision",
            serde_json::json!({"text":"fix_the bug"}),
        );
        append_obj(
            &mut journal,
            "decision",
            serde_json::json!({"text":"fix the bug"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let mut ids: Vec<&str> = state.decisions.keys().map(|s| s.as_str()).collect();
        ids.sort();
        // Underscore is a word char: the two texts stay DISTINCT (oracle ids).
        assert_eq!(ids, vec!["d6796f0f4", "da58947a1"]);
    }

    #[test]
    fn one_line_caps_by_characters_not_bytes() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        let long = "α".repeat(300);
        append_obj(
            &mut journal,
            "decision",
            serde_json::json!({"id":"cap","text":long}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let text = &state.decisions["cap"].text;
        assert_eq!(text.chars().count(), 240);
        assert!(text.ends_with('…'));
        assert!(text.ends_with("αα…"));
    }

    #[test]
    fn one_line_coerces_non_string_scalars_like_python() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(&mut journal, "decision", serde_json::json!({"text":42}));
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let d = state
            .decisions
            .values()
            .next()
            .expect("int text must create a decision");
        assert_eq!(d.text, "42");
        assert_eq!(d.id, "d92cfceb3");
    }

    #[test]
    fn one_line_falsy_and_array_text_fold_empty_documented_boundary() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        for shape in [
            serde_json::json!(null),
            serde_json::json!(0),
            serde_json::json!(false),
            serde_json::json!(""),
            serde_json::json!([1, 2]),
        ] {
            append_obj(&mut journal, "decision", serde_json::json!({"text":shape}));
        }
        let state = TaskProjection::reduce(journal.events()).unwrap();
        // Falsy scalars fold empty; array/object is the documented journal-contract
        // boundary (Python would repr, the native fold does not guess).
        assert!(state.decisions.is_empty());
    }

    #[test]
    fn one_line_splits_python_information_separators() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "decision",
            serde_json::json!({"id":"sep","text":"a\u{1c}b\u{1e}c"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.decisions["sep"].text, "a b c");
    }

    #[test]
    fn idless_hypotheses_get_unique_sequential_ids() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"statement":"first"}),
        );
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"statement":"second"}),
        );
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"id":"h9","statement":"explicit"}),
        );
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"statement":"third"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        // The counter is independent of explicit ids: h1,h2,h9,h3 (no literal-"h" collision).
        assert_eq!(state.hypotheses["h1"].statement, "first");
        assert_eq!(state.hypotheses["h2"].statement, "second");
        assert_eq!(state.hypotheses["h9"].statement, "explicit");
        assert_eq!(state.hypotheses["h3"].statement, "third");
        assert_eq!(state.hypotheses.len(), 4);
    }

    #[test]
    fn hypothesis_restate_keeps_creation_ev_and_falsy_fields() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"id":"h1","statement":"orig","status":"open","predicts":"p","goal_id":"t1"}),
        );
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"id":"h1","statement":"","status":"","predicts":"","goal_id":"","settled_by":""}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let h = &state.hypotheses["h1"];
        assert_eq!(h.statement, "orig");
        assert_eq!(h.status, "open");
        assert_eq!(h.predicts, "p");
        assert_eq!(h.goal_id, "t1");
        assert_eq!(h.ev, 1, "restate must not move the creation anchor");
    }

    #[test]
    fn hypothesis_creation_attempts_keep_dupes_and_coerce_restate_union_dedups() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"id":"h1","statement":"s","attempts":["a1","a1",7]}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        // Creation: NO dedup, non-strings coerced (7 -> "7").
        assert_eq!(state.hypotheses["h1"].attempts, vec!["a1", "a1", "7"]);
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"id":"h1","attempts":["a1","a2"]}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        // Restate: order-preserving dedup union over old+new (dict.fromkeys).
        assert_eq!(state.hypotheses["h1"].attempts, vec!["a1", "7", "a2"]);
    }

    #[test]
    fn decision_wseq_honored_from_payload_and_protected_restate_still_bumps() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "decision",
            serde_json::json!({"id":"d1","text":"A","origin":"fold","wseq":42}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.decisions["d1"].wseq, 42);
        assert_eq!(state.wseq, 0, "payload wseq adopted without a global bump");
        append_obj(
            &mut journal,
            "decision",
            serde_json::json!({"id":"d1","text":"B","origin":"model"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.decisions["d1"].text, "A", "rank-protected restate");
        assert_eq!(
            state.decisions["d1"].wseq, 1,
            "protected restate still bumps"
        );
        assert_eq!(state.wseq, 1);
    }

    #[test]
    fn hypothesis_restate_honors_payload_wseq_without_global_bump() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"id":"h1","statement":"orig"}),
        );
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"id":"h1","status":"testing","wseq":99}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let h = &state.hypotheses["h1"];
        assert_eq!(h.wseq, 99);
        assert_eq!(h.status, "testing");
        assert_eq!(h.ev, 1);
        assert_eq!(state.wseq, 1, "global not bumped when payload wseq present");
    }

    #[test]
    fn note_wseq_bumps_on_creation_only_and_ignores_payload_wseq() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "note",
            serde_json::json!({"items":[{"id":1,"text":"first","wseq":77}]}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(
            state.notes["1"].wseq, 1,
            "note create always bumps, ignores payload"
        );
        assert_eq!(state.wseq, 1);
        append_obj(
            &mut journal,
            "note",
            serde_json::json!({"items":[{"id":1,"text":"updated"}]}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.notes["1"].wseq, 1, "note update preserves wseq");
        assert_eq!(state.notes["1"].text, "updated");
        assert_eq!(state.notes["1"].ev, 2);
        assert_eq!(state.wseq, 1);
    }

    #[test]
    fn scoped_wseq_counter_matches_python_for_record_mutating_kinds() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "task",
            serde_json::json!({"op":"upsert","items":[{"id":"t1","text":"goal","status":"active"}]}),
        );
        append_obj(
            &mut journal,
            "note",
            serde_json::json!({"items":[{"id":1,"text":"fact"}]}),
        );
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"statement":"claim"}),
        );
        append_obj(
            &mut journal,
            "decision",
            serde_json::json!({"text":"choice"}),
        );
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"id":"h1","status":"testing"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.wseq, 5);
        assert_eq!(state.tasks["t1"].created_wseq, 1);
        assert_eq!(state.notes["1"].wseq, 2);
        assert_eq!(state.hypotheses["h1"].wseq, 5);
        assert_eq!(state.decisions.values().next().unwrap().wseq, 4);
    }

    #[test]
    fn hypothesis_predicts_caps_160_on_create_240_on_update_oracle_quirk() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        let long = "p".repeat(300);
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"id":"h1","statement":"s","predicts":long}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(
            state.hypotheses["h1"].predicts.chars().count(),
            160,
            "create cap 160"
        );
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"id":"h1","predicts":long}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        // Oracle quirk reproduced + flagged: the update path caps at 240.
        assert_eq!(
            state.hypotheses["h1"].predicts.chars().count(),
            240,
            "update cap 240"
        );
    }

    #[test]
    fn hypothesis_id_trimmed_and_note_id_shapes_coerced() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"id":"  h5  ","statement":"trimmed"}),
        );
        append_obj(
            &mut journal,
            "note",
            serde_json::json!({"items":[{"id":"3","text":"string id"},{"id":4.9,"text":"float id"}]}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert!(state.hypotheses.contains_key("h5"));
        assert_eq!(state.notes["3"].text, "string id");
        assert_eq!(
            state.notes["4"].text, "float id",
            "4.9 truncates toward zero to 4"
        );
    }

    #[test]
    fn cache_roundtrip_carries_next_hypothesis_and_wseq_then_tail_continues_ids() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"statement":"one"}),
        );
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"statement":"two"}),
        );
        append_obj(
            &mut journal,
            "decision",
            serde_json::json!({"id":"d1","text":"choice","origin":"fold"}),
        );
        let prefix = journal.events().to_vec();
        let prefix_projection = TaskProjection::reduce(&prefix).unwrap();
        assert_eq!(prefix_projection.next_hypothesis, 2);
        let cache = root.path().join("ws-cache.sqlite3");
        let identity = WorkStateCacheIdentity {
            source_journal_sha256: native_event_prefix_sha256(&prefix).unwrap(),
            event_count: prefix.len() as u64,
            branch_token: "branch".into(),
        };
        rebuild_workstate_cache(&cache, &prefix_projection, &identity).unwrap();
        let loaded = load_current_workstate_cache(&cache, &identity)
            .unwrap()
            .expect("current cache must load");
        assert_eq!(loaded, prefix_projection);
        assert_eq!(loaded.next_hypothesis, 2);
        assert_eq!(
            loaded.decisions["d1"].wseq,
            prefix_projection.decisions["d1"].wseq
        );
        // An id-less hypothesis appended after the cached prefix must continue
        // h-numbering from the persisted counter (h3), not restart at h1.
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"statement":"three"}),
        );
        let full = TaskProjection::reduce(journal.events()).unwrap();
        let recovery = rehydrate_workstate_projection(&cache, &identity, journal.events()).unwrap();
        assert_eq!(
            recovery.source,
            WorkStateProjectionSource::CacheTail {
                from_event: prefix.len() as u64
            }
        );
        assert_eq!(recovery.projection, full);
        assert!(recovery.projection.hypotheses.contains_key("h3"));
        assert_eq!(recovery.projection.next_hypothesis, 3);
    }

    #[test]
    fn pre_v4_cache_missing_next_hypothesis_is_refused_and_replayed() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"statement":"durable"}),
        );
        let projection = TaskProjection::reduce(journal.events()).unwrap();
        let cache = root.path().join("ws-old-cache.sqlite3");
        let identity = WorkStateCacheIdentity {
            source_journal_sha256: "fixture-source".into(),
            event_count: journal.events().len() as u64,
            branch_token: "fixture-branch".into(),
        };
        rebuild_workstate_cache(&cache, &projection, &identity).unwrap();
        // Simulate a cache written before the counter existed: its meta lacks the
        // new key. The strict loader must refuse it (never guess a default into
        // truth) and rehydration must fall back to a full journal fold.
        rusqlite::Connection::open(&cache)
            .unwrap()
            .execute("DELETE FROM meta WHERE key='next_hypothesis'", [])
            .unwrap();
        assert!(load_current_workstate_cache(&cache, &identity).is_err());
        let recovery = rehydrate_workstate_projection(&cache, &identity, journal.events()).unwrap();
        assert_eq!(recovery.source, WorkStateProjectionSource::JournalReplay);
        assert_eq!(recovery.projection, projection);
        assert_eq!(recovery.projection.next_hypothesis, 1);
    }

    // ---- REVIEW-SYN-07-S1 F2/F1 parity regressions (RED -> GREEN) ----

    #[test]
    fn task_verified_blocked_by_use_raw_str_cut_not_one_line() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        let long = "v".repeat(100);
        append_obj(
            &mut journal,
            "task",
            serde_json::json!({"op":"upsert","items":[{"id":"t1","text":"goal","verified":"hello   world","blocked_by":"x  y","done_when":"a   b"}]}),
        );
        append_obj(
            &mut journal,
            "task",
            serde_json::json!({"op":"upsert","items":[{"id":"t2","text":"g","verified":long.as_str(),"blocked_by":long.as_str()}]}),
        );
        append_obj(
            &mut journal,
            "task",
            serde_json::json!({"op":"upsert","items":[{"id":"t3","text":"g","verified":0,"blocked_by":false}]}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        // F2: raw str(v)[:80] — internal whitespace preserved, no ellipsis.
        assert_eq!(state.tasks["t1"].verified, "hello   world");
        assert_eq!(state.tasks["t1"].blocked_by, "x  y");
        // Control: done_when genuinely uses one_line (whitespace collapsed).
        assert_eq!(state.tasks["t1"].done_when, "a b");
        // >80 chars: raw character cut to 80, NO ellipsis.
        assert_eq!(state.tasks["t2"].verified, "v".repeat(80));
        assert_eq!(state.tasks["t2"].blocked_by, "v".repeat(80));
        assert!(!state.tasks["t2"].verified.ends_with('…'));
        // Falsy scalars coerce via plain str(v): 0 -> "0", false -> "False".
        assert_eq!(state.tasks["t3"].verified, "0");
        assert_eq!(state.tasks["t3"].blocked_by, "False");
    }

    #[test]
    fn legacy_todo_verified_blocked_by_precoerce_falsy_but_raw_cut() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        let long = "v".repeat(100);
        append_obj(
            &mut journal,
            "todo",
            serde_json::json!({"items":[{"id":"t1","text":"g","verified":0,"blocked_by":false}]}),
        );
        append_obj(
            &mut journal,
            "todo",
            serde_json::json!({"items":[{"id":"t2","text":"g","verified":"hello   world","blocked_by":"x  y"}]}),
        );
        append_obj(
            &mut journal,
            "todo",
            serde_json::json!({"items":[{"id":"t3","text":"g","verified":long.as_str()}]}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        // Legacy pre-coerces str(v or ""): falsy scalars fold "" (unlike typed).
        assert_eq!(state.tasks["t1"].verified, "");
        assert_eq!(state.tasks["t1"].blocked_by, "");
        // But the cut is still raw str[:80]: whitespace preserved, no ellipsis.
        assert_eq!(state.tasks["t2"].verified, "hello   world");
        assert_eq!(state.tasks["t2"].blocked_by, "x  y");
        assert_eq!(state.tasks["t3"].verified, "v".repeat(80));
        assert!(!state.tasks["t3"].verified.ends_with('…'));
    }

    #[test]
    fn hypothesis_attempts_coerce_falsy_items_via_plain_str() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"id":"h1","statement":"s","attempts":[0,null,false]}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        // F1: plain str(a) — falsy items render "0"/"None"/"False", not "".
        assert_eq!(state.hypotheses["h1"].attempts, vec!["0", "None", "False"]);
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"id":"h2","statement":"s","attempts":["a1",0,null,false,7,""]}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(
            state.hypotheses["h2"].attempts,
            vec!["a1", "0", "None", "False", "7", ""]
        );
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"id":"h2","attempts":[0,null,false,"a2"]}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        // Restate union dedups over old+new (dict.fromkeys), preserving order.
        assert_eq!(
            state.hypotheses["h2"].attempts,
            vec!["a1", "0", "None", "False", "7", "", "a2"]
        );
    }

    // ---- F3-F6 intentional out-of-contract boundaries (pin CURRENT native
    // behavior; NOT oracle parity — the emitter never stamps these shapes) ----

    #[test]
    fn task_status_non_string_keeps_prior_documented_boundary() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "task",
            serde_json::json!({"op":"upsert","items":[{"id":"t1","text":"g","status":"active"}]}),
        );
        append_obj(
            &mut journal,
            "task",
            serde_json::json!({"op":"upsert","items":[{"id":"t1","text":"g","status":0}]}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        // F3 boundary: status is string-only, so a non-string status keeps the
        // prior value. The oracle coerces str(0)="0" -> not a TASK_STATUS ->
        // "pending". The emitter stamps string statuses.
        assert_eq!(state.tasks["t1"].status, "active");
    }

    #[test]
    fn task_parent_id_falsy_non_string_folds_empty_documented_boundary() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "task",
            serde_json::json!({"op":"upsert","items":[{"id":"t1","text":"g","parent_id":0}]}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        // F4 boundary: parent_id uses str(v or ""), so falsy 0 folds "". The
        // oracle uses str(0)="0". The emitter stamps string ids.
        assert_eq!(state.tasks["t1"].parent_id, "");
    }

    #[test]
    fn note_id_bool_and_underscore_string_skipped_documented_boundary() {
        let root = tempdir().unwrap();
        let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
        append_obj(
            &mut journal,
            "note",
            serde_json::json!({"items":[{"id":true,"text":"bool true"},{"id":false,"text":"bool false"},{"id":"1_0","text":"underscore"},{"id":7,"text":"valid int"}]}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        // F5 boundary: bool ids and underscore numeric strings are skipped. The
        // oracle coerces int(True)=1 / int(False)=0 / int("1_0")=10. The emitter
        // stamps plain int ids, so only the valid int id survives here.
        assert_eq!(state.notes.len(), 1);
        assert_eq!(state.notes["7"].text, "valid int");
    }

    #[test]
    fn honor_wseq_non_int_shapes_fall_back_to_bump_documented_boundary() {
        for payload in [
            serde_json::json!(-5),
            serde_json::json!(3.7),
            serde_json::json!("5"),
            serde_json::json!(true),
        ] {
            let root = tempdir().unwrap();
            let mut journal = NativeJournal::create_session(root.path(), "s", Map::new()).unwrap();
            append_obj(
                &mut journal,
                "decision",
                serde_json::json!({"id":"d1","text":"A","wseq":payload}),
            );
            let state = TaskProjection::reduce(journal.events()).unwrap();
            // F6 boundary: negative/float/string/bool wseq fall back to a global
            // bump (record wseq=1, global=1). The oracle int()-coerces and adopts
            // -5/3/5/1 without bumping. The emitter stamps nonnegative ints.
            assert_eq!(state.decisions["d1"].wseq, 1);
            assert_eq!(state.wseq, 1);
        }
    }

    // ---- SYN-07 MW-05/MW-06: attempt ledger fold parity -------------------
    // Expected values pinned against the frozen Python oracle via
    // WorkState.reduce (evidence: cognitive-mw0506/oracle-battery-out.json).
    // The meta event at seq 0 carries the session cwd; journal rows start at 1.

    fn mw_journal(root: &Path) -> NativeJournal {
        NativeJournal::create_session(
            root,
            "s",
            serde_json::json!({"cwd": "/fixture/project"})
                .as_object()
                .unwrap()
                .clone(),
        )
        .unwrap()
    }

    #[test]
    fn receipt_without_intent_derives_attempt_and_held_row() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"read","status":"succeeded","path":"/fixture/project/a.txt","coverage":"held 1-1 of 5","text":"/fixture/project/a.txt  (5 lines, showing 1-1)\n    1\talpha"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let att = &state.attempts["a1"];
        assert_eq!(att.tool, "read");
        assert_eq!(att.call_id, "");
        assert_eq!(att.verdict, "worked");
        assert_eq!(att.evs, vec![1]);
        assert_eq!(att.tries, 1);
        assert_eq!(att.requests, 1);
        assert_eq!(att.evidence, "ev:1");
        assert_eq!(att.first_ev, 1);
        assert_eq!(att.last_ev, 1);
        assert_eq!(att.wseq, 1);
        let held = &state.held["/fixture/project/a.txt"];
        assert_eq!(held.role, "read");
        assert_eq!(held.ranges, vec![[1, 1]]);
        assert_eq!(held.total_lines, 5);
        assert_eq!(held.first_ev, 1);
        assert_eq!(held.last_ev, 1);
        assert!(!held.stale);
        // attempt creation bump + record_held bump; read is goalless-exempt.
        assert_eq!(state.wseq, 2);
        assert_eq!(state.goalless_streak, 0);
    }

    #[test]
    fn gate_refused_receipt_without_identity_creates_nothing() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"exec","status":"denied","text":"denied by gate"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert!(state.attempts.is_empty());
        assert!(state.held.is_empty());
        assert_eq!(state.wseq, 0);
        assert_eq!(state.goalless_streak, 0);
    }

    #[test]
    fn receipt_derived_exec_row_from_cmd_counts_goalless() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"exec","status":"failed","exit_code":1,"cmd":"pytest tests/test_x.py","text":"1 failed"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let att = &state.attempts["a1"];
        assert_eq!(att.verdict, "failed");
        assert_eq!(att.exit_code, Some(1));
        assert_eq!(att.evs, vec![1]);
        assert_eq!(att.evidence, "ev:1");
        assert_eq!(state.goalless_streak, 1);
    }

    #[test]
    fn empty_call_id_receipt_derives_instead_of_scanning() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"exec","call_id":"c1","arguments":{"cmd":"pytest"}}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"read","call_id":"","status":"succeeded","path":"/fixture/project/c.txt","text":"c.txt (1 lines, showing 1-1)"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        // The oracle resolves receipts ONLY through _call_index: an empty cid
        // derives a fresh row, it never attaches to a row whose call_id is "".
        assert_eq!(state.attempts.len(), 2);
        assert_eq!(state.attempts["a1"].verdict, "open");
        assert!(state.attempts["a1"].evs.is_empty());
        assert_eq!(state.attempts["a2"].verdict, "worked");
        assert_eq!(state.attempts["a2"].evs, vec![2]);
        assert!(state.held.contains_key("/fixture/project/c.txt"));
    }

    #[test]
    fn held_read_coverage_ranges_union_and_first_ev_stable() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"read","status":"succeeded","path":"/fixture/project/a.txt","coverage":"held 1-5 of 20","text":"a.txt (20 lines, showing 1-5)"}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"read","status":"succeeded","path":"/fixture/project/a.txt","coverage":"held 10-15 of 20","text":"a.txt (20 lines, showing 10-15)"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let held = &state.held["/fixture/project/a.txt"];
        assert_eq!(held.ranges, vec![[1, 5], [10, 15]]);
        assert_eq!(held.total_lines, 20);
        assert_eq!(held.first_ev, 1);
        assert_eq!(held.last_ev, 2);
        // Two attempt creations? No: same fp coalesces; two record_held bumps.
        assert_eq!(state.attempts.len(), 1);
        assert_eq!(state.wseq, 3);
    }

    #[test]
    fn held_read_without_coverage_resets_total_oracle_quirk() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"read","status":"succeeded","path":"/fixture/project/a.txt","coverage":"held 1-5 of 20","text":"a.txt (20 lines, showing 1-5)"}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"read","status":"succeeded","path":"/fixture/project/a.txt","coverage":"held 10-15 of 20","text":"a.txt (20 lines, showing 10-15)"}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"read","status":"succeeded","path":"/fixture/project/a.txt","text":"a.txt"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let held = &state.held["/fixture/project/a.txt"];
        // ORACLE QUIRK (reproduced + flagged): record_held REPLACES the row, so
        // a repeat read without coverage resets total_lines to 0 while the
        // range union and first_ev survive (workstate.py:643-655).
        assert_eq!(held.total_lines, 0);
        assert_eq!(held.ranges, vec![[1, 5], [10, 15]]);
        assert_eq!(held.first_ev, 1);
        assert_eq!(held.last_ev, 3);
    }

    #[test]
    fn held_read_constraint_guard_skips_row_but_not_attempt() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"read","status":"succeeded","path":"/fixture/project/a.txt","constraint":"do not edit","text":"a.txt (1 lines, showing 1-1)"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert!(state.held.is_empty());
        assert_eq!(state.attempts.len(), 1);
    }

    #[test]
    fn held_write_upgrades_read_row_then_edit_keeps_fields() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"read","status":"succeeded","path":"/fixture/project/a.txt","coverage":"held 1-1 of 1","text":"a.txt (1 lines, showing 1-1)"}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"write","status":"succeeded","path":"/fixture/project/a.txt","content_ref":"scratch/w1"}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"edit","status":"succeeded","path":"/fixture/project/a.txt"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let held = &state.held["/fixture/project/a.txt"];
        assert_eq!(held.role, "edited");
        assert!(!held.stale);
        assert_eq!(held.first_ev, 1);
        assert_eq!(held.last_ev, 3);
        // The upgrade path moves role/stale/last_ev ONLY: ranges, total and
        // content_ref survive untouched (the write's ref is NOT adopted).
        assert_eq!(held.ranges, vec![[1, 1]]);
        assert_eq!(held.total_lines, 1);
        assert_eq!(held.content_ref, "");
        // read: attempt 1 + held 2; write: attempt 3 + upgrade 4; edit: 5 + 6.
        assert_eq!(state.wseq, 6);
    }

    #[test]
    fn held_write_new_row_then_edit_and_map_exec_scratch_roles() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"write","status":"succeeded","path":"/fixture/project/new.txt","content_ref":"scratch/w2"}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"edit","status":"succeeded","path":"/fixture/project/new.txt"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let held = &state.held["/fixture/project/new.txt"];
        assert_eq!(held.role, "edited");
        assert_eq!(held.content_ref, "scratch/w2");
        assert_eq!(held.first_ev, 1);
        assert_eq!(held.last_ev, 2);

        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"map","call_id":"m1","arguments":{"path":"/fixture/project/src","action":"outline"}}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"map","call_id":"m1","status":"succeeded","arguments":{"path":"/fixture/project/src","action":"outline"}}),
        );
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"exec","call_id":"e1","arguments":{"cmd":"run"}}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"exec","call_id":"e1","status":"succeeded","path":"/fixture/project/out.log","coverage":"held 2-4 of 9","content_ref":"scratch/e1"}),
        );
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"py","call_id":"p1","arguments":{"code":"print(1)"}}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"py","call_id":"p1","status":"succeeded","content_ref":"scratch/p1.py"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.held["/fixture/project/src"].role, "map");
        let exec_held = &state.held["/fixture/project/out.log"];
        assert_eq!(exec_held.role, "exec");
        assert_eq!(exec_held.ranges, vec![[2, 4]]);
        assert_eq!(exec_held.total_lines, 9);
        assert_eq!(exec_held.content_ref, "scratch/e1");
        let scratch = &state.held["/fixture/project/scratch/p1.py"];
        assert_eq!(scratch.role, "scratch");
        assert_eq!(scratch.content_ref, "scratch/p1.py");
    }

    #[test]
    fn py_receipt_without_intent_has_no_held_row() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"py","status":"succeeded","content_ref":"scratch/p1.py"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        // No intent and no derivable args: the receipt fold returns before the
        // held grammar runs (workstate.py:699-712).
        assert!(state.held.is_empty());
        assert!(state.attempts.is_empty());
    }

    #[test]
    fn held_relative_path_keys_by_canonical_session_cwd() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"read","status":"succeeded","path":"rel.txt","text":"rel.txt (1 lines, showing 1-1)"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert!(state.held.contains_key("/fixture/project/rel.txt"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_replay_preserves_foreign_file_keys_and_distinct_drives() {
        let cwd = "/archive/dossier été";
        assert_eq!(
            canonical_path(cwd, "./src/../note"),
            "/archive/dossier été/note"
        );
        assert_eq!(canonical_path(cwd, "/other/note"), "/other/note");
        for path in [r"C:\work\note", "D:/work/note", r"\\server\share\note"] {
            assert_eq!(posix_journal_path(cwd, path), None);
        }
        assert_eq!(posix_journal_path(r"C:\work", "note"), None);
        let base = Path::new(r"\\?\C:\work");
        let other = r"\\?\D:\work\note";
        assert_eq!(relative_file_key(base, &base.join("note")), "note");
        assert_eq!(relative_file_key(base, Path::new(other)), other);
    }

    #[cfg(windows)]
    #[test]
    fn windows_held_snapshot_and_receipts_keep_one_key_across_creation_and_cache_tail() {
        let home = tempdir().unwrap();
        let cwd = home.path().join("dossier été");
        std::fs::create_dir(&cwd).unwrap();
        let file = cwd.join("note.txt");
        let mut journal = NativeJournal::create_session(
            home.path(),
            "s",
            serde_json::json!({"cwd": cwd}).as_object().unwrap().clone(),
        )
        .unwrap();
        append_obj(
            &mut journal,
            "held",
            serde_json::json!({"entries":[{"path":file,"role":"read","ranges":[[1,2]],"first_ev":1}]}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"read","status":"succeeded","path":"note.txt","coverage":"held 3-4 of 8"}),
        );
        let prefix = TaskProjection::reduce(journal.events()).unwrap();
        let cache = home.path().join("work.sqlite3");
        let identity = WorkStateCacheIdentity {
            source_journal_sha256: native_event_prefix_sha256(journal.events()).unwrap(),
            event_count: prefix.watermark,
            branch_token: "branch".into(),
        };
        rebuild_workstate_cache(&cache, &prefix, &identity).unwrap();
        std::fs::write(&file, "materialized after the cached prefix").unwrap();
        let key = file.canonicalize().unwrap().to_string_lossy().into_owned();
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"read","status":"succeeded","path":key,"coverage":"held 5-6 of 8"}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"edit","status":"succeeded","path":file}),
        );
        let replay = TaskProjection::reduce(journal.events()).unwrap();
        let tail = rehydrate_workstate_projection(&cache, &identity, journal.events()).unwrap();
        assert_eq!(
            tail.source,
            WorkStateProjectionSource::CacheTail { from_event: 3 }
        );
        assert_eq!(tail.projection.held, replay.held);
        assert_eq!(tail.projection.fp_index, replay.fp_index);
        assert_eq!(replay.attempts.len(), 2);
        assert_eq!(replay.attempts["a1"].target, "note.txt (head)");
        assert_eq!(replay.attempts["a1"].evs, vec![2, 3]);
        assert_eq!(replay.held.len(), 1);
        let row = &replay.held[&key];
        assert_eq!(row.path, key);
        assert_eq!(row.role, "edited");
        assert_eq!(row.ranges, vec![[1, 2], [3, 4], [5, 6]]);
        assert_eq!((row.first_ev, row.last_ev, row.total_lines), (1, 4, 8));
    }

    #[test]
    fn held_total_comes_only_from_of_n_not_the_lines_header() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"read","status":"succeeded","path":"/fixture/project/a.txt","text":"a.txt (120 lines, showing 1-10)\n    1\tx"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        // The old native "(N lines," heuristic invented 120; the oracle reads
        // `of N` off the first line only, and there is none here.
        assert_eq!(state.held["/fixture/project/a.txt"].total_lines, 0);
    }

    #[test]
    fn failed_status_receipt_skips_held_but_folds_attempt() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"read","status":"failed","path":"/fixture/project/a.txt","text":"error: missing"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert!(state.held.is_empty());
        assert_eq!(state.attempts["a1"].verdict, "failed");
        assert_eq!(state.attempts["a1"].evs, vec![1]);
    }

    #[test]
    fn verify_promotion_marks_attempt_and_linked_task() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "task",
            serde_json::json!({"op":"upsert","items":[{"id":"t1","text":"goal","status":"active"}]}),
        );
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"exec","call_id":"c1","arguments":{"cmd":"pytest tests/test_x.py"}}),
        );
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"id":"a1","tool":"exec","goal_id":"t1"}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"exec","call_id":"c1","status":"succeeded","text":"3 passed in 0.5s"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let att = &state.attempts["a1"];
        assert!(att.verified);
        assert_eq!(att.evidence, "ev:4 ✓verify");
        assert_eq!(att.wseq, 3);
        let task = &state.tasks["t1"];
        assert_eq!(task.verified, "a:a1");
        assert_eq!(task.evidence, vec!["ev:4", "a:a1"]);
        assert_eq!(task.updated_wseq, 4);
        assert_eq!(state.wseq, 4);
        assert_eq!(state.goalless_streak, 0);
    }

    #[test]
    fn verify_after_link_f13_promotes_on_goal_event() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "task",
            serde_json::json!({"op":"upsert","items":[{"id":"t1","text":"goal","status":"active"}]}),
        );
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"exec","call_id":"c1","arguments":{"cmd":"pytest tests/test_x.py"}}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"exec","call_id":"c1","status":"succeeded","text":"3 passed in 0.5s"}),
        );
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"id":"a1","tool":"exec","goal_id":"t1"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let task = &state.tasks["t1"];
        assert_eq!(task.verified, "a:a1");
        // F-13 evidence anchors at the attempt's last_ev (the receipt), not the
        // link event (workstate.py:976-977).
        assert_eq!(task.evidence, vec!["ev:3", "a:a1"]);
        assert_eq!(task.updated_wseq, 3);
        assert_eq!(state.attempts["a1"].evidence, "ev:3 ✓verify");
        assert_eq!(state.attempts["a1"].wseq, 4);
        assert_eq!(state.wseq, 4);
    }

    #[test]
    fn verify_is_negative_first_exec_only_and_cmd_filtered() {
        for (tool, cmd, text, verified) in [
            (
                "exec",
                "pytest tests/test_x.py",
                "3 passed, 1 failed",
                false,
            ),
            ("exec", "pytest tests/test_x.py", "OK", true),
            ("exec", "pytest tests/test_x.py", "BUILD SUCCESSFUL", true),
            ("exec", "pytest tests/test_x.py", "0 tests ran", false),
            (
                "exec",
                "pytest tests/test_x.py",
                "FAILED tests/x.py::y\n1 passed",
                false,
            ),
            ("exec", "pytest tests/test_x.py", "3 passed, 0 failed", true),
            ("exec", "echo hello", "3 passed", false),
            ("write", "/fixture/project/a.txt", "3 passed", false),
        ] {
            let root = tempdir().unwrap();
            let mut journal = mw_journal(root.path());
            let args = if tool == "exec" {
                serde_json::json!({"cmd": cmd})
            } else {
                serde_json::json!({"path": cmd, "content": "x"})
            };
            append_obj(
                &mut journal,
                "action",
                serde_json::json!({"name":tool,"call_id":"c1","arguments":args}),
            );
            append_obj(
                &mut journal,
                "tool_result",
                serde_json::json!({"name":tool,"call_id":"c1","status":"succeeded","text":text}),
            );
            let state = TaskProjection::reduce(journal.events()).unwrap();
            assert_eq!(
                state.attempts["a1"].verified, verified,
                "{tool}/{cmd}/{text}"
            );
        }
    }

    // C1/C2 (cross-slice review): the workstate verify markers use PYTHON's
    // `\b`/`\s` classes and CPython's `re.I` fold, never Rust's. A combining
    // mark is a Python word char ("3 passed\u{301}" stays a pass), U+00B2 is
    // not ("3 passed\u{b2}" is not a marker), U+001C is Python `\s`
    // ("make\x1ctest" is a test command; "10 of\x1c20" is a total), and
    // U+0130/U+0131 fold onto `i` under CPython re.I ("BUİLD SUCCEEDED").
    /// The workstate receipt path used to keep its OWN copy of the three marker
    /// regexes. A 16,928-case differential against the canonical
    /// `memory::evidence::verification_receipt` found 8 disagreements, all of
    /// the shape `exıt code 0<C0 separator>test result: ok`.
    ///
    /// The local copy pre-normalized U+001C..U+001F to spaces, which let
    /// `\b0 tests?\b` fire across the separator. Python does NOT: the space in
    /// that alternative is literal, so `0\x1ctest` is not a zero-test marker.
    /// Verified against `legacy/python/kern/context.py:296` — Python returns a
    /// PASS for all four separators, exactly as the canonical Rust does.
    ///
    /// So the local copy was the divergent one, and deleting it removed a
    /// divergence rather than introducing one. This test pins the canonical
    /// answer so a future "helpful" normalization cannot silently restore the
    /// over-firing behaviour.
    #[test]
    fn a_c0_separator_does_not_turn_a_zero_test_marker_into_a_failure() {
        for separator in ['\u{1c}', '\u{1d}', '\u{1e}', '\u{1f}'] {
            let text = format!("ex\u{131}t code 0{separator}test result: ok");
            assert!(
                verification_receipt(&text),
                "Python's `0 tests?` alternative has a LITERAL space, so a C0 \
                 separator must not make it fire: {text:?}"
            );
        }
        // The literal-space form IS a zero-test marker, and must stay red.
        assert!(!verification_receipt("ex\u{131}t code 0 test result: ok"));
        assert!(!verification_receipt("0 tests"));
        assert!(!verification_receipt("0 test"));
    }

    #[test]
    fn verify_markers_use_python_unicode_classes_and_case_folding() {
        // (c) Python word class on the receipt text.
        assert!(verification_receipt("3 passed\u{301}"));
        assert!(!verification_receipt("3 passed\u{b2}"));
        assert!(!verification_receipt("FAILED\u{301} x\n3 passed"));
        // (c2) CPython re.I folds U+0130/U+0131 onto i/I: the context
        // `_VERIFY_PASS` alternatives that carry an `i` match the Turkish
        // forms ("BUİLD SUCCESSFUL", "exıt code 0") — while the workstate
        // `_VERIFY_PASS_RE` shape "BUİLD SUCCEEDED" is NOT a
        // `verification_receipt` pass (it has no `SUCCESS`/`BUILD SUCCESSFUL`
        // alternative); that arm lives in the consolidation test.
        assert!(
            verification_receipt("BU\u{130}LD SUCCESSFUL"),
            "BUİLD SUCCESSFUL is _VERIFY_PASS under CPython re.I"
        );
        assert!(
            verification_receipt("ex\u{131}t code 0"),
            "exıt code 0 is _VERIFY_PASS under CPython re.I"
        );
        assert!(!verification_receipt("BU\u{130}LD SUCCEEDED"));
        // (d) U+001C is Python `\s`: make\x1ctest is a verification command.
        assert!(verify_rx_cmd().is_match("make\u{1c}test"));
        assert!(is_verify("exec", "make\u{1c}test", "3 passed"));
        // (e) `_TOTAL_RE`/`_RANGE_RE` are also Python-`\s`: "10 of\x1c20".
        let total = total_re()
            .captures("10 of\u{1c}20")
            .and_then(|caps| caps.get(1))
            .map(|m| m.as_str())
            .expect("of\\x1c20 must carry a total");
        assert_eq!(total, "20");
        assert!(
            range_re().is_match("10\u{1c}-\u{1c}20"),
            "the range separator accepts U+001C"
        );
    }

    #[test]
    fn held_snapshot_preserves_entry_ranges_and_ev_provenance() {
        // Oracle _held_from_json/_fold_held_snapshot keep the entry's ranges and
        // last_ev, and default first_ev to 0 (not the event seq). The fold must
        // not wipe ranges or overwrite provenance with the snapshot event seq.
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "held",
            serde_json::json!({"entries":[{"path":"f.py","role":"read","ranges":[[1,40]],"total_lines":100,"last_ev":3}]}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let held = state.held.values().next().expect("held row");
        assert_eq!(held.ranges, vec![[1u64, 40]]);
        assert_eq!(held.last_ev, 3);
        assert_eq!(held.first_ev, 0);
        assert_eq!(held.total_lines, 100);
    }

    #[test]
    fn nameless_receipt_with_known_call_id_folds_via_call_index() {
        // Oracle _fold_result resolves through _call_index regardless of name
        // (workstate.py:697); only DERIVATION is gated on name. A legacy/crash-gap
        // receipt may omit name but carry a known call_id — its failure must fold.
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"exec","call_id":"c1","arguments":{"cmd":"pytest"}}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"call_id":"c1","status":"failed","exit_code":1}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.attempts["a1"].verdict, "failed");
        assert_eq!(state.attempts["a1"].exit_code, Some(1));
        assert_eq!(state.attempts["a1"].evs, vec![2]);
        assert_eq!(state.goalless_streak, 1);
    }

    #[test]
    fn verify_promotion_treats_information_separators_as_whitespace() {
        // Python re \s and str.split() treat U+001C..U+001F as whitespace; the
        // verify regexes and exec-target normalization must match the oracle.
        for (cmd, text) in [
            ("pytest", "3\u{1c}passed"),
            ("make\u{1c}test", "OK"),
            ("pytest", "exit\u{1c}0"),
        ] {
            let root = tempdir().unwrap();
            let mut journal = mw_journal(root.path());
            append_obj(
                &mut journal,
                "action",
                serde_json::json!({"name":"exec","call_id":"c1","arguments":{"cmd":cmd}}),
            );
            append_obj(
                &mut journal,
                "tool_result",
                serde_json::json!({"name":"exec","call_id":"c1","status":"succeeded","text":text}),
            );
            let state = TaskProjection::reduce(journal.events()).unwrap();
            assert!(state.attempts["a1"].verified, "{cmd}/{text}");
            assert_eq!(state.goalless_streak, 0, "{cmd}/{text}");
        }
    }

    #[test]
    fn mcp_fingerprint_does_not_coalesce_distinct_large_experiments() {
        // Oracle fingerprint.py hashes the FULL mcp blob; only the other class
        // coarsens to 2000 chars. Two large MCP calls differing past char 2000
        // must stay two rows (a failed experiment must not be erased).
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        let long_a = format!("{}AAA", "X".repeat(2100));
        let long_b = format!("{}BBB", "X".repeat(2100));
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"srv__tool","call_id":"c1","arguments":{"content":long_a}}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"srv__tool","call_id":"c1","status":"failed"}),
        );
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"srv__tool","call_id":"c2","arguments":{"content":long_b}}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"srv__tool","call_id":"c2","status":"succeeded"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(
            state.attempts.len(),
            2,
            "distinct large MCP calls must not coalesce"
        );
        assert_eq!(state.attempts["a1"].verdict, "failed");
        assert_eq!(state.attempts["a2"].verdict, "worked");
    }

    #[test]
    fn held_coverage_parses_unicode_decimal_digits() {
        // Python int() accepts Unicode Nd digits; localized coverage must replay
        // with the same ranges/totals (Arabic-Indic 1-5, fullwidth total 123).
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"read","call_id":"c1","arguments":{"path":"f.py"}}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"read","call_id":"c1","status":"succeeded","path":"f.py","coverage":"\u{661}-\u{665} of 100","text":"body"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let held = state.held.values().next().expect("held row");
        assert_eq!(held.ranges, vec![[1u64, 5]]);
        // Fullwidth digits in the read total ("of １２３").
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"read","call_id":"c1","arguments":{"path":"g.py"}}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"read","call_id":"c1","status":"succeeded","path":"g.py","text":"of \u{ff11}\u{ff12}\u{ff13}"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let held = state.held.values().next().expect("held row");
        assert_eq!(held.total_lines, 123);
    }

    #[test]
    fn task_id_strips_python_information_separators() {
        // fold_typed must use python_strip (like hypothesis/decision ids), not
        // str::trim, so a model-supplied id wrapped in U+001C folds to the same
        // task key the oracle produces (goal-link identity / wseq parity).
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "task",
            serde_json::json!({"op":"upsert","items":[{"id":"\u{1c}t1\u{1c}","text":"goal"}]}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert!(
            state.tasks.contains_key("t1"),
            "id must strip to t1: {:?}",
            state.tasks.keys()
        );
    }

    #[test]
    fn out_of_contract_scalar_coercions_are_not_applied() {
        // F7 (documented intentional boundary): the emitter never stamps these
        // shapes; the native fold requires canonical types rather than
        // reproducing the oracle's int()/str()/bool() coercions. A bool
        // exit_code is ignored (oracle stores int(True)=1, workstate.py:717).
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"exec","call_id":"c1","arguments":{"cmd":"pytest"}}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"exec","call_id":"c1","status":"failed","exit_code":true}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(
            state.attempts["a1"].exit_code, None,
            "bool exit_code is not coerced (F7)"
        );
        assert_eq!(state.attempts["a1"].verdict, "failed");
    }

    #[test]
    fn verify_does_not_rebump_an_already_verified_task() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "task",
            serde_json::json!({"op":"upsert","items":[{"id":"t1","text":"goal","verified":"a:a0"}]}),
        );
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"exec","call_id":"c1","arguments":{"cmd":"pytest"}}),
        );
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"id":"a1","tool":"exec","goal_id":"t1"}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"exec","call_id":"c1","status":"succeeded","text":"2 passed"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert!(state.attempts["a1"].verified);
        assert_eq!(state.tasks["t1"].verified, "a:a0");
        assert!(state.tasks["t1"].evidence.is_empty());
        assert_eq!(state.tasks["t1"].updated_wseq, 1);
        assert_eq!(state.wseq, 3);
    }

    #[test]
    fn goalless_streak_counts_until_an_effect_resets_it() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        let seq = [
            serde_json::json!({"kind":"action","name":"exec","call_id":"e1","arguments":{"cmd":"observe one"}}),
            serde_json::json!({"kind":"tool_result","name":"exec","call_id":"e1","status":"succeeded","text":"ok"}),
            serde_json::json!({"kind":"action","name":"exec","call_id":"e2","arguments":{"cmd":"observe two"}}),
            serde_json::json!({"kind":"tool_result","name":"exec","call_id":"e2","status":"succeeded","text":"ok"}),
            serde_json::json!({"kind":"action","name":"write","call_id":"w1","arguments":{"path":"/fixture/project/a.txt","content":"x"}}),
            serde_json::json!({"kind":"tool_result","name":"write","call_id":"w1","status":"succeeded","text":"wrote"}),
            serde_json::json!({"kind":"action","name":"read","call_id":"r1","arguments":{"path":"/fixture/project/a.txt"}}),
            serde_json::json!({"kind":"tool_result","name":"read","call_id":"r1","status":"succeeded","text":"a.txt (1 lines, showing 1-1)"}),
            serde_json::json!({"kind":"action","name":"srv__op","call_id":"m1","arguments":{"q":"x"}}),
            serde_json::json!({"kind":"tool_result","name":"srv__op","call_id":"m1","status":"succeeded","text":"ok"}),
        ];
        let mut expected = Vec::new();
        for value in &seq {
            let kind = value["kind"].as_str().unwrap();
            let mut payload = value.as_object().unwrap().clone();
            payload.remove("kind");
            append_obj(&mut journal, kind, Value::Object(payload));
            let state = TaskProjection::reduce(journal.events()).unwrap();
            expected.push(state.goalless_streak);
        }
        // Oracle battery mw05_goalless_sequence: exec receipts count, a worked
        // write resets, reads are exempt, mcp counts again.
        assert_eq!(expected, vec![0, 1, 1, 2, 2, 0, 0, 0, 0, 1]);
    }

    #[test]
    fn goalless_hypothesis_link_resets_the_streak() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"id":"h1","statement":"s"}),
        );
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"exec","call_id":"e1","arguments":{"cmd":"observe"}}),
        );
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"id":"a1","tool":"exec","hypothesis_id":"h1"}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"exec","call_id":"e1","status":"succeeded","text":"ok"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.goalless_streak, 0);
    }

    #[test]
    fn blocked_attempt_event_creates_ledger_row_with_verbatim_fp() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"tool":"exec","fp":"deadbeef","blocked":true,"why":"gate refused"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let att = &state.attempts["a1"];
        // Provided fingerprints are adopted VERBATIM — no "sha1:" prefix.
        assert_eq!(att.fp, "deadbeef");
        assert_eq!(att.fp_class, "other");
        assert_eq!(att.target, "exec");
        assert_eq!(att.blocks, 1);
        assert_eq!(att.tries, 1);
        assert_eq!(att.verdict, "open");
        assert_eq!(att.why, "gate refused");
        assert_eq!(att.requests, 0);
        assert_eq!(att.first_ev, 1);
        assert_eq!(att.last_ev, 1);
        assert_eq!(att.wseq, 2);
        assert_eq!(state.wseq, 2);
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"tool":"exec","fp":"deadbeef","blocked":true}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.attempts.len(), 1);
        let att = &state.attempts["a1"];
        assert_eq!(att.blocks, 2);
        assert_eq!(att.tries, 2);
        assert_eq!(att.why, "gate refused");
        assert_eq!(att.wseq, 3);
        assert_eq!(state.wseq, 3);
    }

    #[test]
    fn attempt_event_resolves_by_id_call_id_then_fp() {
        // call_id resolution
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"exec","call_id":"c1","arguments":{"cmd":"pytest"}}),
        );
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"tool":"exec","call_id":"c1","verdict":"failed","why":"red suite"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.attempts.len(), 1);
        assert_eq!(state.attempts["a1"].verdict, "failed");
        assert_eq!(state.attempts["a1"].why, "red suite");
        assert_eq!(state.attempts["a1"].last_ev, 2);
        assert_eq!(state.attempts["a1"].wseq, 2);

        // fp resolution (native bridge fingerprint for the same args)
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"exec","call_id":"c1","arguments":{"cmd":"pytest"}}),
        );
        let (fp, _, _) = attempt_fingerprint(
            "exec",
            &serde_json::json!({"cmd":"pytest"}),
            "/fixture/project",
            None,
        );
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"tool":"exec","fp":fp,"verdict":"worked","why":"green"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.attempts.len(), 1);
        assert_eq!(state.attempts["a1"].verdict, "worked");
        assert_eq!(state.attempts["a1"].why, "green");

        // explicit id resolution
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"exec","call_id":"c1","arguments":{"cmd":"pytest"}}),
        );
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"id":"a1","tool":"exec","verdict":"inconclusive"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.attempts.len(), 1);
        assert_eq!(state.attempts["a1"].verdict, "inconclusive");
    }

    #[test]
    fn attempt_event_provided_fp_fields_and_raw_caps() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"tool":"exec","fp":"cafe01","fp_class":"exec","target":"custom target","verdict":"failed","exit_code":2,"evidence":"x".repeat(300),"touched":["/fixture/project/a.txt","/fixture/project/b.txt"],"touched_sigs":[[10,20],null],"sigs_src":"live"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let att = &state.attempts["a1"];
        assert_eq!(att.fp, "cafe01");
        assert_eq!(att.fp_class, "exec");
        assert_eq!(att.target, "custom target");
        assert_eq!(att.verdict, "failed");
        assert_eq!(att.exit_code, Some(2));
        // Raw str[:200] character cut — no one_line collapse or ellipsis.
        assert_eq!(att.evidence, "x".repeat(200));
        assert_eq!(
            att.touched,
            vec!["/fixture/project/a.txt", "/fixture/project/b.txt"]
        );
        assert_eq!(att.touched_sigs, vec![Some([10, 20]), None]);
        assert_eq!(att.sigs_src, "live");
        assert_eq!(att.wseq, 2);
    }

    #[test]
    fn attempt_tries_floor_is_not_high_water() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"tool":"exec","fp":"aa01","blocked":true}),
        );
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"tool":"exec","fp":"aa01","tries":10}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.attempts["a1"].tries, 10);
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"tool":"exec","fp":"aa01","tries":2}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        // ORACLE QUIRK (reproduced + flagged): _recount recomputes the derived
        // value on EVERY attempt event, then raises to ev.tries — a later
        // smaller tries SHRINKS the count (workstate.py:992-996).
        assert_eq!(state.attempts["a1"].tries, 2);
        assert_eq!(state.attempts["a1"].blocks, 1);
        // Creation at n=1 of a 3-event batch is outside the tail-live window.
        assert_eq!(state.attempts["a1"].sigs_src, "rehydrated");
        assert_eq!(state.attempts["a1"].wseq, 4);
    }

    #[test]
    fn attempt_touched_cap_24_and_sigs_src_default() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        let touched: Vec<String> = (0..30)
            .map(|i| format!("/fixture/project/f{i}.txt"))
            .collect();
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"tool":"exec","fp":"dd01","touched":touched}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let att = &state.attempts["a1"];
        assert_eq!(att.touched.len(), 24);
        assert_eq!(att.touched[0], "/fixture/project/f0.txt");
        assert_eq!(att.touched[23], "/fixture/project/f23.txt");
        // No touched_sigs payload: sigs stay empty; sigs_src falls back to the
        // creation stamp ("live" — single-event batch is all tail).
        assert!(att.touched_sigs.is_empty());
        assert_eq!(att.sigs_src, "live");
    }

    #[test]
    fn attempt_first_ev_payload_and_wseq_honor() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(&mut journal, "user", serde_json::json!({"text":"pad"}));
        append_obj(&mut journal, "user", serde_json::json!({"text":"pad"}));
        append_obj(&mut journal, "user", serde_json::json!({"text":"pad"}));
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"tool":"exec","fp":"cc01","first_ev":2,"wseq":99}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        let att = &state.attempts["a1"];
        assert_eq!(att.first_ev, 2);
        assert_eq!(att.last_ev, 4);
        assert_eq!(att.wseq, 99);
        // Creation bumped once; the honored payload wseq does NOT bump.
        assert_eq!(state.wseq, 1);
    }

    #[test]
    fn attempt_hypothesis_link_promotes_open_to_testing_only() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"id":"h1","statement":"s"}),
        );
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"tool":"exec","fp":"bb01","hypothesis_id":"h1","verdict":"failed"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.hypotheses["h1"].attempts, vec!["a1"]);
        assert_eq!(state.hypotheses["h1"].status, "testing");
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"tool":"exec","fp":"bb02","hypothesis_id":"h1","verdict":"open"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.hypotheses["h1"].attempts, vec!["a1", "a2"]);
        // Non-destructive: an open verdict never settles or reverts the hyp.
        assert_eq!(state.hypotheses["h1"].status, "testing");
    }

    #[test]
    fn call_index_first_wins_across_duplicate_call_ids() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"exec","call_id":"dup","arguments":{"cmd":"pytest"}}),
        );
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"read","call_id":"dup","arguments":{"path":"/fixture/project/a.txt"}}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"exec","call_id":"dup","status":"succeeded","text":"1 passed"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.attempts.len(), 2);
        // setdefault: the alias stays with the FIRST row; the receipt lands
        // there (and verifies it), while the second row stays open.
        assert_eq!(state.attempts["a1"].verdict, "worked");
        assert!(state.attempts["a1"].verified);
        assert_eq!(state.attempts["a1"].evs, vec![3]);
        assert_eq!(state.attempts["a2"].verdict, "open");
        assert!(state.attempts["a2"].evs.is_empty());
        assert_eq!(state.attempts["a1"].call_id, "dup");
        assert_eq!(state.attempts["a2"].call_id, "dup");
    }

    #[test]
    fn rolled_back_fingerprint_is_not_recoalesced_by_receipt_derivation() {
        // MW-06-RB on the receipt-derived path: the oracle re-coalesces onto
        // the rolled_back row (battery mw06_rb_oracle_recoalesces keeps one
        // row); the native fold deliberately derives a fresh row instead.
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"exec","call_id":"old","arguments":{"cmd":"pytest tests/test_one.py"}}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"exec","call_id":"old","status":"failed","exit_code":1,"text":"failed"}),
        );
        let mut projection = TaskProjection::reduce(journal.events()).unwrap();
        projection.attempts.get_mut("a1").unwrap().verdict = "rolled_back".into();
        let mut retry = serde_json::json!({"name":"exec","status":"succeeded","cmd":"pytest tests/test_one.py","text":"1 passed"});
        let payload = retry.as_object_mut().unwrap();
        projection.fold_result(payload, 3, true);
        assert_eq!(projection.attempts.len(), 2);
        assert_eq!(projection.attempts["a1"].verdict, "rolled_back");
        assert_eq!(projection.attempts["a2"].verdict, "worked");
    }

    #[test]
    fn attempt_sigs_src_follows_the_tail_live_window() {
        // ORACLE QUIRK (reproduced): reduce() folds the last two events of the
        // batch as live (workstate.py:383-388), deciding sig provenance.
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"tool":"exec","fp":"ee01"}),
        );
        append_obj(&mut journal, "user", serde_json::json!({"text":"pad"}));
        append_obj(&mut journal, "user", serde_json::json!({"text":"pad"}));
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.attempts["a1"].sigs_src, "rehydrated");

        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(&mut journal, "user", serde_json::json!({"text":"pad"}));
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"tool":"exec","fp":"ee02"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.attempts["a1"].sigs_src, "live");
    }

    #[test]
    fn live_receipt_restamps_event_provided_touched_sigs() {
        let root = tempdir().unwrap();
        let file = root.path().join("a.txt");
        std::fs::write(&file, "hello").unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"tool":"exec","fp":"gg01","call_id":"c1","touched":[file.to_str().unwrap()]}),
        );
        append_obj(&mut journal, "user", serde_json::json!({"text":"pad"}));
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"exec","call_id":"c1","status":"succeeded","text":"1 passed"}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.attempts.len(), 1);
        let att = &state.attempts["a1"];
        // The receipt is inside the tail-live window and the row carries no
        // sigs yet, so _stamp_sigs stats the event-provided touched path.
        assert_eq!(att.sigs_src, "live");
        assert_eq!(att.touched_sigs.len(), 1);
        let sig = att.touched_sigs[0].expect("real file must stat");
        assert_eq!(sig[0], 5);
        assert!(sig[1] > 0);
    }

    #[test]
    fn mixed_journal_global_wseq_matches_the_oracle_bump_sites() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "task",
            serde_json::json!({"op":"upsert","items":[{"id":"t1","text":"goal"}]}),
        );
        append_obj(
            &mut journal,
            "note",
            serde_json::json!({"items":[{"id":1,"text":"fact"}]}),
        );
        append_obj(
            &mut journal,
            "hypothesis",
            serde_json::json!({"id":"h1","statement":"s"}),
        );
        append_obj(
            &mut journal,
            "decision",
            serde_json::json!({"id":"d1","text":"choice"}),
        );
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"exec","call_id":"c1","arguments":{"cmd":"pytest"}}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"exec","call_id":"c1","status":"failed","exit_code":1,"text":"failed"}),
        );
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"tool":"exec","fp":"ff01","blocked":true}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"read","status":"succeeded","path":"/fixture/project/a.txt","text":"a.txt (1 lines, showing 1-1)"}),
        );
        append_obj(
            &mut journal,
            "held",
            serde_json::json!({"entries":[{"path":"/fixture/project/h.txt","role":"read"}]}),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        // Battery mw06_mixed_wseq: task 1, note 2, hyp 3, decision 4, action
        // creation 5, attempt-event creation 6 + event bump 7, read-receipt
        // creation 8 + record_held 9; held snapshots never bump.
        assert_eq!(state.wseq, 9);
        assert_eq!(state.attempts["a1"].wseq, 5);
        assert_eq!(state.attempts["a2"].wseq, 7);
        assert_eq!(state.attempts["a3"].wseq, 8);
        assert_eq!(state.attempts.len(), 3);
    }

    #[test]
    fn cache_roundtrip_carries_the_ledger_and_tail_continues_numbering() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "action",
            serde_json::json!({"name":"exec","call_id":"c1","arguments":{"cmd":"pytest"}}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"exec","call_id":"c1","status":"failed","exit_code":1,"text":"failed"}),
        );
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"tool":"exec","fp":"beef01","blocked":true,"touched":["/fixture/project/a.txt"],"touched_sigs":[[7,9]],"sigs_src":"live"}),
        );
        let prefix = journal.events().to_vec();
        append_obj(
            &mut journal,
            "attempt",
            serde_json::json!({"tool":"exec","fp":"beef02","blocked":true}),
        );
        append_obj(
            &mut journal,
            "tool_result",
            serde_json::json!({"name":"read","status":"succeeded","path":"/fixture/project/a.txt","coverage":"held 1-2 of 3","text":"a.txt (3 lines, showing 1-2)"}),
        );
        let full = TaskProjection::reduce(journal.events()).unwrap();
        let cache = root.path().join("work.sqlite3");
        let identity = WorkStateCacheIdentity {
            source_journal_sha256: native_event_prefix_sha256(&prefix).unwrap(),
            event_count: prefix.len() as u64,
            branch_token: "branch".into(),
        };
        let cached_prefix = TaskProjection::reduce(&prefix).unwrap();
        rebuild_workstate_cache(&cache, &cached_prefix, &identity).unwrap();
        let loaded = load_current_workstate_cache(&cache, &identity)
            .unwrap()
            .expect("current cache must load");
        assert_eq!(loaded, cached_prefix);
        assert_eq!(loaded.attempts["a2"].touched_sigs, vec![Some([7, 9])]);
        assert_eq!(loaded.attempts["a2"].sigs_src, "live");
        let recovered =
            rehydrate_workstate_projection(&cache, &identity, journal.events()).unwrap();
        assert_eq!(
            recovered.source,
            WorkStateProjectionSource::CacheTail {
                from_event: prefix.len() as u64
            }
        );
        // fp_index/next_attempt/goalless_streak survive the cache so the tail
        // coalesces, numbers and counts exactly like a full replay.
        assert_eq!(recovered.projection.attempts.len(), 4);
        assert_eq!(recovered.projection.goalless_streak, full.goalless_streak);
        assert_eq!(recovered.projection.wseq, full.wseq);
        assert_eq!(recovered.projection.next_attempt, full.next_attempt);
        assert_eq!(recovered.projection.fp_index, full.fp_index);
        assert_eq!(recovered.projection.call_index, full.call_index);
        assert_eq!(recovered.projection.held, full.held);
        // ORACLE QUIRK (reproduced + flagged): sigs_src is NOT cache-boundary
        // stable. The tail-live window is relative to each reduce batch, so a
        // receipt folded as the tail of a cached prefix stamps "live", while
        // the same receipt mid-journal in a full replay stays "rehydrated"
        // (oracle-verified: prefix/tail "live" vs full replay "rehydrated").
        assert_eq!(recovered.projection.attempts["a1"].sigs_src, "live");
        assert_eq!(full.attempts["a1"].sigs_src, "rehydrated");
        for id in ["a1", "a2", "a3", "a4"] {
            let mut tailed = recovered.projection.attempts[id].clone();
            let mut replayed = full.attempts[id].clone();
            tailed.sigs_src = String::new();
            replayed.sigs_src = String::new();
            assert_eq!(tailed, replayed, "attempt {id} beyond sigs_src");
        }
    }

    #[test]
    fn pre_v5_cache_missing_ledger_meta_is_refused_and_replayed() {
        let root = tempdir().unwrap();
        let journal = mw_journal(root.path());
        let projection = TaskProjection::reduce(journal.events()).unwrap();
        let cache = root.path().join("work.sqlite3");
        let identity = WorkStateCacheIdentity {
            source_journal_sha256: native_event_prefix_sha256(journal.events()).unwrap(),
            event_count: journal.events().len() as u64,
            branch_token: "branch".into(),
        };
        for key in ["next_attempt", "goalless_streak", "fp_index"] {
            rebuild_workstate_cache(&cache, &projection, &identity).unwrap();
            let connection = rusqlite::Connection::open(&cache).unwrap();
            connection
                .execute("DELETE FROM meta WHERE key=?1", [key])
                .unwrap();
            drop(connection);
            let before = std::fs::read(&cache).unwrap();
            assert!(load_current_workstate_cache(&cache, &identity).is_err());
            let recovered =
                rehydrate_workstate_projection(&cache, &identity, journal.events()).unwrap();
            assert_eq!(recovered.source, WorkStateProjectionSource::JournalReplay);
            assert_eq!(recovered.projection, projection);
            assert_eq!(std::fs::read(&cache).unwrap(), before);
        }
    }

    #[test]
    fn ruled_out_notes_and_incremental_note_fields_fold_cleanly() {
        let root = tempdir().unwrap();
        let mut journal = mw_journal(root.path());
        append_obj(
            &mut journal,
            "todo",
            serde_json::json!({
                "items": [],
                "notes": [
                    {"id": 1, "kind": "ruled_out", "text": "Port 8080 is not the blocker"},
                    {"id": 2, "kind": "finding", "text": "Config lives in app.toml"}
                ]
            }),
        );
        append_obj(
            &mut journal,
            "todo",
            serde_json::json!({
                "retire_notes": [2],
                "add_notes": [
                    {"text": "Use TLS 1.3 only", "kind": "constraint"}
                ]
            }),
        );
        let state = TaskProjection::reduce(journal.events()).unwrap();
        assert_eq!(state.notes["1"].kind, "ruled_out");
        assert_eq!(state.notes["1"].status, "active");
        assert_eq!(state.notes["2"].status, "stale");
        assert_eq!(state.notes["3"].kind, "constraint");
        assert_eq!(state.notes["3"].status, "active");
    }
}

//! CAP-12 Phase A — pure inline tool-result retention (F4a, probe-only).
//!
//! This module is the PARITY FLOOR: an exact port of the Python retention walk
//! (`kern/pager.py:1060-1076`) and the verified-spill eviction precondition
//! (`_spill_holds`/`_spill_verified`, `pager.py:372-450`; eviction gate
//! `pager.py:1258-1295`). It is render-only and PURE: no environment, health
//! file, journal, clock, or filesystem access. The caller performs any spill
//! I/O at the boundary and injects the result; this module only SELECTS byte
//! ranges and never mutates the journal (I7/C13, F4 origin gate).
//!
//! The window-scaled budget DERIVATION is the documented intentional difference
//! D4 and lives in the single calculator `crate::context_budget::ToolRetentionBudget`
//! (C9 — one calculator, no second formula). This walk is budget-agnostic: it
//! consumes a `budget_chars` value and reproduces the oracle keep set exactly.

/// Only bodies bigger than this may be evicted to a spill pointer
/// (`pager.py:20` `STALE_MIN = 900`). Smaller bodies always render inline
/// regardless of the retention budget (the rendered-inline floor is F4b).
pub const STALE_MIN: u64 = 900;

/// The keep set produced by the retention walk. Indices refer to the input
/// `sizes_newest_first` slice (index 0 == newest result), sorted ascending.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RetentionPlan {
    /// Indices kept inline, ascending (0 == newest). The newest is always present.
    pub keep_inline: Vec<usize>,
    /// Characters consumed by the budget walk ONLY (the newest-guard addition is
    /// not charged, matching `_budget_used` in `pager.py:1061-1067`).
    pub budget_used_chars: u64,
    /// True when the newest result was forced inline by the livelock guard rather
    /// than fitting the budget (`pager.py:1075-1076`).
    pub newest_guard_applied: bool,
}

/// Exact port of the Python retention walk (`pager.py:1060-1076`).
///
/// Walk newest -> oldest, keeping each result while the running character total
/// fits `budget_chars`; STOP at the FIRST overflow (never skip-and-continue). The
/// newest result is ALWAYS kept, even at `budget_chars == 0` — the 2026-09-18
/// pointer-to-pointer livelock guard. Pure: no I/O, no journal mutation; it only
/// selects which byte ranges stay inline (F4 origin gate, I7/C13).
///
/// u64-overflow edge (unreachable for real journal bodies): the running total
/// uses `checked_add` and BREAKS when the sum would overflow, which reproduces
/// the Python oracle's unbounded-int `used + size > budget` test exactly for
/// every input. A `saturating_add` walk would instead keep walking past the
/// budget (`[u64::MAX, 1]` at budget `u64::MAX` would keep `[0, 1]`, while
/// Python keeps the newest only), i.e. it would render bodies the budget never
/// authorized. Realistic-domain behavior is unchanged: sizes summing past
/// `u64::MAX` (~1.8e19 chars) cannot occur for real bodies, and the full frozen
/// §A grid still matches the oracle byte-for-byte.
pub fn select_inline_tool_results(sizes_newest_first: &[u64], budget_chars: u64) -> RetentionPlan {
    let mut keep_inline: Vec<usize> = Vec::new();
    let mut budget_used_chars = 0_u64;
    for (index, &size) in sizes_newest_first.iter().enumerate() {
        match budget_used_chars.checked_add(size) {
            Some(total) if total <= budget_chars => {
                keep_inline.push(index);
                budget_used_chars = total;
            }
            // Overflow or over-budget: STOP at the first miss (Python's
            // unbounded `used + size > budget` has the same outcome).
            _ => break,
        }
    }
    // Livelock guard: the newest result always stays visible.
    let mut newest_guard_applied = false;
    if !sizes_newest_first.is_empty() && !keep_inline.contains(&0) {
        keep_inline.push(0);
        newest_guard_applied = true;
    }
    keep_inline.sort_unstable();
    RetentionPlan {
        keep_inline,
        budget_used_chars,
        newest_guard_applied,
    }
}

/// Pure port of the `_spill_holds` size/existence check (`pager.py:372-389`).
///
/// The caller performs the actual `stat` at the boundary (this module never
/// touches the filesystem) and injects the on-disk size: `None` means the spill
/// file is missing, `Some(size)` its byte length. A spill holds only when the
/// file exists AND covers the body's full UTF-8 byte length. Render-only.
pub fn spill_holds(spill_stored_bytes: Option<u64>, body_utf8_bytes: u64) -> bool {
    match spill_stored_bytes {
        Some(size) => size >= body_utf8_bytes,
        None => false,
    }
}

/// Pure verified-spill eviction precondition (`pager.py:1258-1295`, I2/I7, C13).
///
/// A body may leave the inline set only when it was NOT kept by the walk, is
/// bigger than `STALE_MIN`, and a VERIFIED spill pointer exists. An unverified
/// spill is refused (fail-open: the body stays inline) — the real dangling-pointer
/// deadlock guard. Render-only; the journal is never mutated. The caller computes
/// `spill_verified` via [`spill_holds`] after attempting the offload.
pub fn may_evict_to_spill(kept_inline: bool, body_chars: u64, spill_verified: bool) -> bool {
    !kept_inline && body_chars > STALE_MIN && spill_verified
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn fixture() -> Value {
        serde_json::from_str(include_str!(
            "../../../../fixtures/context-memory/tool_retention_v1/retention_walk.json"
        ))
        .unwrap()
    }

    fn ns_to_indices(event_ns: &[u64], newest_n: u64, stride: u64) -> Vec<usize> {
        // index 0 == newest (event_n_of_newest); each older result is `stride` back.
        let mut indices: Vec<usize> = event_ns
            .iter()
            .map(|&n| ((newest_n - n) / stride) as usize)
            .collect();
        indices.sort_unstable();
        indices
    }

    #[test]
    fn retention_grid_24x4000_matches_frozen_oracle() {
        let doc = fixture();
        let grid = &doc["grid_24x4000"];
        let body = grid["body_chars"].as_u64().unwrap();
        let count = grid["result_count"].as_u64().unwrap() as usize;
        let newest_n = grid["event_n_of_newest"].as_u64().unwrap();
        let stride = grid["event_n_stride"].as_u64().unwrap();
        let sizes = vec![body; count];
        for case in grid["cases"].as_array().unwrap() {
            let budget = case["budget_chars"].as_u64().unwrap();
            let plan = select_inline_tool_results(&sizes, budget);
            let expected = ns_to_indices(
                &case["inline_body_event_ns"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_u64().unwrap())
                    .collect::<Vec<_>>(),
                newest_n,
                stride,
            );
            assert_eq!(plan.keep_inline, expected, "keep set at budget {budget}");
            assert_eq!(
                plan.keep_inline.len(),
                case["inline_full_body_count"].as_u64().unwrap() as usize,
                "inline count at budget {budget}"
            );
        }
    }

    #[test]
    fn newest_result_retained_at_budget_zero() {
        // Single oversized body, budget 0: the walk keeps nothing, the livelock
        // guard forces the newest (index 0) visible. §A_single_oversized_budget0.
        let doc = fixture();
        let case = &doc["single_oversized_budget0"];
        let body = case["body_chars"].as_u64().unwrap();
        let budget = case["budget_chars"].as_u64().unwrap();
        let plan = select_inline_tool_results(&[body], budget);
        assert_eq!(plan.keep_inline, vec![0]);
        assert!(plan.newest_guard_applied);
        // The grid budget-0 case over 24 bodies also keeps only the newest.
        let plan = select_inline_tool_results(&[4000; 24], 0);
        assert_eq!(plan.keep_inline, vec![0]);
        assert!(plan.newest_guard_applied);
    }

    #[test]
    fn stop_at_first_overflow_not_skip_and_continue() {
        // §A_mixed_sizes: a huge middle result blocks every older result even
        // though smaller older bodies would fit. Walk keep = {24,28}; the
        // STALE_MIN rendered-inline floor ({4,16}) is F4b, NOT the walk.
        let doc = fixture();
        let case = &doc["mixed_sizes"];
        let oldest_first: Vec<u64> = case["sizes_oldest_first"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .collect();
        let mut newest_first = oldest_first.clone();
        newest_first.reverse();
        let budget = case["budget_chars"].as_u64().unwrap();
        let plan = select_inline_tool_results(&newest_first, budget);
        let expected = ns_to_indices(
            &case["walk_keep_event_ns"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .collect::<Vec<_>>(),
            case["event_n_of_newest"].as_u64().unwrap(),
            case["event_n_stride"].as_u64().unwrap(),
        );
        assert_eq!(
            plan.keep_inline, expected,
            "walk keep set (not rendered set)"
        );
        // A skip-and-continue walk would also keep the small older bodies that
        // fit after the huge middle; assert they are NOT kept.
        // newest_first = [4500,200,9000,300,6000,1200,500]; index 3 (300) and
        // index 6 (500) fit the remaining budget but sit past the overflow.
        assert!(!plan.keep_inline.contains(&3));
        assert!(!plan.keep_inline.contains(&6));
    }

    #[test]
    fn empty_input_keeps_nothing_and_no_guard() {
        let plan = select_inline_tool_results(&[], 32000);
        assert!(plan.keep_inline.is_empty());
        assert!(!plan.newest_guard_applied);
        assert_eq!(plan.budget_used_chars, 0);
    }

    #[test]
    fn synthetic_u64_overflow_stops_like_the_unbounded_oracle() {
        // `[u64::MAX, 1]` at budget u64::MAX: Python's unbounded ints reach
        // 2^64 on the second step, which exceeds the budget, so only the newest
        // stays. A saturating walk would keep both (the sum never exceeds the
        // budget) and render a body the budget never authorized.
        let plan = select_inline_tool_results(&[u64::MAX, 1], u64::MAX);
        assert_eq!(plan.keep_inline, vec![0]);
        assert!(!plan.newest_guard_applied);
        assert_eq!(plan.budget_used_chars, u64::MAX);
        // Exactly-at-budget still keeps (the strict `>` gate, not `>=`).
        let exact = select_inline_tool_results(&[u64::MAX], u64::MAX);
        assert_eq!(exact.keep_inline, vec![0]);
        assert!(!exact.newest_guard_applied);
    }

    #[test]
    fn budget_used_counts_only_walk_not_guard() {
        // At budget 0 the guard forces the newest inline but the walk used 0.
        let plan = select_inline_tool_results(&[4000, 4000], 0);
        assert_eq!(plan.keep_inline, vec![0]);
        assert_eq!(plan.budget_used_chars, 0);
        // At budget 8000 the walk keeps two 4000 bodies (used 8000), no guard.
        let plan = select_inline_tool_results(&[4000, 4000, 4000], 8000);
        assert_eq!(plan.keep_inline, vec![0, 1]);
        assert_eq!(plan.budget_used_chars, 8000);
        assert!(!plan.newest_guard_applied);
    }

    #[test]
    fn spill_holds_requires_existing_file_covering_utf8_bytes() {
        // _spill_holds: exists AND st_size >= len(text.utf-8). None == missing.
        assert!(!spill_holds(None, 100));
        assert!(!spill_holds(Some(99), 100));
        assert!(spill_holds(Some(100), 100));
        assert!(spill_holds(Some(101), 100));
        // A zero-byte body is covered by any existing (even empty) spill.
        assert!(spill_holds(Some(0), 0));
    }

    #[test]
    fn eviction_refuses_unverified_spill() {
        // Not kept, big body, but spill NOT verified -> must stay inline (fail-open).
        assert!(!may_evict_to_spill(false, 4000, false));
        // Verified spill -> eviction permitted.
        assert!(may_evict_to_spill(false, 4000, true));
    }

    #[test]
    fn eviction_respects_keep_set_and_stale_min() {
        // Kept inline by the walk -> never evicted, even with a verified spill.
        assert!(!may_evict_to_spill(true, 4000, true));
        // Bodies <= STALE_MIN always render inline (never evicted).
        assert!(!may_evict_to_spill(false, STALE_MIN, true));
        assert!(!may_evict_to_spill(false, STALE_MIN - 1, true));
        // Just above STALE_MIN with a verified spill -> evictable.
        assert!(may_evict_to_spill(false, STALE_MIN + 1, true));
    }
}

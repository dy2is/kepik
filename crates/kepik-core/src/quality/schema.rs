//! Journal and external schema constants for the quality policy.
//!
//! Every journal row is additive and versioned (`kepik.quality.*/1`); the
//! journal is the only durable quality state. Phase 1-2 produce
//! `quality_plan`, `quality_pre_effect`, `quality_check`, and
//! `quality_verdict`; the remaining constants name the rows the later phases
//! will produce so no ad-hoc string is invented at a producer site. The `quality_` prefix itself is the registration contract:
//! the journal, the trace contract, and the context digest all recognise the
//! whole family by that one prefix.

/// One plan row per non-`off` live turn, written after the durable `user` row.
pub const QUALITY_PLAN_SCHEMA: &str = "kepik.quality.plan/1";
/// One pre-effect row per T4 dispatch, written before the effect (Phase 2).
pub const QUALITY_PRE_EFFECT_SCHEMA: &str = "kepik.quality.pre-effect/1";
/// One row per deterministic check evaluation, including a cache hit (Phase 2).
pub const QUALITY_CHECK_SCHEMA: &str = "kepik.quality.check/1";
/// One row per gate evaluation and per terminal (Phase 1-2 produce both).
pub const QUALITY_VERDICT_SCHEMA: &str = "kepik.quality.verdict/1";
/// The CLI classifier's proposal document; never the gate's authority.
pub const QUALITY_CLASSIFY_SCHEMA: &str = "kepik.quality.classify/1";
/// The CLI's read-only journal fold; not the workflow gate's `report/1`.
pub const QUALITY_SESSION_REPORT_SCHEMA: &str = "kepik.quality.session-report/1";
/// One row per deterministic receipt-bound completion honesty evaluation (QB).
pub const QUALITY_COMPLETION_HONESTY_SCHEMA: &str = "kepik.quality.completion-honesty/1";

/// The one prefix that registers every quality journal kind. The constant
/// lives in `kepik-types` so the TUI can recognise the family without depending
/// on kepik-core; kepik-core re-exports it as the single source of truth.
pub use kepik_types::QUALITY_KIND_PREFIX;

/// Whether `kind` belongs to the quality journal family.
///
/// The journal's known-kind list, the trace contract's additive class, and the
/// context digest skip all call this predicate. The TUI uses the same shared
/// prefix constant from `kepik-types` at its crate boundary.
pub fn is_quality_kind(kind: &str) -> bool {
    kind.starts_with(QUALITY_KIND_PREFIX)
}

//! Engine-level open-turn resumption (H3).
//!
//! `resume_open_turn` is a gating predicate over [`RecoverySummary`] + the
//! durable journal, plus a view rebuild that reuses the SAME projection
//! function as live turns. A dangling `action` becomes an uncertain receipt in
//! the MODEL VIEW ONLY (never re-run, never journaled); staleness means
//! liveness (`KEPIK_RESUME_MAX_AGE_S` over the max-`ts` of ALL events, not the
//! last `user`); and the turn lease is the same `try_acquire_turn_lease` a
//! fresh turn takes.
//!
//! Nothing here wires boot auto-resume (M9) or changes the facts-only
//! `recover_journal` contract. On refusal the module NEVER writes a
//! `turn_end` (a lie is worse than an open turn): it leaves the turn open and
//! reports the blocking facts for operator review.
//!
//! Budget continuity is a fresh-turn reset (oracle parity, PLAN U-C): the
//! resumed execution builds `TurnBudget::from_env` and
//! `RetryBudget::for_turn` fresh. No journal-derived seeding by default.
//!
//! ## Dangling actions are view-only, not a block
//!
//! A dangling `action` (an `action` row whose latest `call_id` has no later
//! `tool_result`) is recorded by recovery as `effect_in_flight` +
//! `Uncertain` disposition. That is the EXACT shape RED test 2 and the
//! dangling-receipt contract resume: the MODEL VIEW gains a synthesized
//! uncertain receipt and the effect is NEVER re-run. H3 therefore treats
//! `effect_in_flight` facts as view-only synthesizable and does NOT refuse
//! on them.
//!
//! Most other open-turn facts resume for the same reason: they produced no
//! external effect. `provider_request_in_flight`,
//! `provider_response_uncommitted` and `provider_cancelled_turn_open` all
//! resume by issuing a FRESH request under a new identity. The one fact that
//! blocks is `finalized_tool_call_pending`: a finalized tool call with no
//! durable `action` or `tool_result` can represent an already-dispatched
//! effect whose receipt was lost (owning tool hosts write their own
//! receipts), so resuming it could re-execute an external effect and it
//! requires explicit operator review.

use crate::engine::recovery::{RecoveryDisposition, RecoveryRecord, RecoverySummary};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

/// Default `KEPIK_RESUME_MAX_AGE_S`: 3600s (1h), mirroring the Python oracle.
pub const DEFAULT_RESUME_MAX_AGE_S: f64 = 3600.0;

/// The environment knob for the liveness stall gate. `unparsable -> 3600`,
/// `<= 0` disables the gate. (Env is read HERE, never in the resume module's
/// logic — D2.)
pub const RESUME_MAX_AGE_ENV: &str = "KEPIK_RESUME_MAX_AGE_S";

/// Result of the gating predicate.
#[derive(Debug, Clone, PartialEq)]
pub enum ResumeOutcome {
    /// All gates passed: the caller resumes the open turn.
    Resuming,
    /// One or more gates refused; the blocking facts are named. NO `turn_end`
    /// is written by the module on this path.
    Refused { reasons: Vec<ResumeBlock> },
    /// The journal is silent past `KEPIK_RESUME_MAX_AGE_S`. The caller journals
    /// an honest `turn_end { reason: "resume_expired" }` — never this module.
    Expired { age_s: f64, detail: String },
}

/// One blocking fact (or lease conflict) for a refused resume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeBlock {
    /// The recovery disposition is not `Resumable` (and is not Uncertain
    /// solely due to dangling effect_in_flight — that case is view-only).
    NotResumable,
    /// Dangling actions: `action` rows whose `call_id` has no later
    /// `tool_result`. These become uncertain receipts in the MODEL VIEW only
    /// and do NOT refuse the resume by themselves (the variant is reserved
    /// for the surface report of a refused-for-other-reasons turn that also
    /// carries dangling actions).
    DanglingActions(Vec<String>),
    /// Unresolved pending provider call ids that are NOT dangling-action
    /// effect_in_flight. Reserved: no fact currently populates this — a still
    /// in-flight provider request resumes by issuing a fresh request.
    PendingCalls(Vec<String>),
    /// Blocking recovery facts that are NOT view-only synthesizable. Today
    /// this is exactly `finalized_tool_call_pending` — a finalized tool call
    /// with no durable action or result, which could re-execute an external
    /// effect on resume. The count is the number of such facts.
    ResumeFacts(usize),
    /// Session-wide steering facts requiring explicit operator review.
    SteeringFacts(usize),
    /// An in-flight effect is `Uncertain` for a reason other than a dangling
    /// action (e.g. an unrecognized receipt status).
    UncertainEffects(Vec<String>),
    /// A racing resume holds the turn lease.
    LeaseHeld,
}

/// The staleness configuration (D2). Built by [`ResumeConfig::from_env`];
/// the production clock is [`SystemTime::now`], and the resume path takes an
/// injected `now: fn() -> f64` so staleness tests inject their clock — the
/// resume module itself reads NO environment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResumeConfig {
    /// `Some(t)` gates liveness: age = `now - max(ts)` over ALL events.
    /// `None` disables the gate.
    pub max_age_s: Option<f64>,
}

impl ResumeConfig {
    /// Read `KEPIK_RESUME_MAX_AGE_S`. Unparsable -> 3600; <= 0 disables.
    pub fn from_env() -> Self {
        let parsed = std::env::var(RESUME_MAX_AGE_ENV)
            .ok()
            .and_then(|raw| raw.trim().parse::<f64>().ok());
        let max_age_s = match parsed {
            Some(value) if value > 0.0 => Some(value),
            Some(_) => None,
            None => Some(DEFAULT_RESUME_MAX_AGE_S),
        };
        Self { max_age_s }
    }

    /// Explicitly disabled staleness (used by the fresh-turn engine, which
    /// never applies the boot-resume age gate to a just-started turn).
    pub fn disabled() -> Self {
        Self { max_age_s: None }
    }

    /// Production wall clock in epoch seconds (the injected `now` default).
    pub fn now() -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |duration| duration.as_secs_f64())
    }
}

/// The pinned uncertain-receipt text for a dangling action (model view only;
/// `executed:false` semantics, never journaled). BRIEF pin: "uncertain: action
/// <name> (call_id <id>) started but not acked".
pub fn uncertain_receipt_text(name: &str, call_id: &str) -> String {
    format!(
        "uncertain: action {name} (call_id {call_id}) started but not acked; \
         do not retry blindly — verify the workspace state first"
    )
}

/// The liveness age of a journal: `now - max(ts)` over ALL events; falls back
/// to the last `user` `ts` only when no event carries a `ts` anywhere (and to
/// `None` when that fallback also fails). Liveness, not politeness (h194-r).
pub(crate) fn liveness_age_s<E: RecoveryRecord>(events: &[E], now: f64) -> Option<f64> {
    let max_ts = events
        .iter()
        .filter_map(|event| event.get("ts").and_then(serde_json::Value::as_f64))
        .fold(None, |acc, ts| Some(acc.map_or(ts, |a: f64| a.max(ts))));
    let Some(max_ts) = max_ts else {
        // No ts anywhere: fall back to the last `user` ts, then None.
        let last_user_ts = events
            .iter()
            .rev()
            .find(|event| event.kind() == Some("user"))
            .and_then(|event| event.get("ts").and_then(serde_json::Value::as_f64))?;
        return Some((now - last_user_ts).max(0.0));
    };
    Some((now - max_ts).max(0.0))
}

/// The deduplicated calls whose latest `action` row has no later durable
/// `tool_result` — the SAME `result_n > action_n` comparison the recovery
/// reducer uses for `effect_in_flight`. Consumed by the view-only uncertain
/// receipts; the journal keeps the dangling `action` untouched.
///
/// A `tool_result` that PRECEDES its `action` (out-of-order, or a re-dispatch
/// whose result answered an earlier action) does NOT prove completion: the
/// latest action is still in doubt and must stay a view-only uncertain
/// receipt, never a silent re-run.
pub(crate) fn dangling_actions<E: RecoveryRecord>(events: &[E]) -> Vec<String> {
    let mut actions = BTreeMap::<String, u64>::new();
    let mut results = BTreeMap::<String, u64>::new();
    for event in events {
        let Some(call_id) = event.get("call_id").and_then(serde_json::Value::as_str) else {
            continue;
        };
        // Durable rows always carry a sequence number (journal `n`, native
        // `seq`); a row without one is not a trustworthy fence and is skipped.
        let Some(n) = event.n() else {
            continue;
        };
        match event.kind() {
            Some("tool_result") => {
                results.insert(call_id.to_owned(), n);
            }
            Some("action") => {
                actions.insert(call_id.to_owned(), n);
            }
            _ => {}
        }
    }
    actions
        .into_iter()
        .filter(|(call_id, action_n)| {
            results
                .get(call_id)
                .is_none_or(|result_n| *result_n <= *action_n)
        })
        .map(|(call_id, _)| call_id)
        .collect()
}

/// The gate itself (pure): disposition, facts, uncertain effects, and — when
/// `config.max_age_s` is `Some` — the liveness age. The caller owns the
/// journal (lease) and the result surface; this function evaluates only the
/// facts it is given.
///
/// Dangling `effect_in_flight` facts are view-only synthesizable and do NOT
/// refuse the resume; neither do `provider_request_in_flight`,
/// `provider_response_uncommitted` or `provider_cancelled_turn_open` (they
/// resume by issuing a fresh request under a new identity). Only
/// `finalized_tool_call_pending` refuses, because a finalized tool call with
/// no durable action or result can represent an already-dispatched external
/// effect.
pub(crate) fn gate_open_turn<E: RecoveryRecord>(
    summary: &RecoverySummary,
    events: &[E],
    config: ResumeConfig,
    now: f64,
) -> ResumeOutcome {
    let mut reasons = Vec::new();

    // 1. Staleness = liveness. The age is `now - max(ts)` over ALL events
    // (fall back to the last `user` ts only when no ts exists anywhere).
    if let Some(max_age_s) = config.max_age_s {
        if let Some(age_s) = liveness_age_s(events, now) {
            if max_age_s > 0.0 && age_s > max_age_s {
                let user_ts = events
                    .iter()
                    .rev()
                    .find(|event| event.kind() == Some("user"))
                    .and_then(|event| event.get("ts").and_then(serde_json::Value::as_f64))
                    .unwrap_or(0.0);
                let user_age = (now - user_ts).max(0.0);
                let detail = format!(
                    "journal silent for {:.1}h (user last spoke {:.1}h ago) across a restart chain; closed at boot (KEPIK_RESUME_MAX_AGE_S={max_age_s:.0})",
                    age_s / 3600.0,
                    user_age / 3600.0,
                );
                return ResumeOutcome::Expired { age_s, detail };
            }
        }
    }

    // 2. Session-wide steering facts require an explicit operator decision.
    // This is the claim_without_user / contradictory-queue gate (RED test 3).
    if !summary.steering_facts.is_empty() {
        reasons.push(ResumeBlock::SteeringFacts(summary.steering_facts.len()));
    }

    // 3. Only an OPEN turn can be resumed. `Resumable` and `Uncertain` are
    // the open dispositions (Uncertain carries view-synthesizable facts:
    // provider_request_in_flight, provider_response_uncommitted,
    // provider_cancelled_turn_open, effect_in_flight — Python `Engine.resume`
    // parity). Terminal (Completed/Failed/Interrupted from a CLOSED turn) and
    // Idle refuse and are never re-opened. A silently-stale journal never
    // reaches this check: the liveness gate above closes it as `Expired`.
    if !matches!(
        summary.disposition,
        RecoveryDisposition::Resumable | RecoveryDisposition::Uncertain
    ) {
        reasons.push(ResumeBlock::NotResumable);
    }

    // 4. A finalized tool call with NO durable action or result can represent
    // an already-dispatched effect whose receipt was lost (the crash window
    // between finalization and the `action` fence, which is absent for owning
    // tool hosts that write their own receipts). Resuming could re-execute an
    // external effect, so the fact refuses and requires operator review. Every
    // other resume_fact is safe to resume: it produced no external effect
    // (`provider_request_in_flight`, `provider_response_uncommitted`,
    // `provider_cancelled_turn_open` issue a fresh request) or is synthesized
    // view-only (`effect_in_flight`).
    let finalized_pending = summary
        .resume_facts
        .iter()
        .filter(|fact| fact.kind == "finalized_tool_call_pending")
        .count();
    if finalized_pending > 0 {
        reasons.push(ResumeBlock::ResumeFacts(finalized_pending));
    }

    if reasons.is_empty() {
        ResumeOutcome::Resuming
    } else {
        ResumeOutcome::Refused { reasons }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::JournalEvent;
    use serde_json::{json, Map as JsonMap};

    /// A durable row with an explicit sequence number and `ts`, the way every
    /// journal/native event is stamped on append.
    fn row(n: u64, kind: &str, extra: serde_json::Value) -> JournalEvent {
        let mut fields = JsonMap::new();
        fields.insert("n".into(), json!(n));
        fields.insert("ts".into(), json!(10_000.0));
        fields.insert("kind".into(), json!(kind));
        for (key, value) in extra.as_object().unwrap() {
            fields.insert(key.clone(), value.clone());
        }
        JournalEvent { fields }
    }

    fn action(n: u64, call_id: &str) -> JournalEvent {
        row(n, "action", json!({"call_id": call_id, "name": "read"}))
    }

    fn result(n: u64, call_id: &str) -> JournalEvent {
        row(
            n,
            "tool_result",
            json!({"call_id": call_id, "status": "succeeded"}),
        )
    }

    #[test]
    fn dangling_actions_mirror_recovery_effect_in_flight_classification() {
        // action -> later result: completed, not dangling.
        assert!(dangling_actions(&[action(1, "c"), result(2, "c")]).is_empty());

        // action with no result: dangling.
        assert_eq!(dangling_actions(&[action(1, "c")]), vec!["c"]);

        // result BEFORE action: the latest action has no later result, so it
        // stays dangling. Recovery calls this effect_in_flight/Uncertain
        // (`recovery_keeps_a_result_that_precedes_its_action_as_uncertain`), so
        // the view-only uncertain receipt MUST still be synthesized.
        assert_eq!(
            dangling_actions(&[result(1, "c"), action(2, "c")]),
            vec!["c"],
            "a result that precedes its action must not prove completion"
        );

        // re-dispatch: action -> result -> action. The latest action is in
        // doubt and must stay dangling, exactly like the recovery reducer.
        assert_eq!(
            dangling_actions(&[action(1, "c"), result(2, "c"), action(3, "c")]),
            vec!["c"]
        );

        // Unrelated call ids are independent and the output is deduplicated.
        assert_eq!(
            dangling_actions(&[
                action(1, "a"),
                result(2, "a"),
                action(3, "b"),
                action(4, "b"),
            ]),
            vec!["b"]
        );
    }

    #[test]
    fn gate_blocks_finalized_tool_call_pending_only() {
        let cfg = ResumeConfig::disabled();
        let now = 10_000.0;

        // A finalized tool call with NO action or result refuses: it may
        // represent an already-dispatched effect, so it needs operator review.
        let finalized = vec![
            row(0, "turn_start", json!({"turn_id": "t"})),
            row(1, "user", json!({"text": "read a.txt"})),
            row(
                2,
                "provider_done",
                json!({"request_id": "r1", "turn_id": "t"}),
            ),
            row(
                3,
                "assistant",
                json!({"turn_id": "t", "tool_calls": [
                    {"id": "call_3_0", "name": "read", "arguments": {"path": "a.txt"}}
                ]}),
            ),
        ];
        let summary = crate::recovery::recover_events(&finalized).unwrap();
        assert_eq!(summary.disposition, RecoveryDisposition::Uncertain);
        assert_eq!(
            gate_open_turn(&summary, &finalized, cfg, now),
            ResumeOutcome::Refused {
                reasons: vec![ResumeBlock::ResumeFacts(1)]
            }
        );

        // A died provider request has no external effect: resume issues a fresh
        // request, so it must NOT be refused.
        let died_request = vec![
            row(0, "turn_start", json!({"turn_id": "t"})),
            row(1, "user", json!({"text": "resume me"})),
            row(
                2,
                "provider_request",
                json!({"request_id": "r1", "turn_id": "t"}),
            ),
        ];
        let summary = crate::recovery::recover_events(&died_request).unwrap();
        assert_eq!(
            gate_open_turn(&summary, &died_request, cfg, now),
            ResumeOutcome::Resuming
        );

        // An uncommitted provider response is equally resumable (RED 9
        // `after_provider_done`).
        let uncommitted = vec![
            row(0, "turn_start", json!({"turn_id": "t"})),
            row(1, "user", json!({"text": "resume me"})),
            row(
                2,
                "provider_request",
                json!({"request_id": "r1", "turn_id": "t"}),
            ),
            row(
                3,
                "provider_done",
                json!({"request_id": "r1", "turn_id": "t"}),
            ),
        ];
        let summary = crate::recovery::recover_events(&uncommitted).unwrap();
        assert_eq!(
            gate_open_turn(&summary, &uncommitted, cfg, now),
            ResumeOutcome::Resuming
        );

        // A dangling action is a view-only uncertain receipt: it must NOT
        // refuse the resume (RED 2).
        let dangling = vec![
            row(0, "turn_start", json!({"turn_id": "t"})),
            row(1, "user", json!({"text": "read a.txt"})),
            row(
                2,
                "action",
                json!({"call_id": "call_2_0", "name": "read", "arguments": {"path": "a.txt"}}),
            ),
        ];
        let summary = crate::recovery::recover_events(&dangling).unwrap();
        assert_eq!(
            gate_open_turn(&summary, &dangling, cfg, now),
            ResumeOutcome::Resuming
        );
    }
}

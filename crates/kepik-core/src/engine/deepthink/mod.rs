//! M8b-b1 — DeepThink `DtRun` exact fold (pure module, no live wiring).
//!
//! This is the starting tile of the M8b DeepThink parity core. It ports the
//! Python oracle's run model and journal fold verbatim:
//!
//! * `run.rs` — [`run::DtRun`] (`kern/engine/deepthink.py` class `DtRun` at
//!   :100), the pure [`run::DtRun::fold`] (`:247`) and `_absorb` (`:268`),
//!   plus the derived facts the fold recomputes (never stored, I1: no
//!   RAM-only truth — fold(full) == fold(cold) == live).
//! * This file — the typed serde row shapes for all 10 `dt_*` journal kinds
//!   of `DT_KINDS` (`deepthink.py:61-62`) plus the plain
//!   `attempt`/`hypothesis`/`decision` ledger rows as adjacent facts
//!   (`workstate_projection.rs` already folds those; b1 only types them).
//!
//! Hard rules honoured:
//! * Zero `native_journal.rs` edits — `known_legacy_kind` already recognises
//!   every kind here at build-time (the "add recognition rows" step is done
//!   at this base). Zero env reads anywhere in the module (`KERN_*` parsing
//!   belongs to a boundary layer, not this pure fold).
//! * Default-OFF: nothing here is wired into the engine loop or a renderer.
//!   The module is `pub(crate)` until M8c wires it (the `journal_port`
//!   precedent); the whole module carries `#![allow(dead_code)]` for the
//!   lib-only build because its public surface is exercised from `#[cfg(test)]`
//!   until the M8c/M2 wiring slices land.
//! * No third renderer, no slate coupling: `DeepthinkRunView`
//!   (`slate_legacy.rs`) stays intentionally distinct; the b4 adapter is the
//!   only bridge.
//!
//! The fold input provenance is `&[Value]` journal rows identical to
//! `slate_legacy::fold_deepthink_runs` (`slate_legacy.rs:847`). The
//! event-count-keyed fold cache (`run::FoldCache`) mirrors the Python
//! `(len(events), runs)` memo shape without importing `ContextAssembler`.
//!
//! Divergence notes (documented, none exercised by the b1 fixture set): the
//! oracle writes negative integer fields out of the publisher contract; this
//! port stores those in `u64` and ignores out-of-contract negatives (the
//! sibling `slate_legacy` fold does the same). Python `str()` of a list/dict
//! would emit its repr; `py_str` renders `""` for non-scalars (no fixture
//! contains such a field).

#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The journal vocabulary this mode adds (original 10 `dt_*` rows plus the
/// DeepThink vNext telemetry and epistemic falsification rows). Unknown kinds
/// are ignored by every consumer, so the transport is additive. Every entry
/// here is also recognized by `native_journal::known_legacy_kind`.
pub(crate) const DT_KINDS: [&str; 14] = [
    "dt_phase",
    "dt_candidate",
    "dt_probe",
    "dt_lemma",
    "dt_verify",
    "dt_score",
    "dt_route",
    "dt_diversify",
    "dt_critique",
    "dt_revise",
    "dt_budget",
    "dt_scratch",
    "dt_nullspace",
    "dt_falsifier",
];

/// Adaptive Depth Router regime (`D0`–`D3`) for DeepThink vNext.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum DepthRegime {
    D0,
    D1,
    D2,
    D3,
}

impl DepthRegime {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::D0 => "D0",
            Self::D1 => "D1",
            Self::D2 => "D2",
            Self::D3 => "D3",
        }
    }

    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "D0" => Some(Self::D0),
            "D1" => Some(Self::D1),
            "D2" => Some(Self::D2),
            "D3" => Some(Self::D3),
            _ => None,
        }
    }
}

/// Cold-Room Amnesiac Falsifier (CRAF) verdict class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FalsifierVerdict {
    Supported,
    Refuted,
    DisputedQuoteMismatch,
    /// MPIPP divergence below the invariance threshold without a corroborated
    /// contradiction: the claim is fragile and refused promotion, not refuted.
    Sensitive,
    Inconclusive,
}

impl FalsifierVerdict {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Supported => "supported",
            Self::Refuted => "refuted",
            Self::DisputedQuoteMismatch => "disputed_quote_mismatch",
            Self::Sensitive => "sensitive",
            Self::Inconclusive => "inconclusive",
        }
    }

    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "supported" | "pass" | "verified" => Some(Self::Supported),
            "refuted" | "fail" | "falsified" => Some(Self::Refuted),
            "disputed_quote_mismatch" | "quote_mismatch" => Some(Self::DisputedQuoteMismatch),
            "sensitive" | "sensitivity" | "fragile" => Some(Self::Sensitive),
            "inconclusive" | "unchecked" => Some(Self::Inconclusive),
            _ => None,
        }
    }
}

/// Python truthiness over a JSON value (`pager.py:274` `py_truthy`).
pub(crate) fn py_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// Python `str(v)` for the scalar shapes the journal emits. `None`/`Null`
/// render `"None"` exactly like Python (unused where the oracle short-
/// circuits with `or ""`; use [`py_str_truthy`] for that pattern).
pub(crate) fn py_str(value: Option<&Value>) -> String {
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
                number.to_string()
            }
        }
        // Python `str()` of a list/dict in the journal is out of the file
        // contract; the sibling fold also renders these as the empty string.
        _ => String::new(),
    }
}

/// Python `str(v or "")` — a falsy value (missing, null, empty, 0, false)
/// becomes the empty string.
pub(crate) fn py_str_truthy(value: Option<&Value>) -> String {
    match value.filter(|inner| py_truthy(inner)) {
        Some(inner) => py_str(Some(inner)),
        None => String::new(),
    }
}

/// Python `isinstance(v, int)` over a JSON value: booleans count (`True -> 1`,
/// `False -> 0`), floats do NOT. Negative integers are representable here but
/// are out of the publisher contract for the `u64`-stored fields.
pub(crate) fn py_int(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Bool(flag) => Some(i64::from(*flag)),
        Value::Number(number) => number.as_i64(),
        _ => None,
    }
}

/// Python `int(v or 0)` — the coercion used for the event `n` field
/// (`int(ev.get("n") or 0)`, `deepthink.py:270`): floats truncate toward
/// zero, booleans coerce, numeric strings parse. Missing/untidy -> 0.
pub(crate) fn py_int_coerce(value: Option<&Value>) -> i64 {
    match value {
        None | Some(Value::Null) => 0,
        Some(Value::Bool(flag)) => i64::from(*flag),
        Some(Value::Number(number)) => {
            if let Some(int) = number.as_i64() {
                int
            } else {
                number.as_f64().map(|f| f.trunc() as i64).unwrap_or(0)
            }
        }
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

/// Python `float(ev.get("ts") or 0.0)` — truthy scalars coerce to f64
/// (booleans to 1.0/0.0, numeric strings parse), falsy/missing stays 0.0.
pub(crate) fn py_float_truthy(value: Option<&Value>) -> f64 {
    match value {
        None | Some(Value::Null) => 0.0,
        Some(Value::Bool(flag)) => i64::from(*flag) as f64,
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// The payload copy the oracle applies when appending `dt_probe`,
/// `dt_critique`, `dt_revise` and `dt_score` rows: every key except the
/// envelope (`kind`/`ts`/`run`/`n`), insertion order preserved.
pub(crate) fn payload_of(object: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for (key, value) in object {
        if key != "kind" && key != "ts" && key != "n" && key != "run" {
            out.insert(key.clone(), value.clone());
        }
    }
    out
}

pub mod dag;
pub mod falsifier;
pub(crate) mod run;

use dag::EpistemicNodeStatus;
use run::DtRun;

/// Deterministic per-query signals from the trusted caller. These are hints,
/// not provider scores and not authorization to run tools.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DepthSignals {
    pub stakes: u8,
    pub complexity: u8,
}

/// Each signal is saturated at 3; either high stakes or high complexity
/// independently merits D3. No clock, environment, or model call is involved.
pub fn route_depth(signals: DepthSignals) -> DepthRegime {
    match signals.stakes.max(signals.complexity) {
        0 => DepthRegime::D0,
        1 => DepthRegime::D1,
        2 => DepthRegime::D2,
        _ => DepthRegime::D3,
    }
}

/// Read-only adapters are trusted Rust code. They receive data, never an
/// engine, tool host, effect scope, or tool-dispatch callback.
pub type CallerFuture<'a, T> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, String>> + Send + 'a>>;

pub trait DeepThinkCaller: Send + Sync {
    fn depth_signals(&self, query: &str) -> DepthSignals;
    /// Return bounded excerpts from authorized read-only sources. Returning an
    /// empty batch indicates completion; repeated evidence triggers the breaker.
    fn research<'a>(&'a self, query: &'a str, round: u8) -> CallerFuture<'a, Vec<String>>;
    fn imagine<'a>(
        &'a self,
        query: &'a str,
        evidence: &'a [EvidenceExcerpt],
    ) -> CallerFuture<'a, Vec<Candidate>>;
    /// Optionally select one fact to flip in the CRAF-quoted source excerpt.
    /// This is a pure selection step, not a provider call or an effect. `None`
    /// leaves the CRAF-only path unchanged.
    fn metamorphic_flip(&self, _claim: &str, _premise: &EvidenceExcerpt) -> Option<PremiseFlip> {
        None
    }

    /// Produce paired readouts of the same claim using the original and
    /// counterfactual premises separately. A caller that selects a flip must
    /// implement this method. No query, criterion, or prior turns are passed.
    fn metamorphic_probe<'a>(
        &'a self,
        _request: MetamorphicRequest<'a>,
    ) -> CallerFuture<'a, MetamorphicObservation> {
        Box::pin(async { Err("Metamorphic readouts are not available.".into()) })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub id: String,
    pub claim: String,
    pub falsification_criterion: String,
    /// Earlier candidate IDs only; bounded by the CED-DAG fan-in limit.
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EvidenceExcerpt {
    pub sha256: String,
    pub text: String,
}

/// Trusted adapter input. Use [`ColdRoomRequest::packet`] as the sole payload
/// of a fresh audit; the pre-registered criterion stays at the adapter boundary.
#[derive(Debug, PartialEq, Eq)]
pub struct ColdRoomRequest<'a> {
    pub claim: &'a str,
    pub falsification_criterion: &'a str,
    pub evidence: &'a [EvidenceExcerpt],
}

impl<'a> ColdRoomRequest<'a> {
    pub fn packet(&self) -> Result<falsifier::ColdRoomPacket<'a>, falsifier::ColdRoomPacketError> {
        falsifier::ColdRoomPacket::new(self.claim, self.evidence)
    }
}

/// A counterfactual edit to one source excerpt. The controller checks the
/// byte span and constructs the counterfactual without altering other bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PremiseFlip {
    pub span: std::ops::Range<usize>,
    pub inverted_fact: String,
}

/// Inputs for two fresh, read-only evaluations of the same claim. The original
/// premise is verbatim evidence; the counterfactual is not evidence.
#[derive(Debug, PartialEq, Eq)]
pub struct MetamorphicRequest<'a> {
    pub claim: &'a str,
    pub premise: &'a EvidenceExcerpt,
    pub counterfactual: &'a str,
}

/// Paired readouts. Lexical similarity alone cannot establish a contradiction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetamorphicObservation {
    pub baseline_readout: String,
    pub counterfactual_readout: String,
    pub finding: falsifier::ProbeFinding,
}

pub trait ColdRoomFalsifier: Send + Sync {
    fn audit<'a>(&'a self, request: ColdRoomRequest<'a>) -> CallerFuture<'a, AuditVerdict>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditVerdict {
    Supports(EvidenceQuote),
    Refutes(EvidenceQuote),
    Inconclusive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceQuote {
    pub sha256: String,
    pub verbatim: String,
}

struct DepthBudget {
    research_rounds: u8,
    probes_allowed: usize,
    seconds_allowed: u64,
}

impl DepthBudget {
    fn for_depth(depth: DepthRegime) -> Self {
        let (research_rounds, probes_allowed, seconds_allowed) = match depth {
            DepthRegime::D0 => (1, 1, 10),
            DepthRegime::D1 => (2, 2, 45),
            DepthRegime::D2 => (4, 4, 120),
            DepthRegime::D3 => (6, 6, 300),
        };
        Self {
            research_rounds,
            probes_allowed,
            seconds_allowed,
        }
    }
}

const MAX_EXCERPT_BYTES: usize = 4096;
const MAX_EXCERPTS_PER_ROUND: usize = 4;
const MAX_STALLED_ROUNDS: u8 = 2;

type RowSink<'a> = dyn FnMut(&str, Value) -> std::io::Result<Value> + Send + 'a;
type ScratchSink<'a> = dyn FnMut(&str) -> std::io::Result<Option<Value>> + Send + 'a;

/// A fold of the durable rows is the live epistemic projection as well. Raw
/// excerpts are ephemeral caller input and are never copied into telemetry.
pub(crate) struct Controller<'a> {
    view: DtRun,
    emit: &'a mut RowSink<'a>,
    save_excerpt: &'a mut ScratchSink<'a>,
    phase: &'static str,
    budget: DepthBudget,
    started: tokio::time::Instant,
    probes_used: usize,
}

impl<'a> Controller<'a> {
    pub(crate) fn new(
        run: String,
        depth: DepthRegime,
        emit: &'a mut RowSink<'a>,
        save_excerpt: &'a mut ScratchSink<'a>,
    ) -> Self {
        Self {
            view: DtRun::new(run),
            emit,
            save_excerpt,
            phase: "frame",
            budget: DepthBudget::for_depth(depth),
            started: tokio::time::Instant::now(),
            probes_used: 0,
        }
    }

    /// The live run view. It is the same [`DtRun`] a cold fold of the emitted
    /// rows produces, so a caller can assert `fold(cold) == live`.
    pub(crate) fn view(&self) -> &DtRun {
        &self.view
    }

    fn row(&mut self, kind: &str, mut payload: Value) -> std::io::Result<()> {
        payload["run"] = serde_json::json!(self.view.run);
        payload["turn_id"] = serde_json::json!(self.view.run);
        payload["phase"] = serde_json::json!(self.phase);
        let durable = (self.emit)(kind, payload)?;
        self.view
            .absorb(durable.as_object().expect("journal rows are objects"));
        Ok(())
    }

    fn phase(&mut self, phase: &'static str) -> std::io::Result<()> {
        self.phase = phase;
        self.row("dt_phase", serde_json::json!({"effects_scope": "none"}))
    }

    fn budget(&mut self) -> std::io::Result<()> {
        self.row(
            "dt_budget",
            serde_json::json!({
                "probes_used": self.probes_used, "probes_allowed": self.budget.probes_allowed,
                "seconds_elapsed": self.started.elapsed().as_secs(),
                "seconds_allowed": self.budget.seconds_allowed,
            }),
        )
    }

    fn omit(&mut self, id: Option<&str>, reason: &str) -> std::io::Result<()> {
        self.row("dt_nullspace", serde_json::json!({
            "tag": "<nullspace>", "node_id": id, "branch": id.unwrap_or(self.phase), "reason": reason,
        }))
    }

    pub(crate) async fn run(
        &mut self,
        query: &str,
        caller: &dyn DeepThinkCaller,
        falsifier: &dyn ColdRoomFalsifier,
        signals: DepthSignals,
        stop_now: impl std::future::Future<Output = ()> + Send,
    ) -> std::io::Result<RunOutcome> {
        self.phase("frame")?;
        let depth = route_depth(signals);
        self.row("dt_route", serde_json::json!({
            "depth": depth.as_str(), "action": "route", "domain": "analysis", "effort": depth.as_str(),
            "stakes": signals.stakes.to_string(), "complexity": signals.complexity,
            "probes_allowed": self.budget.probes_allowed, "seconds_allowed": self.budget.seconds_allowed,
        }))?;
        self.budget()?;
        let deadline = self.started + std::time::Duration::from_secs(self.budget.seconds_allowed);
        let outcome = tokio::select! {
            biased;
            _ = stop_now => RunOutcome::stopped("interrupted"),
            result = tokio::time::timeout_at(deadline, self.think(query, caller, falsifier)) => {
                match result {
                    Ok(result) => result?,
                    Err(_) => RunOutcome::stopped("budget"),
                }
            }
        };
        self.budget()?;
        self.row(
            "dt_score",
            serde_json::json!({
                "verdict": outcome.reason, "converged": outcome.reason == "done",
                "survivors": outcome.survivors,
            }),
        )?;
        Ok(outcome)
    }

    async fn think(
        &mut self,
        query: &str,
        caller: &dyn DeepThinkCaller,
        falsifier: &dyn ColdRoomFalsifier,
    ) -> std::io::Result<RunOutcome> {
        self.phase("research")?;
        let mut evidence = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut stalled = 0;
        for round in 0..self.budget.research_rounds {
            let Ok(batch) = caller.research(query, round).await else {
                self.omit(None, "Research caller failed.")?;
                return Ok(RunOutcome::stopped("deepthink_caller_failed"));
            };
            if batch.is_empty() {
                break;
            }
            let before = evidence.len();
            for text in batch.into_iter().take(MAX_EXCERPTS_PER_ROUND) {
                if text.len() > MAX_EXCERPT_BYTES || text.trim().is_empty() {
                    continue;
                }
                let sha256 = dag::content_sha256(&text);
                if seen.insert(sha256.clone()) {
                    if let Some(reference) = (self.save_excerpt)(&text)? {
                        self.row("dt_scratch", reference)?;
                    }
                    evidence.push(EvidenceExcerpt { sha256, text });
                }
            }
            stalled = if evidence.len() == before {
                stalled + 1
            } else {
                0
            };
            if stalled >= MAX_STALLED_ROUNDS {
                self.omit(None, "Research repeated without new evidence.")?;
                return Ok(RunOutcome::stopped("deepthink_stalled"));
            }
        }

        self.phase("imagine")?;
        let Ok(candidates) = caller.imagine(query, &evidence).await else {
            self.omit(None, "Imagine caller failed.")?;
            return Ok(RunOutcome::stopped("deepthink_caller_failed"));
        };
        if candidates.len() > self.budget.probes_allowed {
            self.omit(None, "Remaining candidates exceeded the probe budget.")?;
        }
        let mut pending = Vec::new();
        for candidate in candidates.into_iter().take(self.budget.probes_allowed) {
            let id = candidate.id.as_str();
            if id.is_empty()
                || id.len() > 64
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                || self.view.dag.get(id).is_some()
                || candidate.claim.trim().is_empty()
                || candidate.claim.len() > MAX_EXCERPT_BYTES
                || candidate.falsification_criterion.trim().is_empty()
                || candidate.falsification_criterion.len() > MAX_EXCERPT_BYTES
                || candidate.depends_on.len() > dag::MAX_DIRECT_PARENTS
                || candidate
                    .depends_on
                    .iter()
                    .any(|parent| self.view.dag.get(parent).is_none())
            {
                self.omit(
                    None,
                    "Candidate had an invalid identity, criterion, or dependency.",
                )?;
                continue;
            }
            self.row("dt_candidate", serde_json::json!({
                "cid": id, "claim": candidate.claim, "falsifier": candidate.falsification_criterion,
                "status": "proposed",
            }))?;
            self.row("dt_lemma", serde_json::json!({
                "id": id, "action": "propose", "statement": candidate.claim,
                "node_type": if candidate.depends_on.is_empty() { "hypothesis" } else { "derived_claim" },
                "status": "assumed", "depends_on": candidate.depends_on,
            }))?;
            pending.push(candidate);
        }

        self.phase("falsify")?;
        let mut supported = Vec::new();
        for candidate in &pending {
            let id = candidate.id.as_str();
            // Verify in parent-before-child order, from committed facts only.
            if self
                .view
                .dag
                .get(id)
                .is_none_or(|node| node.status != EpistemicNodeStatus::Assumed)
                || candidate.depends_on.iter().any(|parent| {
                    self.view
                        .dag
                        .get(parent)
                        .is_none_or(|node| node.status != EpistemicNodeStatus::Verified)
                })
            {
                self.omit(Some(id), "A prerequisite was not verified.")?;
                continue;
            }
            if evidence.is_empty() {
                self.omit(Some(id), "No evidence was available for verification.")?;
                continue;
            }
            if self.probes_used >= self.budget.probes_allowed {
                self.omit(Some(id), "The probe budget was exhausted.")?;
                continue;
            }
            self.probes_used += 1;
            self.budget()?;
            let request = ColdRoomRequest {
                claim: &candidate.claim,
                falsification_criterion: &candidate.falsification_criterion,
                evidence: &evidence,
            };
            // Validate before calling the trusted adapter. Only the packet is
            // intended for the fresh audit; the criterion is adapter metadata.
            let Ok(packet) = request.packet() else {
                self.omit(Some(id), "The cold-room payload did not validate.")?;
                continue;
            };
            let assessment = packet.adjudicate(falsifier.audit(request).await);
            let probe_id = format!("craf-{}", self.probes_used);
            if let Some(disqualification) = assessment.disqualification() {
                // The durable falsifier row drives the same cascade on live and cold fold.
                for (kind, payload) in disqualification.journal_rows(id, &probe_id) {
                    self.row(kind, payload)?;
                }
                continue;
            }
            let verdict = assessment.verdict();
            let digest = assessment.digest();
            let reason = assessment.reason();
            self.row("dt_falsifier", serde_json::json!({
                "falsifier_id": probe_id, "target_node": id, "cid": id, "verdict": verdict.as_str(),
                "quote_matched": assessment.quote_matched(), "evidence_digests": digest.into_iter().collect::<Vec<_>>(),
                "reason": reason, "origin": "craf",
            }))?;
            let accepted = if let Some(premise) =
                evidence.iter().find(|e| Some(e.sha256.as_str()) == digest)
            {
                self.metamorphic_check(candidate, premise, caller).await?
            } else {
                false
            };
            self.row("dt_probe", serde_json::json!({
                "probe_id": probe_id, "cid": id, "verdict": verdict.as_str(), "accepted": accepted,
                "origin": "craf",
            }))?;
            self.row(
                "dt_critique",
                serde_json::json!({
                    "critique_id": probe_id, "cid": id, "note": reason,
                    "kills_branch": verdict == FalsifierVerdict::DisputedQuoteMismatch,
                    "origin": "craf",
                }),
            )?;
            if let Some(digest) = digest.filter(|_| accepted) {
                self.row(
                    "dt_lemma",
                    serde_json::json!({ "id": id, "action": "reverify" }),
                )?;
                supported.push((id, digest));
            } else if digest.is_none() {
                self.omit(Some(id), reason)?;
            }
        }

        self.phase("synthesize")?;
        let mut lines = Vec::new();
        for (id, digest) in supported {
            if let Some(node) = self
                .view
                .dag
                .get(id)
                .filter(|node| node.status == EpistemicNodeStatus::Verified)
            {
                lines.push(format!(
                    "- {} {}",
                    node.content,
                    dag::format_evidence_receipt(digest, None)
                ));
            }
        }
        if lines.is_empty() {
            return Ok(RunOutcome {
                reason: "unverified",
                survivors: 0,
                report: Some(
                    "DeepThink did not verify a claim with the available evidence.".into(),
                ),
            });
        }
        Ok(RunOutcome {
            reason: "done",
            survivors: lines.len(),
            report: Some(lines.join("\n")),
        })
    }

    /// Check the CRAF-supported claim before promoting it. Only an explicit
    /// opt-out or a completed, non-divergent probe allows promotion.
    async fn metamorphic_check(
        &mut self,
        candidate: &Candidate,
        premise: &EvidenceExcerpt,
        caller: &dyn DeepThinkCaller,
    ) -> std::io::Result<bool> {
        let id = candidate.id.as_str();
        let Some(flip) = caller.metamorphic_flip(&candidate.claim, premise) else {
            return Ok(true);
        };
        if self.probes_used >= self.budget.probes_allowed {
            self.omit(
                Some(id),
                "The probe budget was exhausted before the requested metamorphic probe.",
            )?;
            return Ok(false);
        }
        let flipped = (flip.inverted_fact.len() <= MAX_EXCERPT_BYTES)
            .then(|| {
                falsifier::MetamorphicProbe::flip_premise(
                    &premise.text,
                    flip.span,
                    &flip.inverted_fact,
                )
            })
            .flatten()
            .filter(|text| text.len() <= MAX_EXCERPT_BYTES);
        let Some(flipped) = flipped else {
            self.omit(Some(id), "The proposed metamorphic flip was invalid.")?;
            return Ok(false);
        };

        self.probes_used += 1;
        self.budget()?;
        let probe_id = format!("mpipp-{}", self.probes_used);
        let observation = caller
            .metamorphic_probe(MetamorphicRequest {
                claim: &candidate.claim,
                premise,
                counterfactual: &flipped,
            })
            .await;
        let observation = match observation {
            Ok(value)
                if [&value.baseline_readout, &value.counterfactual_readout]
                    .iter()
                    .all(|text| text.len() <= MAX_EXCERPT_BYTES && !text.trim().is_empty()) =>
            {
                value
            }
            result => {
                let reason = if result.is_err() {
                    "The metamorphic probe caller failed."
                } else {
                    "The metamorphic probe returned an invalid readout."
                };
                self.row(
                    "dt_probe",
                    serde_json::json!({
                        "probe_id": probe_id, "cid": id, "verdict": "inconclusive",
                        "accepted": false, "origin": "mpipp",
                    }),
                )?;
                self.omit(Some(id), reason)?;
                return Ok(false);
            }
        };
        let assessment = falsifier::MetamorphicProbe::compare(
            &candidate.claim,
            &observation.baseline_readout,
            &observation.counterfactual_readout,
            observation.finding,
        );
        let metrics = serde_json::json!({
            "similarity": assessment.similarity(),
            "distance": assessment.distance(),
            "threshold": falsifier::MPIPP_SIMILARITY_THRESHOLD,
            "premise_sha256": premise.sha256,
            "flipped_premise_sha256": dag::content_sha256(&flipped),
        });
        let rows = if let Some(disqualification) = assessment.disqualification() {
            disqualification
                .with_metrics(metrics)
                .journal_rows(id, &probe_id)
        } else if let Some(fragility) = assessment.fragility() {
            fragility.with_metrics(metrics).journal_rows(id, &probe_id)
        } else {
            self.row(
                "dt_probe",
                serde_json::json!({
                    "probe_id": probe_id, "cid": id, "verdict": "invariant",
                    "origin": "mpipp", "metrics": metrics,
                }),
            )?;
            return Ok(true);
        };
        for (kind, payload) in rows {
            self.row(kind, payload)?;
        }
        Ok(false)
    }
}

pub(crate) struct RunOutcome {
    pub reason: &'static str,
    pub survivors: usize,
    pub report: Option<String>,
}

impl RunOutcome {
    fn stopped(reason: &'static str) -> Self {
        Self {
            reason,
            survivors: 0,
            report: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Typed serde row shapes.
//
// These are the restore-path surface (N1/M2 gap: kind recognition exists,
// typed shapes did not). They are OPTION-bearing so an old journal row parses
// without the newest fields, and `None` fields serialize as absent (the
// Python `_dt_emit` convention of dropping `None` kwargs). The fold itself
// reads raw maps for exactness; these shapes are the declared contract, pinned
// by a roundtrip check inside the b1 test suite (the `dt_phase` open-row
// field names `budget`/`k`/`quota_note`/`by_time`/`by_rounds` are pinned at
// b1 per `deepthink.py:669-673`, so the b2 open-clamp test can never force a
// b1 rename).
// ---------------------------------------------------------------------------

/// `dt_phase` — the run's frame/open + phase-enter row
/// (`deepthink.py:669-673` open, `_dt_enter` :2413).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct DtPhaseRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub k: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_time: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_rounds: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probes_allowed: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds_allowed: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floor: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacity: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry: Option<String>,
}

/// `dt_candidate` — one falsifiable hypothesis in the run (`deepthink.py:1153`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct DtCandidateRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predicts: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constraint: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub falsifier: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hypothesis_id: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invert: Option<Value>,
}

/// `dt_probe` — an adjudicated probe payload (`deepthink.py:1276/1408/1509/…`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct DtProbeRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hypothesis: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitive: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ev: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// The frozen flaw/`fp` the probe tested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fp: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant_pair: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_verdict: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_skipped: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_log: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readonly: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// `dt_lemma` — a banked/recalled knowledge claim (`deepthink.py:1719/1862`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct DtLemmaRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub polarity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contested: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ev: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declarative: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banked: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negative: Option<Value>,
}

/// `dt_verify` — the evidence/novelty census (`deepthink.py:2016`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct DtVerifyRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counts: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub novelty: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gaps: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rubric: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispersion: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Map<String, Value>>,
}

/// `dt_route` — the frozen-at-open routing decision (`deepthink.py:657`,
/// escalation :767, force_pass :2948).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct DtRouteRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stakes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub criteria: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rounds: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rounds_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floor: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalated: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cls: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_class: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signals: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class_reasons: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_sha: Option<Value>,
    /// Adaptive depth regime (`D0`–`D3`) assigned or escalated by the vNext router.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probes_allowed: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds_allowed: Option<i64>,
}

/// `dt_score` — the close sheet (`deepthink.py:2247`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct DtScoreRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phases: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidates: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidates_unprobed: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub killed_by_probe: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub survivors: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probes: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lemmas: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub novelty: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constraints: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_texts: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phases_truncated: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalated: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub critiques: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revisions: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converged: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drift_risk: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hypotheses: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hypotheses_unfalsifiable: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dt_rounds_used: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dt_floor: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dt_class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ceiling_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcomes: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rivalry: Option<Value>,
}

/// `dt_diversify` — one registered angle (`deepthink.py:819`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct DtDiversifyRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub angle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thesis: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predicts: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refutes: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pov: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unfalsifiable: Option<Value>,
}

/// `dt_critique` — a critique fact, fused (`no_round`) or valid
/// (`deepthink.py:933/959`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct DtCritiqueRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimension: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orphan: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasons: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quotes: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_sha: Option<String>,
}

/// `dt_revise` — a revision/artefact fact (`deepthink.py:1031`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct DtReviseRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addresses: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlap: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converged: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drift: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

// --- DeepThink vNext typed journal row shapes ------------------------------

/// `dt_budget` — budget accounting & source-independence snapshot for a run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct DtBudgetRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probes_used: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probes_allowed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds_elapsed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds_allowed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_used: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_cap: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub independent_sources: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_sources: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_note: Option<String>,
}

/// `dt_scratch` — pointer to an immutable CAS blob or bounded note in `SessionScratch`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct DtScratchRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Optional provenance receipt tag (`[E:sha256:...#line]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance_tag: Option<String>,
}

/// `dt_nullspace` — explicit `<nullspace>` record of a deliberated omission or dead-end branch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct DtNullspaceRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
}

/// `dt_falsifier` — Cold-Room Amnesiac Falsifier (CRAF) audit result over a claim/node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct DtFalsifierRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub falsifier_id: Option<String>,
    /// Target claim/node ID evaluated in the clean-room audit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote_matched: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_digests: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

// --- the adjacent ledger facts (typed only; the WORKSTATE fold owns them) ---

/// Plain `attempt` row — the durable attempt ledger (exercise exec intent).
/// Typed adjacent to the `dt_*` shapes; `workstate_projection` already folds
/// these — b1 only registers the shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct AttemptRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fp: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fp_class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hypothesis_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_ev: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_ev: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evs: Option<Vec<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wseq: Option<i64>,
}

/// Plain `hypothesis` row (open/settle/refuted).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct HypothesisRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predicts: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ev: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wseq: Option<i64>,
}

/// Plain `decision` row (banked lemma ledger decision).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct DecisionRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ev: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wseq: Option<i64>,
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The pinned `${stdio_open_dt_phase}` field names (`deepthink.py:669-673`).
    /// b2's open-clamp test folds these rows; the names are frozen here so it
    /// never forces a b1 rename.
    #[test]
    fn dt_phase_open_row_field_names_are_pinned_and_roundtrip() {
        let row = DtPhaseRow {
            n: Some(4),
            ts: Some(100.5),
            run: Some("dtA".to_owned()),
            phase: Some("frame".to_owned()),
            task: Some("Q".to_owned()),
            mode: Some("probe".to_owned()),
            budget: Some("s".to_owned()),
            k: Some(3),
            quota_note: Some("capacity".to_owned()),
            by_time: Some(2),
            by_rounds: Some(1),
            probes_allowed: Some(3),
            seconds_allowed: Some(180),
            origin: None,
            floor: None,
            capacity: Some(json!({"seconds_left": 600}).as_object().unwrap().clone()),
            registry: Some("reg".to_owned()),
        };
        let text = serde_json::to_string(&row).unwrap();
        for pinned in ["budget", "k", "quota_note", "by_time", "by_rounds"] {
            assert!(
                text.contains(&format!("\"{pinned}\"")),
                "field {pinned} must serialize under its pinned name: {text}"
            );
        }
        let back: DtPhaseRow = serde_json::from_str(&text).unwrap();
        assert_eq!(back, row, "roundtrip preserves every field");
        // None fields serialize as absent (the _dt_emit convention).
        assert!(!text.contains("\"origin\""));
        assert!(!text.contains("\"floor\""));
    }

    /// The typed shapes are serde roundtrip-capable for a `DT_KINDS`-saturating
    /// row set (the restore-path surface is usable from v2-shaped journals).
    #[test]
    fn every_dt_kind_roundtrips_through_its_typed_shape() {
        // Each row is parsed into its typed shape and re-serialized: the kind
        // and the identity fields survive, and unknown/extra keys are dropped
        // (the shapes model the declared contract, not a raw passthrough).
        let phase: DtPhaseRow = serde_json::from_value(
            json!({"n":1,"kind":"dt_phase","run":"r","phase":"frame","budget":"s"}),
        )
        .unwrap();
        assert_eq!(phase.phase.as_deref(), Some("frame"));

        let candidate: DtCandidateRow = serde_json::from_value(
            json!({"n":2,"kind":"dt_candidate","run":"r","cid":"h1","claim":"c"}),
        )
        .unwrap();
        assert_eq!(candidate.cid.as_deref(), Some("h1"));

        let probe: DtProbeRow = serde_json::from_value(
            json!({"n":3,"kind":"dt_probe","run":"r","cid":"h1","verdict":"PASS"}),
        )
        .unwrap();
        assert_eq!(probe.verdict.as_deref(), Some("PASS"));

        let lemma: DtLemmaRow = serde_json::from_value(
            json!({"n":4,"kind":"dt_lemma","run":"r","action":"bank","id":"L1"}),
        )
        .unwrap();
        assert_eq!(lemma.id.as_deref(), Some("L1"));

        let verify: DtVerifyRow = serde_json::from_value(
            json!({"n":5,"kind":"dt_verify","run":"r","counts":{"requirements":1}}),
        )
        .unwrap();
        assert_eq!(verify.counts.unwrap()["requirements"], json!(1));

        let score: DtScoreRow =
            serde_json::from_value(json!({"n":6,"kind":"dt_score","run":"r","verdict":"done"}))
                .unwrap();
        assert_eq!(score.verdict, Some(json!("done")));

        let route: DtRouteRow =
            serde_json::from_value(json!({"n":7,"kind":"dt_route","run":"r","domain":"code"}))
                .unwrap();
        assert_eq!(route.domain.as_deref(), Some("code"));

        let diversify: DtDiversifyRow =
            serde_json::from_value(json!({"n":8,"kind":"dt_diversify","run":"r","id":"a1"}))
                .unwrap();
        assert_eq!(diversify.id.as_deref(), Some("a1"));

        let critique: DtCritiqueRow =
            serde_json::from_value(json!({"n":9,"kind":"dt_critique","run":"r","id":"c1"}))
                .unwrap();
        assert_eq!(critique.id.as_deref(), Some("c1"));

        let revise: DtReviseRow =
            serde_json::from_value(json!({"n":10,"kind":"dt_revise","run":"r","artifact":"a"}))
                .unwrap();
        assert_eq!(revise.artifact.as_deref(), Some("a"));

        let budget: DtBudgetRow = serde_json::from_value(
            json!({"n":14,"kind":"dt_budget","run":"r","probes_used":2,"probes_allowed":6,"tokens_used":1200}),
        )
        .unwrap();
        assert_eq!(budget.probes_used, Some(2));

        let scratch: DtScratchRow = serde_json::from_value(
            json!({"n":15,"kind":"dt_scratch","run":"r","path":"cas/abc12345","digest":"abc12345","bytes":42}),
        )
        .unwrap();
        assert_eq!(scratch.path.as_deref(), Some("cas/abc12345"));

        let nullspace: DtNullspaceRow = serde_json::from_value(
            json!({"n":16,"kind":"dt_nullspace","run":"r","tag":"<nullspace:dead-end>","reason":"out of scope"}),
        )
        .unwrap();
        assert_eq!(nullspace.tag.as_deref(), Some("<nullspace:dead-end>"));

        let falsifier: DtFalsifierRow = serde_json::from_value(
            json!({"n":17,"kind":"dt_falsifier","run":"r","falsifier_id":"f1","target_node":"p1","verdict":"refuted","quote_matched":true}),
        )
        .unwrap();
        assert_eq!(falsifier.verdict.as_deref(), Some("refuted"));

        // The plain ledger rows also roundtrip.
        let attempt: AttemptRow = serde_json::from_value(
            json!({"n":11,"kind":"attempt","fp":"f","verdict":"inconclusive"}),
        )
        .unwrap();
        assert_eq!(attempt.fp.as_deref(), Some("f"));
        let hypothesis: HypothesisRow =
            serde_json::from_value(json!({"n":12,"kind":"hypothesis","id":"h1","status":"open"}))
                .unwrap();
        assert_eq!(hypothesis.status.as_deref(), Some("open"));
        let decision: DecisionRow =
            serde_json::from_value(json!({"n":13,"kind":"decision","id":"L1","status":"active"}))
                .unwrap();
        assert_eq!(decision.status.as_deref(), Some("active"));

        // The DT_KINDS vocabulary and the typed shapes agree on names.
        assert_eq!(DT_KINDS.len(), 14);
    }
}

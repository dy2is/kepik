//! The `DtRun` run model and its pure journal fold.
//!
//! Exact port of `kern/engine/deepthink.py` class `DtRun` (`:100`), the
//! `fold` classmethod (`:247`) and `_absorb` (`:268`). The run is a PURE fold
//! of the journal (I1): cold start == crash resume == hot reload, because
//! there is no other place the run lives. The "live" hygiene state that closes
//! the sheet elsewhere (`_dt_close_run`) is session-owned and deliberately
//! absent here — b1 folds the run; the close-time sheet computation lives with
//! the M8b score spine (b2).

use super::dag::{EpistemicDag, EpistemicNodeStatus, EpistemicNodeType, NewEpistemicNode};
use super::{
    payload_of, py_float_truthy, py_int, py_int_coerce, py_str, py_str_truthy, py_truthy,
    DepthRegime, FalsifierVerdict,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// Folded pointer to an immutable `SessionScratch` CAS blob or bounded note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ScratchRef {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance_tag: Option<String>,
    pub ev: i64,
}

/// Folded `<nullspace>` record of an explicitly deliberated omission or dead-end branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct NullspaceEntry {
    pub tag: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    pub ev: i64,
}

/// Folded Cold-Room Amnesiac Falsifier (CRAF) verdict record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FalsifierRecord {
    pub falsifier_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cid: Option<String>,
    pub verdict: FalsifierVerdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote_matched: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_digests: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub ev: i64,
}

/// Folded vNext budget snapshot from `dt_budget` rows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BudgetSnapshot {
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

/// One DeepThink run folded from its `dt_*` journal rows. Field-by-field
/// mirror of the oracle dataclass (`deepthink.py:99-374`).
#[derive(Debug, Clone)]
pub(crate) struct DtRun {
    pub run: String,
    pub task: String,
    pub mode: String,
    pub budget: String,
    pub phase: String,
    pub phases: Vec<String>,
    pub k: i64,
    pub quota_note: String,
    pub capacity: Map<String, Value>,
    pub probes_allowed: i64,
    pub seconds_allowed: i64,
    pub opened_ts: f64,
    pub opened_ev: i64,
    pub last_ev: i64,
    pub closed: bool,
    pub truncated: i64,
    pub registry: String,
    /// cid -> candidate fact map (insertion order preserved).
    pub candidates: Map<String, Value>,
    /// Adjudicated probe payloads (envelope stripped).
    pub probes: Vec<Value>,
    pub lemma_counts: Map<String, Value>,
    pub lemma_ids: Vec<String>,
    pub evidence: Map<String, Value>,
    pub novelty: Map<String, Value>,
    pub sheet: Map<String, Value>,
    // ---- v2 text spine ----
    pub domain: String,
    pub effort: String,
    pub escalated: bool,
    pub stakes: String,
    pub criteria: Vec<String>,
    /// aid -> angle fact map (insertion order preserved).
    pub angles: Map<String, Value>,
    /// Every `dt_critique` event (envelope stripped).
    pub critiques: Vec<Value>,
    /// Every `dt_revise` event (envelope stripped).
    pub revisions: Vec<Value>,
    pub artifact: String,
    pub converged: bool,
    // ---- v3 ----
    pub origin: String,
    pub floor: i64,
    // ---- vNext ----
    /// Adaptive depth regime (`D0`–`D3`), monotonically non-decreasing across escalations.
    pub depth_regime: Option<DepthRegime>,
    /// Ordered `SessionScratch` CAS blob / note pointers recorded by `dt_scratch`.
    pub scratch_refs: Vec<ScratchRef>,
    /// Ordered `<nullspace>` deliberated omission records from `dt_nullspace`.
    pub nullspace_tags: Vec<NullspaceEntry>,
    /// Ordered Cold-Room Amnesiac Falsifier (CRAF) audit outcomes from `dt_falsifier`.
    pub falsifiers: Vec<FalsifierRecord>,
    /// Latest budget/source-independence telemetry snapshot from `dt_budget`.
    pub budget_snapshot: BudgetSnapshot,
    /// Purely folded Cryptographic Epistemic Dependency DAG (CED-DAG).
    pub dag: EpistemicDag,
}

impl Default for DtRun {
    /// `DtRun()` default constructor (`deepthink.py:100-144`).
    fn default() -> Self {
        DtRun {
            run: String::new(),
            task: String::new(),
            mode: "probe".to_owned(),
            budget: "s".to_owned(),
            phase: "frame".to_owned(),
            phases: Vec::new(),
            k: 0,
            quota_note: String::new(),
            capacity: Map::new(),
            probes_allowed: 0,
            seconds_allowed: 0,
            opened_ts: 0.0,
            opened_ev: 0,
            last_ev: 0,
            closed: false,
            truncated: 0,
            registry: String::new(),
            candidates: Map::new(),
            probes: Vec::new(),
            lemma_counts: Map::new(),
            lemma_ids: Vec::new(),
            evidence: Map::new(),
            novelty: Map::new(),
            sheet: Map::new(),
            domain: "code".to_owned(),
            effort: String::new(),
            escalated: false,
            stakes: String::new(),
            criteria: Vec::new(),
            angles: Map::new(),
            critiques: Vec::new(),
            revisions: Vec::new(),
            artifact: String::new(),
            converged: false,
            origin: "manual".to_owned(),
            floor: 0,
            depth_regime: None,
            scratch_refs: Vec::new(),
            nullspace_tags: Vec::new(),
            falsifiers: Vec::new(),
            budget_snapshot: BudgetSnapshot::default(),
            dag: EpistemicDag::new(),
        }
    }
}

impl DtRun {
    pub fn new(run: String) -> Self {
        // `cls(run=rid)` over the dataclass default constructor.
        DtRun {
            run,
            ..Self::default()
        }
    }

    // ---- derived facts (`deepthink.py:146-243`) --------------------------

    /// `len(self.probes)`.
    pub fn probes_used(&self) -> usize {
        self.probes.len()
    }

    /// `max(0, allowance - probes_used)` with saturation for malformed
    /// negative allowances and very large probe counts.
    pub fn probes_left(&self) -> i64 {
        self.probes_allowed
            .saturating_sub(i64::try_from(self.probes_used()).unwrap_or(i64::MAX))
            .max(0)
    }

    /// `elapsed_s()` with the clock injected (`now` replaces `time.time()`);
    /// `0.0` before the run was opened (`deepthink.py:154-157`).
    pub fn elapsed_s(&self, now: f64) -> f64 {
        if self.opened_ts == 0.0 {
            return 0.0;
        }
        (now - self.opened_ts).max(0.0)
    }

    /// `seconds_left()` (`deepthink.py:159-162`): `int()` truncates toward
    /// zero, floor 0.
    pub fn seconds_left(&self, now: f64) -> i64 {
        if self.seconds_allowed == 0 {
            return 0;
        }
        ((self.seconds_allowed as f64 - self.elapsed_s(now)).trunc() as i64).max(0)
    }

    /// `budget_exhausted()` (`deepthink.py:175-182`): which axis of the RUN's
    /// own budget ran out (`""` when none). Probes first, then time.
    pub fn budget_exhausted(&self, now: f64) -> String {
        if self.probes_allowed != 0 && self.probes_used() as i64 >= self.probes_allowed {
            return format!(
                "probe budget {}/{}",
                self.probes_used(),
                self.probes_allowed
            );
        }
        if self.seconds_allowed != 0 && self.elapsed_s(now) >= self.seconds_allowed as f64 {
            return format!(
                "time budget {}s/{}s",
                self.elapsed_s(now) as i64,
                self.seconds_allowed
            );
        }
        String::new()
    }

    /// `str(hypothesis or cid or "")` over every probe.
    pub fn probed_cids(&self) -> HashSet<String> {
        self.probes
            .iter()
            .map(|p| {
                let h = p.get("hypothesis");
                let cid = p.get("cid");
                if h.is_some_and(py_truthy) {
                    py_str(h)
                } else if cid.is_some_and(py_truthy) {
                    py_str(cid)
                } else {
                    String::new()
                }
            })
            .collect()
    }

    /// The hypothesis IDs of probes with an explicit boolean acceptance.
    pub fn accepted_cids(&self) -> HashSet<String> {
        self.probes
            .iter()
            .filter(|p| p.get("accepted").and_then(Value::as_bool) == Some(true))
            .map(|p| {
                let h = p.get("hypothesis");
                let cid = p.get("cid");
                if h.is_some_and(py_truthy) {
                    py_str(h)
                } else if cid.is_some_and(py_truthy) {
                    py_str(cid)
                } else {
                    String::new()
                }
            })
            .collect()
    }

    /// `candidates_unprobed()`: candidates never probed.
    pub fn candidates_unprobed(&self) -> usize {
        let probed = self.probed_cids();
        self.candidates
            .keys()
            .filter(|cid| !probed.contains(cid.as_str()))
            .count()
    }

    /// `constraint_families()`: each candidate's truthy `constraint`.
    pub fn constraint_families(&self) -> Vec<String> {
        self.candidates
            .values()
            .filter(|c| c.get("constraint").is_some_and(py_truthy))
            .map(|c| py_str(c.get("constraint")))
            .collect()
    }

    /// `candidate_texts()`: each candidate's `str(claim or "")`.
    pub fn candidate_texts(&self) -> Vec<String> {
        self.candidates
            .values()
            .map(|c| py_str_truthy(c.get("claim")))
            .collect()
    }

    /// `angle_texts()`: each angle's truthy `thesis`/`angle` (`str(... or "")`).
    pub fn angle_texts(&self) -> Vec<String> {
        self.angles
            .values()
            .map(|a| {
                let thesis = a.get("thesis");
                let angle = a.get("angle");
                let chosen = thesis
                    .filter(|value| py_truthy(value))
                    .or_else(|| angle.filter(|value| py_truthy(value)));
                // Python `str(a.get("thesis") or a.get("angle") or "")`: both
                // falsy renders "" — never `py_str(None)`'s "None".
                py_str_truthy(chosen)
            })
            .collect()
    }

    /// `valid_critiques()`: critiques that opened a round (not orphan, not
    /// capacity-fused).
    pub fn valid_critiques(&self) -> Vec<&Value> {
        self.critiques
            .iter()
            .filter(|c| {
                !c.get("orphan").is_some_and(py_truthy)
                    && py_str_truthy(c.get("status")) != "no_round"
            })
            .collect()
    }

    /// `addressed_critiques()`: critique ids named by any revision's
    /// `addresses` list, preserving first-addressed order.
    pub fn addressed_critiques(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for revision in &self.revisions {
            if let Some(Value::Array(items)) = revision.get("addresses") {
                for item in items {
                    let address = py_str(Some(item));
                    if seen.insert(address.clone()) {
                        out.push(address);
                    }
                }
            }
        }
        out
    }

    /// `rounds_used()`: count distinct positive integer round numbers on
    /// valid critiques. Unlike the historical row-count fold, this prevents
    /// malformed/orphan/duplicate rows from satisfying a completion floor.
    /// Only a producer may authorize a critique round; this read-only fold
    /// never creates one.
    pub fn rounds_used(&self) -> usize {
        let mut seen = HashSet::new();
        self.valid_critiques()
            .into_iter()
            .filter_map(|critique| critique.get("round").and_then(Value::as_i64))
            .filter(|round| *round >= 1)
            .filter(|round| seen.insert(*round))
            .count()
    }

    /// `critique_unaddressed()`: valid critiques no revision ever named, PLUS
    /// the capacity-fused (`no_round`) ones — a critique the round budget
    /// refused can never be answered, so it stays counted, never silent.
    /// Orphans are excluded: they were rejected, not left pending.
    pub fn critique_unaddressed(&self) -> Vec<String> {
        let done = self.addressed_critiques();
        let done_set: HashSet<String> = done.into_iter().collect();
        let mut out: Vec<String> = Vec::new();
        for c in &self.critiques {
            if c.get("orphan").is_some_and(py_truthy) {
                continue;
            }
            let cid = py_str_truthy(c.get("id"));
            if py_str_truthy(c.get("status")) == "no_round" || !done_set.contains(&cid) {
                out.push(cid);
            }
        }
        out
    }

    /// `hypotheses_unfalsifiable()`.
    pub fn hypotheses_unfalsifiable(&self) -> usize {
        self.angles
            .values()
            .filter(|a| a.get("unfalsifiable").is_some_and(py_truthy))
            .count()
    }

    /// `revision_rounds()`: revisions answering at least one VALID critique.
    pub fn revision_rounds(&self) -> usize {
        let valid: HashSet<String> = self
            .valid_critiques()
            .iter()
            .map(|c| py_str_truthy(c.get("id")))
            .collect();
        self.revisions
            .iter()
            .filter(|r| {
                matches!(r.get("addresses"), Some(Value::Array(items))
                    if items.iter().any(|a| valid.contains(&py_str(Some(a)))))
            })
            .count()
    }

    /// `drift_risk()`.
    pub fn drift_risk(&self) -> bool {
        self.revisions
            .iter()
            .any(|r| r.get("drift").is_some_and(py_truthy))
    }

    // ---- fold ------------------------------------------------------------

    /// `DtRun.fold(events)` (`deepthink.py:247-266`): journal rows (as
    /// `&[Value]`) -> every run of the session, in first-seen order. The
    /// exact provenance of `slate_legacy::fold_deepthink_runs(&[Value])`.
    pub fn fold(events: &[Value]) -> Vec<DtRun> {
        let mut runs: Vec<DtRun> = Vec::new();
        let mut order: Vec<String> = Vec::new();
        for event in events {
            let Some(object) = event.as_object() else {
                continue;
            };
            let kind = object.get("kind").and_then(Value::as_str).unwrap_or("");
            if !super::DT_KINDS.contains(&kind) {
                continue;
            }
            let run_id = py_str_truthy(object.get("run"));
            if run_id.is_empty() {
                continue;
            }
            let index = match order.iter().position(|existing| existing == &run_id) {
                Some(index) => index,
                None => {
                    order.push(run_id.clone());
                    runs.push(DtRun::new(run_id));
                    runs.len() - 1
                }
            };
            runs[index].absorb(object);
        }
        runs
    }

    /// `_absorb(ev)` (`deepthink.py:268-372`). Kept field-by-field exact to
    /// the oracle; Python tuple iteration over a fixed `("task", "mode", ...)`
    /// becomes a helper that flips flags, mirroring `_dt_enter`'s same loop.
    pub(super) fn absorb(&mut self, object: &Map<String, Value>) {
        let kind = object.get("kind").and_then(Value::as_str).unwrap_or("");
        let n = py_int_coerce(object.get("n"));
        self.last_ev = self.last_ev.max(n);

        match kind {
            "dt_phase" => {
                let phase = py_str_truthy(object.get("phase"));
                if !phase.is_empty() {
                    self.phase = phase.clone();
                    if !self.phases.contains(&phase) {
                        self.phases.push(phase);
                    }
                }
                for field in ["task", "mode", "budget", "quota_note", "registry"] {
                    if object.get(field).is_some_and(py_truthy) {
                        let value = py_str(object.get(field));
                        self.set_str(field, value);
                    }
                }
                for field in ["k", "probes_allowed", "seconds_allowed", "truncated"] {
                    if let Some(int_value) = py_int(object.get(field)) {
                        self.set_int(field, int_value);
                    }
                }
                if object.get("origin").is_some_and(py_truthy) {
                    self.origin = py_str(object.get("origin"));
                }
                if let Some(int_value) = py_int(object.get("floor")) {
                    self.floor = self.floor.max(int_value);
                }
                if object.get("capacity").is_some_and(|v| v.is_object()) {
                    self.capacity = object.get("capacity").unwrap().as_object().unwrap().clone();
                }
                if let Some(depth) = object
                    .get("depth")
                    .and_then(Value::as_str)
                    .and_then(DepthRegime::parse)
                {
                    self.update_depth_regime(depth);
                }
                if self.opened_ts == 0.0 {
                    self.opened_ts = py_float_truthy(object.get("ts"));
                    self.opened_ev = n;
                }
            }
            "dt_candidate" => {
                let cid = py_str_truthy(object.get("cid"));
                if !cid.is_empty() {
                    // `setdefault(cid, {"cid": cid})`: the record keeps its own
                    // `cid` key even when the event never re-sends it.
                    let entry = self.candidates.entry(cid.clone()).or_insert_with(|| {
                        let mut base = Map::new();
                        base.insert("cid".to_owned(), Value::String(cid));
                        Value::Object(base)
                    });
                    if let Some(rec) = entry.as_object_mut() {
                        for field in [
                            "claim",
                            "predicts",
                            "constraint",
                            "status",
                            "why",
                            "falsifier",
                            "hypothesis_id",
                            "evidence",
                        ] {
                            if present_not_null(object, field) {
                                rec.insert(field.to_owned(), object.get(field).unwrap().clone());
                            }
                        }
                    }
                }
            }
            "dt_probe" => self.probes.push(Value::Object(payload_of(object))),
            "dt_lemma" => {
                // The counters the SHEET reads are derived here, from the
                // events, so a rehydrated run reports the same numbers as the
                // live one (I1). An explicit integer field on the event wins
                // over the derivation (lemma int-field-wins).
                let act = py_str_truthy(object.get("action"));
                let act = if act.is_empty() {
                    "bank".to_owned()
                } else {
                    act
                };
                if act != "recall" {
                    self.lemma_counts
                        .entry("banked".to_owned())
                        .and_modify(|v| bump_int(v, 1))
                        .or_insert(Value::from(1));
                    if py_str_truthy(object.get("polarity")) == "negative" {
                        self.lemma_counts
                            .entry("negative".to_owned())
                            .and_modify(|v| bump_int(v, 1))
                            .or_insert(Value::from(1));
                    }
                    if object.get("contested").is_some_and(py_truthy) {
                        self.lemma_counts
                            .entry("contested".to_owned())
                            .and_modify(|v| bump_int(v, 1))
                            .or_insert(Value::from(1));
                    }
                    if object.get("declarative").is_some_and(py_truthy) {
                        self.lemma_counts
                            .entry("declarative".to_owned())
                            .and_modify(|v| bump_int(v, 1))
                            .or_insert(Value::from(1));
                    }
                }
                if object.get("id").is_some_and(py_truthy) {
                    self.lemma_ids.push(py_str(object.get("id")));
                }
                for key in ["banked", "negative", "contested", "declarative"] {
                    if let Some(int_value) = py_int(object.get(key)) {
                        self.lemma_counts
                            .insert(key.to_owned(), Value::from(int_value));
                    }
                }
                self.absorb_dag_from_lemma(object, n);
            }
            "dt_verify" => {
                if object.get("counts").is_some_and(|v| v.is_object()) {
                    self.evidence = object.get("counts").unwrap().as_object().unwrap().clone();
                }
                if object.get("novelty").is_some_and(|v| v.is_object()) {
                    self.novelty = object.get("novelty").unwrap().as_object().unwrap().clone();
                }
            }
            "dt_route" => {
                // FROZEN at open: the first route event fixes domain/effort/
                // stakes/criteria (a later route can only escalate).
                if self.domain.is_empty() || self.domain == "code" {
                    let dom = py_str_truthy(object.get("domain"));
                    if !dom.is_empty() && dom != "code" {
                        self.domain = dom;
                        for field in ["effort", "stakes"] {
                            if object.get(field).is_some_and(py_truthy) {
                                self.set_str(field, py_str(object.get(field)));
                            }
                        }
                        if object.get("criteria").is_some_and(|v| v.is_array()) {
                            self.criteria = object
                                .get("criteria")
                                .unwrap()
                                .as_array()
                                .unwrap()
                                .iter()
                                .map(|c| py_str(Some(c)))
                                .take(8)
                                .collect();
                        }
                    }
                }
                if object.get("escalated").is_some_and(py_truthy) {
                    self.escalated = true;
                }
                if object.get("action").and_then(Value::as_str) == Some("escalate") {
                    self.escalated = true;
                }
                if object.get("origin").is_some_and(py_truthy) {
                    self.origin = py_str(object.get("origin"));
                }
                if let Some(int_value) = py_int(object.get("floor")) {
                    self.floor = self.floor.max(int_value);
                }
                if let Some(depth) = object
                    .get("depth")
                    .and_then(Value::as_str)
                    .and_then(DepthRegime::parse)
                    .or_else(|| {
                        object
                            .get("effort")
                            .and_then(Value::as_str)
                            .and_then(DepthRegime::parse)
                    })
                {
                    let escalated_by_depth = self.update_depth_regime(depth);
                    if escalated_by_depth {
                        self.escalated = true;
                    }
                }
                if let Some(probes_allowed) = py_int(object.get("probes_allowed")) {
                    if self.probes_allowed == 0 || probes_allowed > self.probes_allowed {
                        self.probes_allowed = probes_allowed;
                    }
                }
                if let Some(seconds_allowed) = py_int(object.get("seconds_allowed")) {
                    if self.seconds_allowed == 0 || seconds_allowed > self.seconds_allowed {
                        self.seconds_allowed = seconds_allowed;
                    }
                }
            }
            "dt_diversify" => {
                let aid = py_str_truthy(object.get("id"));
                if !aid.is_empty() {
                    let entry = self.angles.entry(aid.clone()).or_insert_with(|| {
                        let mut base = Map::new();
                        base.insert("id".to_owned(), Value::String(aid));
                        Value::Object(base)
                    });
                    if let Some(rec) = entry.as_object_mut() {
                        for field in [
                            "angle",
                            "thesis",
                            "predicts",
                            "refutes",
                            "pov",
                            "unfalsifiable",
                        ] {
                            if present_not_null(object, field) {
                                rec.insert(field.to_owned(), object.get(field).unwrap().clone());
                            }
                        }
                    }
                }
            }
            "dt_critique" => self.critiques.push(Value::Object(payload_of(object))),
            "dt_revise" => {
                self.revisions.push(Value::Object(payload_of(object)));
                if let Some(Value::Bool(converged)) = object.get("converged") {
                    self.converged = *converged;
                }
                if let Some(Value::String(artifact)) = object.get("artifact") {
                    self.artifact = artifact.clone();
                }
            }
            "dt_score" => {
                self.closed = true;
                self.sheet = payload_of(object);
            }
            "dt_budget" => {
                if let Some(v) = py_u64(object.get("probes_used")) {
                    self.budget_snapshot.probes_used = Some(v);
                }
                if let Some(v) = py_u64(object.get("probes_allowed")) {
                    self.budget_snapshot.probes_allowed = Some(v);
                    if let Ok(signed) = i64::try_from(v) {
                        self.probes_allowed = signed;
                    }
                }
                if let Some(v) = py_u64(object.get("seconds_elapsed")) {
                    self.budget_snapshot.seconds_elapsed = Some(v);
                }
                if let Some(v) = py_u64(object.get("seconds_allowed")) {
                    self.budget_snapshot.seconds_allowed = Some(v);
                    if let Ok(signed) = i64::try_from(v) {
                        self.seconds_allowed = signed;
                    }
                }
                if let Some(v) = py_u64(object.get("tokens_used")) {
                    self.budget_snapshot.tokens_used = Some(v);
                }
                if let Some(v) = py_u64(object.get("token_cap")) {
                    self.budget_snapshot.token_cap = Some(v);
                }
                if let Some(v) =
                    py_u64(object.get("independent_sources")).and_then(|n| u32::try_from(n).ok())
                {
                    self.budget_snapshot.independent_sources = Some(v);
                }
                if let Some(v) =
                    py_u64(object.get("total_sources")).and_then(|n| u32::try_from(n).ok())
                {
                    self.budget_snapshot.total_sources = Some(v);
                }
                if object.get("quota_note").is_some_and(py_truthy) {
                    let note = py_str(object.get("quota_note"));
                    self.quota_note = note.clone();
                    self.budget_snapshot.quota_note = Some(note);
                }
            }
            "dt_scratch" => {
                let path = py_str_truthy(object.get("path"));
                if !path.is_empty() {
                    let digest = opt_truthy_str(object.get("digest"));
                    let bytes = py_u64(object.get("bytes"));
                    let note = opt_truthy_str(object.get("note"));
                    let provenance_tag = opt_truthy_str(object.get("provenance_tag"));
                    self.scratch_refs.push(ScratchRef {
                        path: path.clone(),
                        digest: digest.clone(),
                        bytes,
                        note: note.clone(),
                        provenance_tag: provenance_tag.clone(),
                        ev: n,
                    });
                    if let Some(node_id) = opt_truthy_str(object.get("node_id")) {
                        let content_digest = provenance_tag.or(digest).unwrap_or_default();
                        let _ = self.dag.insert_node(NewEpistemicNode {
                            node_id,
                            node_type: EpistemicNodeType::EvidenceReceipt,
                            status: EpistemicNodeStatus::Verified,
                            content: note.unwrap_or(path),
                            content_digest,
                            dependencies: BTreeSet::new(),
                            created_at_ev: n.max(0) as u64,
                            last_verified_at_ts: py_float_truthy(object.get("ts")),
                            epistemic_half_life_s: py_opt_positive_f64(
                                object.get("epistemic_half_life_s"),
                            ),
                            source_path: opt_truthy_str(object.get("source_path")),
                            source_digest: opt_truthy_str(object.get("source_digest")),
                        });
                    }
                }
            }
            "dt_nullspace" => {
                let tag = py_str_truthy(object.get("tag"));
                let reason = py_str_truthy(object.get("reason"));
                if !tag.is_empty() || !reason.is_empty() {
                    let branch = opt_truthy_str(object.get("branch"));
                    let node_id = opt_truthy_str(object.get("node_id"));
                    self.nullspace_tags.push(NullspaceEntry {
                        tag,
                        branch,
                        reason,
                        node_id,
                        ev: n,
                    });
                }
            }
            "dt_falsifier" => {
                let falsifier_id = py_str_truthy(object.get("falsifier_id"));
                let raw_verdict = py_str_truthy(object.get("verdict"));
                let quote_matched = object.get("quote_matched").and_then(Value::as_bool);
                // CRAF fail-closed rule: an explicit `quote_matched == false` forces
                // `DisputedQuoteMismatch` even if the model self-reported `supported`.
                let verdict = if quote_matched == Some(false) {
                    FalsifierVerdict::DisputedQuoteMismatch
                } else {
                    FalsifierVerdict::parse(&raw_verdict).unwrap_or(FalsifierVerdict::Inconclusive)
                };
                let target_node = opt_truthy_str(object.get("target_node"));
                let cid = opt_truthy_str(object.get("cid"));
                let reason = opt_truthy_str(object.get("reason"));
                let evidence_digests = object
                    .get("evidence_digests")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter(|v| py_truthy(v))
                            .map(|v| py_str(Some(v)))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();

                // Cascade DAG tombstones deterministically when CRAF refutes or disputes a node.
                if let Some(ref target) = target_node {
                    match verdict {
                        FalsifierVerdict::Refuted => {
                            let msg = reason.clone().unwrap_or_else(|| {
                                format!("CRAF falsifier {falsifier_id} refuted")
                            });
                            let _ =
                                self.dag
                                    .invalidate_node(target, EpistemicNodeStatus::Refuted, msg);
                        }
                        FalsifierVerdict::DisputedQuoteMismatch => {
                            let msg = reason.clone().unwrap_or_else(|| {
                                format!("CRAF falsifier {falsifier_id} quote mismatch")
                            });
                            let _ =
                                self.dag
                                    .invalidate_node(target, EpistemicNodeStatus::Stale, msg);
                        }
                        // MPIPP fragility: the claim is not refuted, but it is
                        // refused promotion and every dependent cascades STALE.
                        FalsifierVerdict::Sensitive => {
                            let msg = reason.clone().unwrap_or_else(|| {
                                format!(
                                    "MPIPP falsifier {falsifier_id} below the invariance threshold"
                                )
                            });
                            let _ =
                                self.dag
                                    .invalidate_node(target, EpistemicNodeStatus::Stale, msg);
                        }
                        FalsifierVerdict::Supported | FalsifierVerdict::Inconclusive => {}
                    }
                }

                self.falsifiers.push(FalsifierRecord {
                    falsifier_id,
                    target_node,
                    cid,
                    verdict,
                    quote_matched,
                    evidence_digests,
                    reason,
                    ev: n,
                });
            }
            _ => {}
        }
    }

    /// Monotonically advance `depth_regime` (`D0` < `D1` < `D2` < `D3`).
    /// Returns `true` if an existing regime was escalated upward.
    fn update_depth_regime(&mut self, incoming: DepthRegime) -> bool {
        match self.depth_regime {
            None => {
                self.depth_regime = Some(incoming);
                false
            }
            Some(current) if incoming > current => {
                self.depth_regime = Some(incoming);
                true
            }
            Some(_) => false,
        }
    }

    /// Project CED-DAG state from a `dt_lemma` row when it carries a node id or
    /// invalidation/decay action. Purely derived from journal rows (I1).
    fn absorb_dag_from_lemma(&mut self, object: &Map<String, Value>, n: i64) {
        let act = py_str_truthy(object.get("action"));
        let ts = py_float_truthy(object.get("ts"));

        if act == "source_changed" {
            let source_path = py_str_truthy(object.get("source_path"));
            let new_digest = py_str_truthy(object.get("source_digest"));
            if !source_path.is_empty() && !new_digest.is_empty() {
                self.dag.notify_source_changed(&source_path, &new_digest);
            }
            return;
        }

        let node_id =
            opt_truthy_str(object.get("node_id")).or_else(|| opt_truthy_str(object.get("id")));
        let Some(node_id) = node_id else {
            return;
        };

        if matches!(act.as_str(), "invalidate" | "refute" | "falsify") {
            let status = if act == "invalidate" {
                EpistemicNodeStatus::Invalidated
            } else {
                EpistemicNodeStatus::Refuted
            };
            let reason = opt_truthy_str(object.get("reason"))
                .or_else(|| opt_truthy_str(object.get("statement")))
                .unwrap_or_else(|| format!("dt_lemma action={act}"));
            let _ = self.dag.invalidate_node(&node_id, status, reason);
            return;
        }

        if act == "reverify" {
            let _ =
                self.dag
                    .reverify_node(&node_id, ts, opt_truthy_str(object.get("source_digest")));
            return;
        }

        if act == "recall" {
            return;
        }

        let dependencies: BTreeSet<String> = object
            .get("depends_on")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter(|v| py_truthy(v))
                    .map(|v| py_str(Some(v)))
                    .collect()
            })
            .unwrap_or_default();

        let node_type = object
            .get("node_type")
            .and_then(Value::as_str)
            .and_then(EpistemicNodeType::parse)
            .unwrap_or(if dependencies.is_empty() {
                EpistemicNodeType::Premise
            } else {
                EpistemicNodeType::DerivedClaim
            });

        let status = object
            .get("status")
            .and_then(Value::as_str)
            .and_then(EpistemicNodeStatus::parse)
            .unwrap_or(EpistemicNodeStatus::Verified);

        let content = opt_truthy_str(object.get("statement")).unwrap_or_default();
        let content_digest = opt_truthy_str(object.get("content_digest"))
            .or_else(|| opt_truthy_str(object.get("evidence")))
            .unwrap_or_default();

        let _ = self.dag.insert_node(NewEpistemicNode {
            node_id,
            node_type,
            status,
            content,
            content_digest,
            dependencies,
            created_at_ev: n.max(0) as u64,
            last_verified_at_ts: ts,
            epistemic_half_life_s: py_opt_positive_f64(object.get("epistemic_half_life_s")),
            source_path: opt_truthy_str(object.get("source_path")),
            source_digest: opt_truthy_str(object.get("source_digest")),
        });
    }

    /// `setattr(self, f_, str(ev[f_]))` for the string fields.
    fn set_str(&mut self, field: &str, value: String) {
        match field {
            "task" => self.task = value,
            "mode" => self.mode = value,
            "budget" => self.budget = value,
            "quota_note" => self.quota_note = value,
            "registry" => self.registry = value,
            "effort" => self.effort = value,
            "stakes" => self.stakes = value,
            _ => {}
        }
    }

    /// `setattr(self, f_, int(ev[f_]))` for the integer fields.
    fn set_int(&mut self, field: &str, value: i64) {
        match field {
            "k" => self.k = value,
            "probes_allowed" => self.probes_allowed = value,
            "seconds_allowed" => self.seconds_allowed = value,
            "truncated" => self.truncated = value,
            _ => {}
        }
    }
}

/// Python `ev.get(f) is not None` — the field is present AND not a JSON
/// null (the oracle's `dt_candidate`/`dt_diversify` copy guard).
fn present_not_null(object: &Map<String, Value>, field: &str) -> bool {
    matches!(object.get(field), Some(value) if !value.is_null())
}

fn opt_truthy_str(value: Option<&Value>) -> Option<String> {
    let text = py_str_truthy(value);
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn py_u64(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(number) => number.as_u64(),
        _ => None,
    }
}

fn py_opt_positive_f64(value: Option<&Value>) -> Option<f64> {
    let parsed = match value? {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => text.trim().parse().ok()?,
        _ => return None,
    };
    if parsed.is_finite() && parsed > 0.0 {
        Some(parsed)
    } else {
        None
    }
}

/// Python `int(lc.get(key, 0)) + 1` over a JSON counter (`Map<String,Value>`).
fn bump_int(value: &mut Value, delta: i64) {
    let current = match value {
        Value::Bool(flag) => i64::from(*flag),
        Value::Number(number) => number.as_i64().unwrap_or(0),
        _ => 0,
    };
    *value = Value::from(current + delta);
}

// ---------------------------------------------------------------------------
// The event-count-keyed fold cache.
//
// Python `_dt_runs()` (`deepthink.py:379-395`): the fold is pure, so the
// cache (event-count -> folded runs) is only an optimisation — a mismatch
// means a re-fold. Mirrors the ContextAssembler memo concept (memo keyed on
// the input identity) WITHOUT importing it (F6a3 is not landed at this base).
// ---------------------------------------------------------------------------

/// `(len(events), DtRun.fold(events))` — the Rust mirror of the inline
/// `_dt_fold_cache` tuple. `None` for an explicit invalidate.
#[derive(Debug, Clone, Default)]
pub(crate) struct FoldCache {
    pub at_event_count: usize,
    pub runs: Vec<DtRun>,
}

impl FoldCache {
    /// The memo-hit predicate: the cache is valid for exactly the event count
    /// it was folded at (Python `cache[0] == len(events)`).
    pub fn hit(&self, event_count: usize) -> bool {
        self.at_event_count == event_count
    }

    /// Python `self._dt_fold_cache = (len(events), runs)`.
    pub fn store(&mut self, event_count: usize, runs: Vec<DtRun>) {
        self.at_event_count = event_count;
        self.runs = runs;
    }
}

/// `_dt_run()` (`deepthink.py:405-412`): the OPEN run or `None`, defined by
///  the fold (a run whose last state is not `closed`). Pure; the `_dt_run_open`
///  predicate that keys the schema cache sits above this in b3.
pub(crate) fn open_run(runs: &[DtRun]) -> Option<&DtRun> {
    runs.iter().rev().find(|run| !run.closed)
}

/// `_dt_invalidate()`: drop the memo so the next `fold` re-runs.
pub(crate) fn invalidate(cache: &mut FoldCache) {
    cache.at_event_count = 0;
    cache.runs.clear();
}

/// A BTreeMap-typed view of the lemma counters — the int-field-wins result as
/// an ordered map (deterministic across serializers).
pub(crate) fn lemma_counts_ordered(run: &DtRun) -> BTreeMap<String, i64> {
    let mut out = BTreeMap::new();
    for (key, value) in &run.lemma_counts {
        let n = match value {
            Value::Bool(flag) => i64::from(*flag),
            Value::Number(number) => number.as_i64().unwrap_or(0),
            _ => 0,
        };
        out.insert(key.clone(), n);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claims_only_folds_never_promote_facts() {
        let rows = serde_json::json!([
            {"kind":"dt_phase","run":"r","phase":"frame"},
            {"kind":"dt_candidate","run":"r","cid":"claim","claim":"it works",
             "status":"verified","evidence":"self-reported"},
            {"kind":"dt_probe","run":"r","cid":"rejected","verdict":"FAIL",
             "accepted":false}
        ]);
        let runs = DtRun::fold(rows.as_array().unwrap());
        let run = &runs[0];
        // A candidate's self-reported status is a claim, never evidence; a
        // probe with a false acceptance bit promotes nothing.
        assert!(run.accepted_cids().is_empty());
        assert!(run.evidence.is_empty());
        assert!(run.novelty.is_empty());
        assert!(run.sheet.is_empty());
        assert_eq!(run.candidates_unprobed(), 1);
        assert_eq!(run.probes_used(), 1, "a rejected probe still uses capacity");
        assert!(!run.closed);
        // The claim's own status is preserved verbatim, never rewritten.
        assert_eq!(
            run.candidates["claim"]
                .get("status")
                .and_then(Value::as_str),
            Some("verified")
        );
    }

    #[test]
    fn probe_acceptance_requires_boolean_true() {
        let rows = serde_json::json!([
            {"kind":"dt_phase","run":"r","phase":"frame"},
            {"kind":"dt_probe","run":"r","cid":"no","accepted":false},
            {"kind":"dt_probe","run":"r","cid":"string","accepted":"false"},
            {"kind":"dt_probe","run":"r","cid":"yes","accepted":true}
        ]);
        let runs = DtRun::fold(rows.as_array().unwrap());
        assert_eq!(runs[0].accepted_cids(), HashSet::from(["yes".to_owned()]));
    }

    #[test]
    fn malformed_critique_rows_cannot_satisfy_the_round_floor() {
        let rows = serde_json::json!([
            {"kind":"dt_phase","run":"r","phase":"frame","floor":2},
            {"kind":"dt_critique","run":"r","id":"orphan","orphan":true,"round":1},
            {"kind":"dt_critique","run":"r","id":"fused","status":"no_round","round":1},
            {"kind":"dt_critique","run":"r","id":"valid","round":2},
            {"kind":"dt_critique","run":"r","id":"duplicate","round":2},
            {"kind":"dt_critique","run":"r","id":"unrounded","round":"1"},
            {"kind":"dt_critique","run":"r","id":"boolean","round":true}
        ]);
        let runs = DtRun::fold(rows.as_array().unwrap());
        assert_eq!(runs[0].floor, 2);
        assert_eq!(runs[0].rounds_used(), 1);
    }

    #[test]
    fn contradiction_counts_and_monotone_floor_survive_cold_replay() {
        let rows = serde_json::json!([
            {"kind":"dt_phase","run":"r","phase":"frame","floor":2},
            {"kind":"dt_lemma","run":"r","id":"L1","action":"bank"},
            {"kind":"dt_lemma","run":"r","id":"L2","action":"bank","contested":"L1","polarity":"negative"},
            {"kind":"dt_route","run":"r","action":"escalate","floor":4},
            {"kind":"dt_phase","run":"r","phase":"verify","floor":1}
        ]);
        let events = rows.as_array().unwrap();
        let cold = DtRun::fold(events);
        let mut live = DtRun::fold(&events[..2]);
        for event in &events[2..] {
            live[0].absorb(event.as_object().unwrap());
        }
        assert_eq!(live[0].lemma_ids, vec!["L1", "L2"]);
        assert_eq!(
            lemma_counts_ordered(&live[0]),
            lemma_counts_ordered(&cold[0])
        );
        assert_eq!(live[0].lemma_counts["contested"], Value::from(1));
        assert_eq!(live[0].floor, 4);
        assert_eq!(live[0].floor, cold[0].floor);
        assert!(live[0].escalated);
    }

    #[test]
    fn budget_ceiling_saturates_and_reports_the_exhausted_axis() {
        // A hostile negative allowance must not wrap: `probes_left` floors at
        // zero instead of overflowing (`i64::MIN - used`).
        let mut hostile = DtRun::new("r".to_owned());
        hostile.probes_allowed = i64::MIN;
        hostile.probes = vec![serde_json::json!({}), serde_json::json!({})];
        assert_eq!(hostile.probes_left(), 0);

        // The time axis: nothing before the deadline, then the ceiling report.
        let mut run = DtRun::new("r".to_owned());
        run.seconds_allowed = 2;
        run.opened_ts = 100.0;
        assert_eq!(run.budget_exhausted(101.5), "");
        assert_eq!(run.budget_exhausted(102.0), "time budget 2s/2s");

        // The probe axis is reported FIRST when both are spent.
        run.probes_allowed = 1;
        run.probes = vec![serde_json::json!({})];
        assert_eq!(run.budget_exhausted(102.0), "probe budget 1/1");
    }

    /// The memo caches by event count and invalidates on demand.
    #[test]
    fn fold_cache_memoizes_by_event_count() {
        let events = serde_json::from_str::<Value>(
            r#"[
                {"kind":"dt_phase","run":"r","phase":"frame","ts":1.0},
                {"kind":"dt_score","run":"r","n":2,"verdict":"done"}
            ]"#,
        )
        .unwrap();
        let rows = events.as_array().unwrap();
        let runs = DtRun::fold(rows);
        assert_eq!(runs.len(), 1);
        assert!(runs[0].closed, "dt_score must latch the run closed");

        let mut cache = FoldCache::default();
        assert!(!cache.hit(2), "empty cache never hits");
        let runs2 = DtRun::fold(rows);
        cache.store(rows.len(), runs2);
        assert!(cache.hit(2), "cache hits at the stored event count");
        invalidate(&mut cache);
        assert!(!cache.hit(2), "invalidate drops the memo");
    }

    /// The derived accepted-cids set follows the oracle's hypothesis-first rule.
    #[test]
    fn accepted_cids_uses_hypothesis_else_cid() {
        let events: Value = serde_json::json!([
            {"kind":"dt_phase","run":"r","phase":"frame","ts":1.0},
            {"kind":"dt_candidate","run":"r","cid":"h9","claim":"x","status":"open"},
            {"kind":"dt_probe","run":"r","cid":"h9","hypothesis":"h9",
             "verdict":"PASS","accepted":true},
            {"kind":"dt_probe","run":"r","cid":"orphan",
             "verdict":"PASS","accepted":true},
        ]);
        let runs = DtRun::fold(events.as_array().unwrap());
        let mut accepted = runs[0].accepted_cids().into_iter().collect::<Vec<_>>();
        accepted.sort();
        assert_eq!(accepted, vec!["h9", "orphan"]);
        assert_eq!(runs[0].probes_used(), 2);
        assert_eq!(runs[0].probes_left(), 0);
        assert_eq!(runs[0].candidates_unprobed(), 0);
    }
}

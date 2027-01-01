//! Per-session actors: one engine lease, one ordered queue truth, and the
//! foreground turn task state machine.

use crate::config::require_real_model;
use crate::daemon::Daemon;
use crate::objective::{
    resolve_queue_reconciliation_decision, ActiveObjective, ObjectiveReconciliationRecord,
};
use crate::wire::{
    deepthink_event_to_wire, invalid, subagent_event_to_wire, unix_seconds, with_composer,
    DeepThinkPhase, DeepThinkWireEvent, DtBudgetPayload, DtNullspacePayload, DtPhasePayload,
    SubagentWireEvent,
};
use kepik_core::engine::ObservedUsageTotals;
use kepik_core::storage::redaction::{redact_text_full, redact_value};
use kepik_core::tools::registry::EffectsScope;
use kepik_core::{steering_validation, EngineEvent, Journal, TurnCancellation, MAX_STEERING_ITEMS};
use kepik_types::{
    normalize_lease_prefix, GateKind, SteeringSeam, SubagentProgressEvent, SubagentReportEnvelope,
    SubagentSpawnEvent, SubagentSteerAction, SubagentSteerEvent, SwarmBudget, TerritoryLease,
    WireEvent, MAX_SWARM_CHILDREN, MAX_SWARM_DEPTH,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

#[derive(Clone)]
pub(crate) struct SessionActorHandle {
    pub(crate) generation: u64,
    pub(crate) running: Arc<AtomicBool>,
    pub(crate) snapshot: Arc<Mutex<ActorSnapshot>>,
    pub(crate) tx: mpsc::Sender<SessionActorCommand>,
    pub(crate) lease: Arc<()>,
}

pub(crate) enum SessionActorCommand {
    Chat {
        prompt: String,
        /// Optional attachment descriptors/payloads to materialize for this turn.
        attachments: Vec<Value>,
        /// Operator-chosen model switch applied atomically before the
        /// chat starts (operator override lane only; plain chat is None).
        /// One-shot: the previous model is restored when the turn ends.
        model: Option<String>,
        /// Closed turn the operator override targets. The actor
        /// revalidates latest-closed + not-yet-overridden inside its
        /// loop before any model switch or spawn.
        override_target: Option<String>,
        /// Daemon-minted one-shot submission id. A repeat of an id this
        /// actor already accepted is refused, never respent.
        submission_id: Option<String>,
        response: oneshot::Sender<io::Result<Value>>,
    },
    Interrupt {
        /// `None` keeps the historical mode-less behaviour (`now`).
        mode: Option<String>,
        response: oneshot::Sender<io::Result<Value>>,
    },
    Queue {
        text: Option<String>,
        /// Optional attachment descriptors/payloads queued with this item.
        attachments: Vec<Value>,
        mode: Option<String>,
        /// Client submission id (`cqid`). A repeat of an id this session has
        /// already accepted is an idempotent replay of that acceptance, not a
        /// second queue item. `None` lets the actor mint one.
        cqid: Option<String>,
        /// Optional explicit reconciliation decision (`preserve_and_queue`,
        /// `supersede_active_objective`, or `merge_queued_followup`).
        reconciliation: Option<String>,
        response: oneshot::Sender<io::Result<Value>>,
    },
    QueueEdit {
        qid: String,
        text: String,
        response: oneshot::Sender<io::Result<Value>>,
    },
    QueueCancel {
        qid: String,
        response: oneshot::Sender<io::Result<Value>>,
    },
    ClaimSteering {
        request: kepik_core::steering::SeamClaimRequest,
        response: oneshot::Sender<io::Result<Option<kepik_core::steering::ClaimGrant>>>,
    },
    SteeringDelivered {
        delivery: kepik_core::steering::SteeringDelivery,
        response: oneshot::Sender<io::Result<()>>,
    },
    SetEffort {
        effort: String,
        response: oneshot::Sender<io::Result<Value>>,
    },
    SetPermissionMode {
        mode: String,
        response: oneshot::Sender<io::Result<Value>>,
    },
    SetModel {
        model: String,
        provider: Option<String>,
        response: oneshot::Sender<io::Result<Value>>,
    },
    /// Explicit operator decision that settles the session's current
    /// recovery facts. Never replays a provider request or effect. Every
    /// in-doubt `write`/`edit` must carry one decision; silence is refused.
    Recover {
        expected_last_event_n: Option<u64>,
        reason: String,
        settlements: BTreeMap<String, kepik_core::tools::receipt::SettlementDecision>,
        expected_chat: Option<(String, u64)>,
        response: oneshot::Sender<io::Result<Value>>,
    },
    TurnFinished {
        run_id: u64,
        publication: Option<TurnPublication>,
    },
    /// Graceful daemon shutdown for this session. A live cooperative turn is
    /// cancelled (so the engine writes its own durable terminal), queued
    /// promotion is suppressed, and the actor answers once the turn is over or
    /// the deadline forces it to stop. The actor exits after answering.
    Drain {
        deadline: tokio::time::Instant,
        response: oneshot::Sender<DrainOutcome>,
    },
    /// Engine pending-steering hint for seam C (`SteeringClaimPort::has_pending`).
    SteeringPending {
        response: oneshot::Sender<io::Result<bool>>,
    },
    GateDecision {
        expected: GateKind,
        gate_id: String,
        decision: String,
        response: oneshot::Sender<io::Result<Value>>,
    },
    /// Spawn and register a Sub-Agents vNext child descriptor with territory
    /// lease and [`SwarmBudget`] enforcement.
    #[allow(dead_code)]
    SubagentSpawn {
        event: Box<SubagentSpawnEvent>,
        response: oneshot::Sender<io::Result<Value>>,
    },
    /// Record and publish a child progress update, enforcing token and step
    /// caps from the child's [`SwarmBudget`].
    #[allow(dead_code)]
    SubagentProgress {
        event: SubagentProgressEvent,
        response: oneshot::Sender<io::Result<Value>>,
    },
    /// Route a live seam-based steering command (`subagent_steer` at Seam A or
    /// Seam C) into the child's ordered FIFO steering queue without killing
    /// in-flight work.
    #[allow(dead_code)]
    SubagentSteer {
        event: SubagentSteerEvent,
        response: oneshot::Sender<io::Result<Value>>,
    },
    /// Claim the next queued FIFO steering command for a child at Seam A or
    /// Seam C.
    #[allow(dead_code)]
    SubagentClaimSteer {
        handle: String,
        seam: SteeringSeam,
        response: oneshot::Sender<io::Result<Option<SubagentSteerEvent>>>,
    },
    /// Complete a child with a structured, evidence-carrying report envelope,
    /// releasing its territory lease and emitting truthful terminal frames.
    #[allow(dead_code)]
    SubagentReport {
        envelope: Box<SubagentReportEnvelope>,
        response: oneshot::Sender<io::Result<Value>>,
    },
    /// Cancel a single active child (or all children on disconnect/shutdown),
    /// revoking and releasing territory leases and emitting truthful terminal
    /// frames.
    #[allow(dead_code)]
    SubagentCancel {
        handle: String,
        reason: String,
        response: oneshot::Sender<io::Result<Value>>,
    },
    /// Release all active child leases on session disconnect/cancel/shutdown.
    #[allow(dead_code)]
    SubagentReleaseAll {
        reason: String,
        response: oneshot::Sender<io::Result<Value>>,
    },
    /// Release socket-managed leases if the session still has no clients.
    SubagentReleaseIfOrphaned {
        reason: &'static str,
        response: oneshot::Sender<()>,
    },
    /// Open or update a DeepThink vNext run on this session actor, transitioning
    /// into a thinking or synthesis phase and enforcing `EffectsScope::None`
    /// while exploring (`Frame`, `Research`, `Imagine`, `Falsify`).
    #[allow(dead_code)]
    DeepThinkPhaseTransition {
        payload: DtPhasePayload,
        response: oneshot::Sender<io::Result<Value>>,
    },
    /// Surface a DeepThink vNext telemetry event (`dt_route`, `dt_candidate`,
    /// `dt_probe`, `dt_critique`, `dt_score`, `dt_scratch`, `dt_nullspace`,
    /// `dt_budget`) on the ordered session event stream and journal.
    #[allow(dead_code)]
    DeepThinkEmit {
        event: Box<DeepThinkWireEvent>,
        response: oneshot::Sender<io::Result<Value>>,
    },
    #[cfg(test)]
    PrimeTurnForInterruptRace {
        turn_id: String,
        terminal_latched: bool,
        persist_terminal: bool,
        response: oneshot::Sender<io::Result<()>>,
    },
    ShutdownIfIdle {
        ack: oneshot::Sender<bool>,
    },
    #[cfg(test)]
    Shutdown {
        ack: oneshot::Sender<()>,
    },
    #[cfg(test)]
    Hold {
        duration: std::time::Duration,
        objective: Option<String>,
        response: oneshot::Sender<io::Result<Value>>,
    },
    /// A cooperative synthetic turn: journals an open turn, waits for
    /// cancellation, then closes it like the engine does.
    #[cfg(test)]
    HoldCooperative {
        objective: Option<String>,
        response: oneshot::Sender<io::Result<Value>>,
    },
}

/// Live runtime descriptor for an active Sub-Agents vNext child owned by a
/// [`SessionActor`].
#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub(crate) struct ActiveSubagentDescriptor {
    pub(crate) handle: String,
    pub(crate) parent_handle: Option<String>,
    pub(crate) task: String,
    pub(crate) model: String,
    pub(crate) depth: u8,
    pub(crate) lease: TerritoryLease,
    pub(crate) budget: SwarmBudget,
    pub(crate) steps_used: u32,
    pub(crate) tokens_used: u64,
    pub(crate) status: String,
    pub(crate) interrupt_requested: bool,
    pub(crate) steering_queue: VecDeque<SubagentSteerEvent>,
}

/// Swarm coordinator owned by [`SessionActor`]: enforces the Judge ban-list
/// ceilings (`depth <= 2`, `children <= 4`), territory lease conflict rules,
/// FIFO seam-based steering delivery, and truthful lease release on completion,
/// cancel, disconnect, or shutdown.
#[derive(Debug, Default)]
#[allow(dead_code)]
pub(crate) struct SubagentSwarmState {
    pub(crate) budget: SwarmBudget,
    pub(crate) active: BTreeMap<String, ActiveSubagentDescriptor>,
    pub(crate) completed_reports: BTreeMap<String, SubagentReportEnvelope>,
    pub(crate) terminated: BTreeMap<String, String>,
    completed_order: VecDeque<String>,
    terminated_order: VecDeque<String>,
}

#[allow(dead_code)]
impl SubagentSwarmState {
    pub(crate) fn new(budget: SwarmBudget) -> Self {
        Self {
            budget,
            active: BTreeMap::new(),
            completed_reports: BTreeMap::new(),
            terminated: BTreeMap::new(),
            completed_order: VecDeque::new(),
            terminated_order: VecDeque::new(),
        }
    }

    pub(crate) fn active_leases(&self) -> Vec<TerritoryLease> {
        self.active
            .values()
            .filter(|child| child.lease.is_active(None, None))
            .map(|child| child.lease.clone())
            .collect()
    }

    pub(crate) fn active_count(&self) -> usize {
        self.active.len()
    }

    pub(crate) fn spawn(&mut self, event: &SubagentSpawnEvent) -> io::Result<()> {
        if event.handle.trim().is_empty() {
            return Err(invalid("subagent spawn requires a non-empty handle"));
        }
        if event.lease.subagent_id != event.handle {
            return Err(invalid(format!(
                "territory lease subagent_id '{}' does not match handle '{}'",
                event.lease.subagent_id, event.handle
            )));
        }
        // Validate Judge ceilings on both the event budget and session budget.
        event
            .validate()
            .map_err(|error| invalid(error.to_string()))?;
        let effective_max_depth = self
            .budget
            .max_depth()
            .min(event.budget.max_depth())
            .min(MAX_SWARM_DEPTH);
        if event.depth > effective_max_depth {
            return Err(invalid(format!(
                "subagent depth {} exceeds maximum allowed depth {effective_max_depth}",
                event.depth
            )));
        }
        if let Some(parent_handle) = &event.parent_handle {
            if let Some(parent) = self.active.get(parent_handle) {
                let expected_min_depth = parent.depth.saturating_add(1);
                if event.depth < expected_min_depth {
                    return Err(invalid(format!(
                        "child '{}' depth {} must exceed parent '{}' depth {}",
                        event.handle, event.depth, parent_handle, parent.depth
                    )));
                }
                if expected_min_depth > effective_max_depth {
                    return Err(invalid(format!(
                        "parent '{}' at depth {} cannot spawn child past max depth {effective_max_depth}",
                        parent_handle, parent.depth
                    )));
                }
            }
        }
        let effective_max_children = self
            .budget
            .max_children()
            .min(event.budget.max_children())
            .min(MAX_SWARM_CHILDREN) as usize;
        if self.active.len() >= effective_max_children {
            return Err(invalid(format!(
                "live child limit reached ({} active >= max {effective_max_children})",
                self.active.len()
            )));
        }
        if self.active.contains_key(&event.handle) {
            return Err(invalid(format!(
                "subagent handle '{}' is already active",
                event.handle
            )));
        }
        if event.lease.revoked {
            return Err(invalid(format!(
                "cannot spawn subagent '{}' with a revoked territory lease",
                event.handle
            )));
        }
        // Validate every leased prefix rejects parent traversal (`..`).
        for prefix in event.lease.all_prefixes() {
            if normalize_lease_prefix(prefix).is_none() {
                return Err(invalid(format!(
                    "invalid territory prefix '{prefix}': parent traversal is forbidden"
                )));
            }
        }
        // Enforce territory conflict rules: overlapping rw-rw, rw-ro, ro-rw
        // are refused; concurrent ro-ro are allowed.
        for existing in self.active.values() {
            if existing.lease.conflicts_with(&event.lease) {
                return Err(invalid(format!(
                    "territory lease conflict for '{}' ({:?} on '{}'): overlaps '{}' ({:?} on '{}')",
                    event.handle,
                    event.lease.access_mode,
                    event.lease.prefix,
                    existing.handle,
                    existing.lease.access_mode,
                    existing.lease.prefix,
                )));
            }
        }
        self.active.insert(
            event.handle.clone(),
            ActiveSubagentDescriptor {
                handle: event.handle.clone(),
                parent_handle: event.parent_handle.clone(),
                task: event.task.clone(),
                model: event.model.clone(),
                depth: event.depth,
                lease: event.lease.clone(),
                budget: event.budget,
                steps_used: 0,
                tokens_used: 0,
                status: "running".into(),
                interrupt_requested: false,
                steering_queue: VecDeque::new(),
            },
        );
        Ok(())
    }

    pub(crate) fn record_progress(&mut self, event: &SubagentProgressEvent) -> io::Result<()> {
        let child = self.active.get_mut(&event.handle).ok_or_else(|| {
            invalid(format!(
                "progress for unknown or inactive subagent '{}'",
                event.handle
            ))
        })?;
        if event.step_n > child.budget.step_cap() {
            return Err(invalid(format!(
                "subagent '{}' step {} exceeds budget step_cap {}",
                event.handle,
                event.step_n,
                child.budget.step_cap()
            )));
        }
        if event.tokens_used > child.budget.token_cap() {
            return Err(invalid(format!(
                "subagent '{}' tokens {} exceeds budget token_cap {}",
                event.handle,
                event.tokens_used,
                child.budget.token_cap()
            )));
        }
        child.steps_used = event.step_n;
        child.tokens_used = event.tokens_used;
        child.status = event.status.clone();
        Ok(())
    }

    /// Route a live steering event to an active subagent's ordered FIFO queue
    /// without killing in-flight work.
    pub(crate) fn enqueue_steer(&mut self, event: SubagentSteerEvent) -> io::Result<usize> {
        if event.steering_id.trim().is_empty() {
            return Err(invalid("subagent_steer requires a non-empty steering_id"));
        }
        let child = self.active.get_mut(&event.handle).ok_or_else(|| {
            invalid(format!(
                "cannot steer unknown or inactive subagent '{}'",
                event.handle
            ))
        })?;
        match event.action {
            SubagentSteerAction::Queue => {
                if event
                    .instruction
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty()
                {
                    return Err(invalid(
                        "subagent_steer queue requires non-empty instruction",
                    ));
                }
                if child.steering_queue.len() >= QUEUE_MAX {
                    return Err(invalid("subagent steering queue is full"));
                }
                if child
                    .steering_queue
                    .iter()
                    .any(|item| item.steering_id == event.steering_id)
                {
                    return Err(invalid(format!(
                        "duplicate subagent steering_id '{}'",
                        event.steering_id
                    )));
                }
                child.steering_queue.push_back(event);
            }
            SubagentSteerAction::QueueEdit => {
                let text = event
                    .instruction
                    .as_deref()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .ok_or_else(|| {
                        invalid("subagent_steer queue_edit requires non-empty instruction")
                    })?;
                let existing = child
                    .steering_queue
                    .iter_mut()
                    .find(|item| item.steering_id == event.steering_id)
                    .ok_or_else(|| invalid("unknown_steering_id"))?;
                existing.instruction = Some(text.to_owned());
                if event.seam.is_some() {
                    existing.seam = event.seam;
                }
            }
            SubagentSteerAction::QueueCancel => {
                let pos = child
                    .steering_queue
                    .iter()
                    .position(|item| item.steering_id == event.steering_id)
                    .ok_or_else(|| invalid("unknown_steering_id"))?;
                child.steering_queue.remove(pos);
            }
            SubagentSteerAction::Interrupt => {
                // Cooperative seam-based interrupt flag: marks the child for
                // orderly stop without aborting in-flight work mid-write.
                child.interrupt_requested = true;
                child.steering_queue.push_back(event);
            }
        }
        Ok(child.steering_queue.len())
    }

    /// Claim the next FIFO steering command for `handle` eligible at `seam`
    /// (`SeamA` or `SeamC`). An item with `seam: None` is eligible at either
    /// seam; an item pinned to a specific seam stays ordered at the head until
    /// that seam is reached so FIFO ordering is never violated.
    pub(crate) fn claim_steer(
        &mut self,
        handle: &str,
        seam: SteeringSeam,
    ) -> io::Result<Option<SubagentSteerEvent>> {
        let child = self.active.get_mut(handle).ok_or_else(|| {
            invalid(format!(
                "cannot claim steering for unknown or inactive subagent '{handle}'"
            ))
        })?;
        let Some(front) = child.steering_queue.front() else {
            return Ok(None);
        };
        if front.seam.is_some_and(|target| target != seam) {
            return Ok(None);
        }
        let mut claimed = child
            .steering_queue
            .pop_front()
            .expect("front was checked present");
        claimed.seam = Some(seam);
        Ok(Some(claimed))
    }

    /// Validate completion without changing the lease. The finish row must
    /// be durable before the actor makes this territory available again.
    fn validate_report(&self, envelope: &SubagentReportEnvelope) -> io::Result<&'static str> {
        if !envelope.all_evidence_verified() && envelope.report_ok {
            return Err(invalid(format!(
                "subagent '{}' report_ok=true contradicts {} unverified evidence reference(s)",
                envelope.handle,
                envelope.unverified_count.max(envelope.evidence_tally().1)
            )));
        }
        if !self.active.contains_key(&envelope.handle) {
            return Err(invalid(format!(
                "report for unknown or inactive subagent '{}'",
                envelope.handle
            )));
        }
        Ok(if envelope.report_ok {
            "completed"
        } else {
            "failed"
        })
    }

    fn record_terminated(&mut self, handle: String, status: String) {
        if !self.terminated.contains_key(&handle) {
            self.terminated_order.push_back(handle.clone());
        }
        self.terminated.insert(handle, status);
        while self.terminated.len() > MAX_COMPLETED_REPORTS {
            if let Some(oldest) = self.terminated_order.pop_front() {
                self.terminated.remove(&oldest);
            } else {
                break;
            }
        }
    }

    fn complete_with_report(
        &mut self,
        envelope: SubagentReportEnvelope,
        status: &str,
    ) -> TerritoryLease {
        let handle = envelope.handle.clone();
        let mut child = self.active.remove(&handle).expect("validated active child");
        child.lease.revoked = true;
        if !self.completed_reports.contains_key(&handle) {
            self.completed_order.push_back(handle.clone());
        }
        self.completed_reports.insert(handle.clone(), envelope);
        while self.completed_reports.len() > MAX_COMPLETED_REPORTS {
            if let Some(oldest) = self.completed_order.pop_front() {
                self.completed_reports.remove(&oldest);
            } else {
                break;
            }
        }
        self.record_terminated(handle, status.to_owned());
        child.lease
    }

    /// Cancel a single active child, revoking its lease and recording a
    /// truthful terminal status.
    pub(crate) fn cancel_child(
        &mut self,
        handle: &str,
        status: &str,
    ) -> io::Result<TerritoryLease> {
        let mut child = self.active.remove(handle).ok_or_else(|| {
            invalid(format!(
                "cannot cancel unknown or inactive subagent '{handle}'"
            ))
        })?;
        child.lease.revoked = true;
        self.record_terminated(handle.to_owned(), status.to_owned());
        Ok(child.lease)
    }

    /// Release every active child's territory lease deterministically (in
    /// sorted handle order) on cancel, disconnect, or shutdown.
    pub(crate) fn release_all(&mut self, status: &str) -> Vec<(String, TerritoryLease)> {
        let active = std::mem::take(&mut self.active);
        let mut released = Vec::with_capacity(active.len());
        for (handle, mut child) in active {
            child.lease.revoked = true;
            self.record_terminated(handle.clone(), status.to_owned());
            released.push((handle, child.lease));
        }
        released
    }
}

/// DeepThink vNext turn policy & phase coordinator owned by [`SessionActor`].
///
/// Tracks the active DeepThink run, phase transitions (`Frame` -> `Research` ->
/// `Imagine` -> `Falsify` -> `Synthesize`), budget counters, and epistemic
/// `<nullspace>` omissions. Enforces `EffectsScope::None` (read-only +
/// `SessionScratch` only) during all thinking phases (`Frame`, `Research`,
/// `Imagine`, `Falsify`), even when staged workspace mutations are configured
/// for post-synthesis execution.
#[derive(Debug, Default, Clone)]
#[allow(dead_code)]
pub(crate) struct DeepThinkActorState {
    pub(crate) active_run: Option<String>,
    pub(crate) phase: Option<DeepThinkPhase>,
    pub(crate) depth: Option<String>,
    pub(crate) budget: Option<DtBudgetPayload>,
    pub(crate) nullspace: Vec<DtNullspacePayload>,
    pub(crate) closed: bool,
}

#[allow(dead_code)]
impl DeepThinkActorState {
    /// True while an open DeepThink run is in a thinking/exploration phase
    /// (`Frame`, `Research`, `Imagine`, `Falsify`).
    pub(crate) fn is_thinking(&self) -> bool {
        self.active_run.is_some()
            && !self.closed
            && self.phase.is_some_and(DeepThinkPhase::is_thinking_phase)
    }

    /// Compute the effective [`EffectsScope`] given the daemon's configured
    /// post-synthesis scope. During DeepThink exploration phases this always
    /// clamps down to [`EffectsScope::None`].
    pub(crate) fn effective_effects_scope(&self, configured: EffectsScope) -> EffectsScope {
        if self.is_thinking() {
            EffectsScope::None
        } else {
            configured
        }
    }

    pub(crate) fn observe_event(&mut self, event: &DeepThinkWireEvent) {
        match event {
            DeepThinkWireEvent::Route(route) => {
                self.active_run = Some(route.run.clone());
                self.closed = false;
                if self.phase.is_none() {
                    self.phase = Some(DeepThinkPhase::Frame);
                }
                if let Some(depth) = route.depth.as_ref().or(route.effort.as_ref()) {
                    self.depth = Some(depth.clone());
                }
            }
            DeepThinkWireEvent::Phase(phase) => {
                self.active_run = Some(phase.run.clone());
                self.phase = Some(phase.phase);
                self.closed = false;
                if let Some(depth) = &phase.depth {
                    self.depth = Some(depth.clone());
                }
            }
            DeepThinkWireEvent::Budget(budget) => {
                self.active_run = Some(budget.run.clone());
                self.budget = Some(budget.clone());
            }
            DeepThinkWireEvent::Nullspace(entry) => {
                self.active_run = Some(entry.run.clone());
                self.nullspace.push(entry.clone());
            }
            DeepThinkWireEvent::Score(score) => {
                self.active_run = Some(score.run.clone());
                self.phase = Some(DeepThinkPhase::Synthesize);
                self.closed = true;
            }
            DeepThinkWireEvent::Candidate(c) => {
                self.active_run = Some(c.run.clone());
            }
            DeepThinkWireEvent::Probe(p) => {
                self.active_run = Some(p.run.clone());
            }
            DeepThinkWireEvent::Critique(c) => {
                self.active_run = Some(c.run.clone());
            }
            DeepThinkWireEvent::Scratch(s) => {
                self.active_run = Some(s.run.clone());
            }
            DeepThinkWireEvent::Falsifier(f) => {
                self.active_run = Some(f.run.clone());
            }
            DeepThinkWireEvent::Lemma(l) => {
                self.active_run = Some(l.run.clone());
            }
        }
    }

    /// Clear any active thinking lock when a turn finishes or is interrupted.
    pub(crate) fn clear_active_thinking(&mut self) {
        if self.is_thinking() {
            self.closed = true;
        }
    }
}

pub(crate) struct SessionActor {
    pub(crate) daemon: Daemon,
    pub(crate) session_id: String,
    pub(crate) generation: u64,
    pub(crate) running: Arc<AtomicBool>,
    pub(crate) commands: mpsc::Receiver<SessionActorCommand>,
    pub(crate) command_tx: mpsc::Sender<SessionActorCommand>,
    pub(crate) snapshot: Arc<Mutex<ActorSnapshot>>,
    pub(crate) running_turn: Option<ActiveTurn>,
    pub(crate) queue: Vec<QueueItem>,
    pub(crate) objective_reconciliations: Vec<ObjectiveReconciliationRecord>,
    pub(crate) swarm: SubagentSwarmState,
    pub(crate) deepthink: DeepThinkActorState,
    pub(crate) next_run_id: u64,
    pub(crate) promotion_suppressed: bool,
    /// A user retry after a usage limit must not consume the pending queue
    /// at seam A before the provider has even answered the retry.
    quota_retry_run: Option<u64>,
    /// (model, reasoning_effort) to restore when an override turn
    /// finishes (one-shot switch).
    pub(crate) override_restore_model: Option<(String, Option<String>)>,
    /// Accepted override submission ids for this actor generation.
    pub(crate) override_submissions: std::collections::HashSet<String>,
}

pub(crate) struct ActiveTurn {
    pub(crate) run_id: u64,
    pub(crate) handle: JoinHandle<()>,
    pub(crate) cancellation: TurnCancellation,
    pub(crate) cooperative: bool,
    pub(crate) turn_id: Arc<Mutex<Option<String>>>,
    pub(crate) objective: ActiveObjective,
    pub(crate) terminal_latched: Arc<AtomicBool>,
    pub(crate) stop_preserved: Arc<Mutex<Vec<String>>>,
    pub(crate) stop_discarded: Arc<Mutex<Vec<String>>>,
}

impl ActiveTurn {
    pub(crate) fn active_objective(&self) -> ActiveObjective {
        let mut objective = self.objective.clone();
        let live_turn_id = self.turn_id.lock().expect("turn id lock poisoned").clone();
        if live_turn_id.is_some() {
            objective.turn_id = live_turn_id;
        }
        objective
    }
}

#[derive(Clone, Default)]
pub(crate) struct ActorSnapshot {
    pub(crate) running: bool,
    pub(crate) queue: Vec<Value>,
    pub(crate) active_objective: Option<ActiveObjective>,
    pub(crate) objective_reconciliations: Vec<ObjectiveReconciliationRecord>,
}

pub(crate) struct ReplayBatch {
    pub(crate) session_id: String,
    pub(crate) events: Vec<WireEvent>,
    pub(crate) cursor: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DrainOutcome {
    Idle,
    Completed,
    Forced,
}

/// Live (non-terminal) queue capacity. Terminal history never consumes it;
/// it matches the engine's steering capacity so a seam item always fits.
pub(crate) const QUEUE_MAX: usize = MAX_STEERING_ITEMS;
const MAX_TERMINAL_QUEUE_HISTORY: usize = 32;
const MAX_COMPLETED_REPORTS: usize = 16;
const MAX_OBJECTIVE_RECONCILIATIONS: usize = 64;
const MAX_OVERRIDE_SUBMISSIONS: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct QueueItem {
    pub(crate) qid: String,
    pub(crate) cqid: String,
    pub(crate) text: String,
    pub(crate) has_media: bool,
    pub(crate) state: String,
    pub(crate) queued_ts: u64,
    pub(crate) queued_by: String,
    pub(crate) origin_client: Option<String>,
    pub(crate) origin_session: Option<String>,
    pub(crate) handle: Option<String>,
    pub(crate) seam: Option<String>,
    pub(crate) reason: Option<String>,
    pub(crate) detail: Option<String>,
    pub(crate) event_n: Option<u64>,
    pub(crate) replayed: bool,
    /// Queue mode recorded at acceptance (`seam`/`message`/`now`); `None` for
    /// rows written before the mode was persisted.
    #[serde(default)]
    pub(crate) mode: Option<String>,
    /// Item revision: 1 at acceptance, +1 per accepted edit. Legacy rows
    /// without the field count as revision 1.
    #[serde(default = "first_revision")]
    pub(crate) revision: u64,
    /// Claim identity once an item is claimed, delivered, or uncertain.
    #[serde(default)]
    pub(crate) claim_id: Option<String>,
    /// Optional attachment descriptors persisted with this queued item.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) attachments: Vec<Value>,
}

fn first_revision() -> u64 {
    1
}

impl QueueItem {
    pub(crate) fn prune_history(queue: &mut Vec<Self>) {
        let terminal = |item: &Self| {
            matches!(
                item.state.as_str(),
                "injected" | "promoted" | "cancelled" | "expired"
            )
        };
        let count = queue.iter().filter(|item| terminal(item)).count();
        let mut excess = count.saturating_sub(MAX_TERMINAL_QUEUE_HISTORY);
        if excess > 0 {
            queue.retain(|item| {
                if excess == 0 || !terminal(item) {
                    return true;
                }
                excess -= 1;
                false
            });
        }
    }

    /// Project one steering-ledger record onto the daemon queue item shape.
    /// Returns `None` for an item the daemon never recorded (known only from
    /// the engine's `user` row), which is model history, not queue state.
    pub(crate) fn from_ledger(item: &kepik_core::SteeringLedgerItem) -> Option<Self> {
        if item.record.is_empty() {
            return None;
        }
        let mut projected: QueueItem =
            serde_json::from_value(Value::Object(item.record.clone())).ok()?;
        projected.state = item.state.wire_state().into();
        projected.text = item.text.clone();
        projected.revision = item.revision;
        projected.mode = item.mode.clone();
        match item.state {
            kepik_core::SteeringLedgerState::Delivered => {
                projected.seam.get_or_insert_with(|| "reconciled".into());
            }
            kepik_core::SteeringLedgerState::UncertainClaim => {
                projected.reason = Some("recovery_required".into());
                projected.detail =
                    Some(kepik_core::steering_ledger::ISSUE_CLAIM_WITHOUT_USER.into());
            }
            _ => {}
        }
        Some(projected)
    }
}

pub(crate) struct RunningFlagGuard {
    running: Arc<AtomicBool>,
}

/// Handoff after the worker has released its journal lease. Only the actor
/// knows when its running slot and one-shot model selection are clear.
pub(crate) struct TurnPublication {
    guard: RunningFlagGuard,
    events: Vec<EngineEvent>,
    session_usage: ObservedUsageTotals,
    published: oneshot::Sender<()>,
}

impl RunningFlagGuard {
    pub(crate) fn new(running: Arc<AtomicBool>) -> Self {
        running.store(true, Ordering::Release);
        Self { running }
    }

    pub(crate) async fn finish(
        self,
        sender: &mpsc::Sender<SessionActorCommand>,
        run_id: u64,
        events: Vec<EngineEvent>,
        session_usage: ObservedUsageTotals,
    ) {
        // Keep the worker alive until the actor takes its slot. Otherwise a
        // new chat could reap the worker and overtake the pending terminal.
        let (published, wait) = oneshot::channel();
        let publication = TurnPublication {
            guard: self,
            events,
            session_usage,
            published,
        };
        if sender
            .send(SessionActorCommand::TurnFinished {
                run_id,
                publication: Some(publication),
            })
            .await
            .is_ok()
        {
            let _ = wait.await;
        }
    }
}

impl Drop for RunningFlagGuard {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Release);
    }
}
fn spawn_chat_ack(
    session_id: String,
    accepted_rx: oneshot::Receiver<u64>,
    response: oneshot::Sender<io::Result<Value>>,
) {
    tokio::spawn(async move {
        let result = chat_ack(&session_id, accepted_rx, std::time::Duration::from_secs(5)).await;
        let _ = response.send(Ok(result));
    });
}

async fn chat_ack(
    session_id: &str,
    accepted_rx: oneshot::Receiver<u64>,
    deadline: std::time::Duration,
) -> Value {
    match tokio::time::timeout(deadline, accepted_rx).await {
        Ok(Ok(n)) => json!({
            "accepted": true,
            "session_id": session_id,
            "delivery": "accepted",
            "accepted_event_n": n,
            "accepted_event_id": format!("e_journal_{session_id}_{n}"),
        }),
        Ok(Err(_)) | Err(_) => json!({
            "session_id": session_id,
            "delivery": "indeterminate",
            "message": "Chat acceptance is indeterminate; inspect the session before retrying, as the turn may have run.",
        }),
    }
}

/// Inspect only the terminal error of the latest recovered turn. Attempt
/// errors, transient throttling, and errors in older turns do not pause work.
pub(crate) fn ended_at_usage_limit(
    events: &[kepik_core::journal::JournalEvent],
    recovery: &kepik_core::RecoverySummary,
) -> bool {
    let (Some(id), Some(start), Some(end)) = (
        recovery.turn_id.as_deref(),
        recovery.turn_start_n,
        recovery.terminal_event_n,
    ) else {
        return false;
    };
    let mut turn = events
        .iter()
        .rev()
        .take_while(|row| row.n() != Some(start))
        .filter(|row| row.get("turn_id").and_then(Value::as_str) == Some(id));
    turn.find(|row| row.n() == Some(end))
        .is_some_and(|row| row.get("reason").and_then(Value::as_str) == Some("error"))
        && turn
            .find(|row| row.kind() == Some("error"))
            .and_then(|row| row.get("provider_code")?.as_str())
            .is_some_and(kepik_types::is_provider_usage_limit)
}

impl SessionActor {
    pub(crate) fn new(
        daemon: Daemon,
        session_id: String,
        generation: u64,
        running: Arc<AtomicBool>,
        command_tx: mpsc::Sender<SessionActorCommand>,
        snapshot: Arc<Mutex<ActorSnapshot>>,
        commands: mpsc::Receiver<SessionActorCommand>,
    ) -> Self {
        Self {
            daemon,
            session_id,
            generation,
            running,
            command_tx,
            snapshot,
            commands,
            running_turn: None,
            queue: Vec::new(),
            objective_reconciliations: Vec::new(),
            swarm: SubagentSwarmState::default(),
            deepthink: DeepThinkActorState::default(),
            next_run_id: 0,
            promotion_suppressed: false,
            quota_retry_run: None,
            override_restore_model: None,
            override_submissions: std::collections::HashSet::new(),
        }
    }

    pub(crate) async fn run(mut self) {
        let mut drained = None;
        loop {
            let command = if self.is_idle() {
                let timeout = self.daemon.actor_idle_timeout(&self.session_id);
                match tokio::time::timeout(timeout, self.commands.recv()).await {
                    Ok(Some(cmd)) => cmd,
                    Ok(None) => break,
                    Err(_) => {
                        let idle = self.is_idle();
                        if idle
                            && self.daemon.try_evict_idle_actor(
                                &self.session_id,
                                self.generation,
                                || {
                                    if self.commands.is_empty() {
                                        self.commands.close();
                                        true
                                    } else {
                                        false
                                    }
                                },
                            )
                        {
                            break;
                        }
                        continue;
                    }
                }
            } else {
                let Some(cmd) = self.commands.recv().await else {
                    break;
                };
                cmd
            };
            let mut snapshot_dirty = false;
            match command {
                SessionActorCommand::Chat {
                    prompt,
                    attachments,
                    model,
                    override_target,
                    submission_id,
                    response,
                } => {
                    snapshot_dirty = true;
                    if let Some(submission) = &submission_id {
                        if self.override_submissions.contains(submission) {
                            let _ = response.send(Err(invalid("duplicate override submission")));
                            continue;
                        }
                    }
                    // Revalidate the override target inside the actor
                    // loop (daemon-side checks alone are TOCTOU-prone),
                    // then apply the one-shot model switch: its meta row
                    // lands synchronously before start_chat reads the
                    // model back from the journal. On any failure after
                    // the switch, restore the previous model first.
                    let mut restore_model: Option<(String, Option<String>)> = None;
                    let mut failure: Option<io::Error> = None;
                    if let Some(target) = &override_target {
                        match self.validate_override_target(target) {
                            Ok((current_model, current_effort)) => {
                                if let Some(wanted) = &model {
                                    if current_model.as_deref() != Some(wanted.as_str()) {
                                        match self.set_model(wanted.clone()) {
                                            Ok(_) => {
                                                restore_model = current_model
                                                    .map(|model| (model, current_effort.clone()))
                                            }
                                            Err(error) => failure = Some(error),
                                        }
                                    }
                                }
                            }
                            Err(error) => failure = Some(error),
                        }
                    } else if let Some(wanted) = &model {
                        if let Err(error) = self.set_model(wanted.clone()) {
                            failure = Some(error);
                        }
                    }
                    if let Some(error) = failure {
                        let _ = response.send(Err(error));
                        continue;
                    }
                    let continuation = if prompt.is_empty() {
                        override_target
                    } else {
                        None
                    };
                    match self.start_chat_with_attachments(prompt, continuation, attachments) {
                        Ok(accepted_rx) => {
                            if let Some(submission) = submission_id {
                                if self.override_submissions.len() >= MAX_OVERRIDE_SUBMISSIONS {
                                    self.override_submissions.clear();
                                }
                                self.override_submissions.insert(submission);
                            }
                            if restore_model.is_some() {
                                self.override_restore_model = restore_model;
                            }
                            spawn_chat_ack(self.session_id.clone(), accepted_rx, response);
                        }
                        Err(error) => {
                            if let Some((previous, effort)) = restore_model {
                                let _ = self.set_model_inner(previous, Some(effort));
                            }
                            let _ = response.send(Err(error));
                        }
                    }
                }
                SessionActorCommand::Interrupt { mode, response } => {
                    snapshot_dirty = true;
                    let result = match mode {
                        None => self.interrupt(),
                        Some(mode) => self.interrupt_moded(&mode),
                    };
                    let _ = response.send(result);
                }
                SessionActorCommand::Queue {
                    text,
                    attachments,
                    mode,
                    cqid,
                    reconciliation,
                    response,
                } => {
                    snapshot_dirty = text.is_some() || !attachments.is_empty();
                    let result = self.queue_with_reconciliation_and_attachments(
                        text,
                        mode,
                        cqid,
                        reconciliation,
                        attachments,
                    );
                    let _ = response.send(result);
                }
                SessionActorCommand::QueueEdit {
                    qid,
                    text,
                    response,
                } => {
                    let result = self.queue_edit(qid, text);
                    snapshot_dirty = result.is_ok();
                    let _ = response.send(result);
                }
                SessionActorCommand::QueueCancel { qid, response } => {
                    let result = self.queue_cancel(qid);
                    snapshot_dirty = result.is_ok();
                    let _ = response.send(result);
                }
                SessionActorCommand::ClaimSteering { request, response } => {
                    let result = self.claim_steering(request);
                    snapshot_dirty = matches!(&result, Ok(Some(_)));
                    let _ = response.send(result);
                }
                SessionActorCommand::SteeringDelivered { delivery, response } => {
                    let result = self.steering_delivered(delivery);
                    snapshot_dirty = result.is_ok();
                    let _ = response.send(result);
                }
                SessionActorCommand::SetEffort { effort, response } => {
                    snapshot_dirty = true;
                    let result = self.set_effort(effort);
                    let _ = response.send(result);
                }
                SessionActorCommand::SetPermissionMode { mode, response } => {
                    let result = self.set_permission_mode(mode);
                    let _ = response.send(result);
                }
                SessionActorCommand::SetModel {
                    model,
                    provider,
                    response,
                } => {
                    snapshot_dirty = true;
                    let result = self.apply_model_choice(model, None, provider);
                    let _ = response.send(result);
                }
                SessionActorCommand::Recover {
                    expected_last_event_n,
                    reason,
                    settlements,
                    expected_chat,
                    response,
                } => {
                    snapshot_dirty = true;
                    let result = self.acknowledge_recovery(
                        reason,
                        settlements,
                        expected_last_event_n,
                        expected_chat,
                    );
                    let _ = response.send(result);
                }
                SessionActorCommand::TurnFinished {
                    run_id,
                    publication,
                } => {
                    if self
                        .running_turn
                        .as_ref()
                        .is_some_and(|turn| turn.run_id == run_id)
                    {
                        snapshot_dirty = true;
                        self.finish_active_turn(publication);
                        if !self.promotion_suppressed {
                            let _ = self.promote_next_queued(None);
                        } else {
                            self.promotion_suppressed = false;
                        }
                    }
                }
                SessionActorCommand::Drain { deadline, response } => {
                    let result = self.drain(deadline).await;
                    drained = Some((response, result));
                    break;
                }
                SessionActorCommand::SteeringPending { response } => {
                    let _ = response.send(Ok(self.next_claimable().is_some()));
                }
                SessionActorCommand::GateDecision {
                    expected,
                    gate_id,
                    decision,
                    response,
                } => {
                    let result = self.daemon.apply_gate_decision(
                        &self.session_id,
                        expected,
                        &gate_id,
                        &decision,
                    );
                    let _ = response.send(result);
                }
                SessionActorCommand::SubagentSpawn { event, response } => {
                    let result = if self.daemon.is_draining() {
                        Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "daemon is draining",
                        ))
                    } else {
                        self.subagent_spawn(*event)
                    };
                    let _ = response.send(result);
                }
                SessionActorCommand::SubagentProgress { event, response } => {
                    let result = if self.daemon.is_draining() {
                        Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "daemon is draining",
                        ))
                    } else {
                        self.subagent_progress(event)
                    };
                    let _ = response.send(result);
                }
                SessionActorCommand::SubagentSteer { event, response } => {
                    let result = if self.daemon.is_draining() {
                        Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "daemon is draining",
                        ))
                    } else {
                        self.subagent_steer(event)
                    };
                    let _ = response.send(result);
                }
                SessionActorCommand::SubagentClaimSteer {
                    handle,
                    seam,
                    response,
                } => {
                    let result = self.subagent_claim_steer(&handle, seam);
                    let _ = response.send(result);
                }
                SessionActorCommand::SubagentReport { envelope, response } => {
                    let result = if self.daemon.is_draining() {
                        Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "daemon is draining",
                        ))
                    } else {
                        self.subagent_report(*envelope)
                    };
                    let _ = response.send(result);
                }
                SessionActorCommand::SubagentCancel {
                    handle,
                    reason,
                    response,
                } => {
                    let result = self.subagent_cancel(&handle, &reason);
                    let _ = response.send(result);
                }
                SessionActorCommand::SubagentReleaseAll { reason, response } => {
                    let result = self.subagent_release_all("cancelled", &reason);
                    let _ = response.send(result);
                }
                SessionActorCommand::SubagentReleaseIfOrphaned { reason, response } => {
                    if !self.daemon.is_draining()
                        && self.daemon.attached_clients(&self.session_id) == 0
                    {
                        let _ = self.subagent_release_all("disconnected", reason);
                    }
                    let _ = response.send(());
                }
                SessionActorCommand::DeepThinkPhaseTransition { payload, response } => {
                    let result = self.deepthink_transition_phase(payload);
                    let _ = response.send(result);
                }
                SessionActorCommand::DeepThinkEmit { event, response } => {
                    let result = self.deepthink_emit(*event);
                    let _ = response.send(result);
                }
                #[cfg(test)]
                SessionActorCommand::PrimeTurnForInterruptRace {
                    turn_id,
                    terminal_latched,
                    persist_terminal,
                    response,
                } => {
                    snapshot_dirty = true;
                    let result = self.prime_turn_for_interrupt_race(
                        turn_id,
                        terminal_latched,
                        persist_terminal,
                    );
                    let _ = response.send(result);
                }
                SessionActorCommand::ShutdownIfIdle { ack } => {
                    // A queued prompt may have been promoted after the RPC's
                    // initial idle check. Never abort that newly admitted work.
                    if self.running.load(Ordering::Acquire) || !self.reap_finished_turn() {
                        let _ = ack.send(false);
                    } else {
                        let _ = self.subagent_release_all("shutdown", "actor_shutdown");
                        let _ = ack.send(true);
                        break;
                    }
                }
                #[cfg(test)]
                SessionActorCommand::Shutdown { ack } => {
                    let _ = self.subagent_release_all("shutdown", "actor_shutdown");
                    if let Some(turn) = self.running_turn.take() {
                        turn.handle.abort();
                    }
                    let _ = ack.send(());
                    break;
                }
                #[cfg(test)]
                SessionActorCommand::Hold {
                    duration,
                    objective,
                    response,
                } => {
                    snapshot_dirty = true;
                    let result = self.start_hold_with_objective(duration, objective);
                    let _ = response.send(result);
                }
                #[cfg(test)]
                SessionActorCommand::HoldCooperative {
                    objective,
                    response,
                } => {
                    snapshot_dirty = true;
                    let result = self.start_cooperative_hold_with_objective(objective);
                    let _ = response.send(result);
                }
            }
            if snapshot_dirty {
                self.refresh_snapshot();
            }
        }
        let was_idle = self.is_idle();
        // Cleanly release any remaining active subagent leases on channel
        // disconnect or shutdown so no orphaned territory locks outlive the
        // session actor.
        if !self.swarm.active.is_empty() {
            let _ = self.subagent_release_all("disconnected", "actor_exit");
        }
        if let Some(turn) = self.running_turn.take() {
            turn.handle.abort();
        }
        if !was_idle {
            self.refresh_snapshot();
        }
        // Drop buffered replies and close the channel before acknowledging
        // drain. No caller should keep waiting on a command we won't handle.
        drop(self.commands);
        self.daemon
            .remove_actor_if_generation(&self.session_id, self.generation);
        if let Some((response, result)) = drained {
            let _ = response.send(result);
        }
    }

    fn is_idle(&self) -> bool {
        self.running_turn.is_none()
            && !self.running.load(Ordering::Acquire)
            && !self
                .queue
                .iter()
                .any(|item| matches!(item.state.as_str(), "queued" | "injecting"))
            && self.swarm.active.is_empty()
    }

    fn prune_terminal_history(&mut self) {
        QueueItem::prune_history(&mut self.queue);
        if self.objective_reconciliations.len() > MAX_OBJECTIVE_RECONCILIATIONS {
            let drop_count = self.objective_reconciliations.len() - MAX_OBJECTIVE_RECONCILIATIONS;
            self.objective_reconciliations.drain(..drop_count);
        }
    }

    fn active_objective(&self) -> Option<ActiveObjective> {
        self.running_turn
            .as_ref()
            .filter(|turn| !turn.handle.is_finished())
            .map(ActiveTurn::active_objective)
    }

    fn snapshot_value(&self) -> ActorSnapshot {
        ActorSnapshot {
            running: self
                .running_turn
                .as_ref()
                .is_some_and(|turn| !turn.handle.is_finished()),
            queue: self
                .queue
                .iter()
                .filter_map(|item| serde_json::to_value(item).ok())
                .collect(),
            active_objective: self.active_objective(),
            objective_reconciliations: self.objective_reconciliations.clone(),
        }
    }

    fn refresh_snapshot(&self) {
        *self.snapshot.lock().expect("actor snapshot lock poisoned") = self.snapshot_value();
    }

    fn finish_active_turn(&mut self, publication: Option<TurnPublication>) {
        let turn = self.running_turn.take().expect("checked active run");
        self.deepthink.clear_active_thinking();
        self.daemon
            .set_deepthink_thinking_lock(&self.session_id, false);
        // Restore even on drain, before publishing the terminal or promoting
        // another prompt. The restoration itself may emit a live meta event.
        self.apply_override_restore();
        if let Some(TurnPublication {
            guard,
            events,
            session_usage,
            published,
        }) = publication
        {
            self.refresh_snapshot();
            drop(guard);
            let turn_id = turn.turn_id.lock().expect("turn id lock poisoned").clone();
            for event in events {
                let Some(mut frame) = crate::wire::event_to_wire(
                    &self.session_id,
                    event,
                    &self.daemon.event_seq,
                    turn_id.as_deref(),
                ) else {
                    continue;
                };
                if frame.event == "turn_end" {
                    crate::wire::set_session_usage(&mut frame.payload, session_usage);
                    frame.payload["preserved"] = json!(*turn
                        .stop_preserved
                        .lock()
                        .expect("stop facts lock poisoned"));
                    frame.payload["discarded"] = json!(*turn
                        .stop_discarded
                        .lock()
                        .expect("stop facts lock poisoned"));
                }
                self.daemon.publish_live(frame);
            }
            let _ = published.send(());
        }
    }

    async fn drain(&mut self, deadline: tokio::time::Instant) -> DrainOutcome {
        self.promotion_suppressed = true;
        let _ = self.subagent_release_all("shutdown", "daemon_drain");
        let Some(turn) = self.running_turn.as_mut() else {
            self.running.store(false, Ordering::Release);
            return DrainOutcome::Idle;
        };
        if turn.handle.is_finished() || !turn.cooperative {
            // A finished turn needs no cancellation. A synthetic
            // non-cooperative turn cannot be trusted to write a terminal after
            // abort, so it is abandoned outright.
            if turn.cooperative {
                let handle = &mut turn.handle;
                let _ = handle.await;
                self.running_turn = None;
                self.running.store(false, Ordering::Release);
                return self.drain_completion_outcome();
            }
            let turn = self.running_turn.take().expect("non-cooperative turn");
            turn.handle.abort();
            let _ = turn.handle.await;
            self.running.store(false, Ordering::Release);
            return DrainOutcome::Forced;
        }

        turn.cancellation.request_now();
        let run_id = turn.run_id;
        // Keep servicing the engine's steering-port calls while the engine
        // unwinds. Blocking on the turn handle here would deadlock: the engine
        // awaits this actor's mailbox at every seam.
        loop {
            let command = tokio::select! {
                biased;
                _ = tokio::time::sleep_until(deadline) => {
                    return self.abandon_draining_turn(DrainOutcome::Forced);
                }
                command = self.commands.recv() => command,
            };
            let Some(command) = command else {
                return self.abandon_draining_turn(DrainOutcome::Forced);
            };
            match command {
                SessionActorCommand::TurnFinished {
                    run_id: finished,
                    publication,
                } if finished == run_id => {
                    self.finish_active_turn(publication);
                    self.running.store(false, Ordering::Release);
                    return self.drain_completion_outcome();
                }
                SessionActorCommand::TurnFinished { .. } => {}
                // Let the engine unwind and finish any already-issued grant,
                // but do not let cancellation start a fresh durable claim.
                SessionActorCommand::SteeringPending { response } => {
                    let _ = response.send(Ok(false));
                }
                SessionActorCommand::ClaimSteering { response, .. } => {
                    let _ = response.send(Ok(None));
                }
                SessionActorCommand::SteeringDelivered { delivery, response } => {
                    let result = self.steering_delivered(delivery);
                    let _ = response.send(result);
                }
                // Mutations were already refused at the daemon boundary, and
                // the socket loops are closing. Dropping the command drops its
                // response sender, so a late caller sees a clean broken pipe.
                _ => {}
            }
        }
    }

    fn abandon_draining_turn(&mut self, outcome: DrainOutcome) -> DrainOutcome {
        if let Some(turn) = self.running_turn.take() {
            turn.handle.abort();
        }
        self.running.store(false, Ordering::Release);
        outcome
    }

    fn drain_completion_outcome(&self) -> DrainOutcome {
        match Journal::open_existing(&self.daemon.config.kepik_home, &self.session_id).and_then(
            |mut journal| {
                journal.refresh()?;
                Ok(journal.turn_is_open())
            },
        ) {
            Ok(false) => DrainOutcome::Completed,
            Ok(true) | Err(_) => DrainOutcome::Forced,
        }
    }

    #[cfg(test)]
    fn start_chat(
        &mut self,
        prompt: String,
        continuation: Option<String>,
    ) -> io::Result<oneshot::Receiver<u64>> {
        self.start_chat_with_attachments(prompt, continuation, Vec::new())
    }

    fn start_chat_with_attachments(
        &mut self,
        prompt: String,
        continuation: Option<String>,
        attachments: Vec<Value>,
    ) -> io::Result<oneshot::Receiver<u64>> {
        if self.reap_finished_turn() {
            self.running_turn = None;
        }
        if self.running_turn.is_some() {
            // A new request must never be silently lost or silently replace
            // the active objective. Name the two paths that keep both: queue
            // the request for a later seam, or interrupt deliberately.
            return Err(invalid(
                "turn already running; queue this text with method \"queue\" to deliver it after the current turn, or interrupt first",
            ));
        }
        let admission = self
            .daemon
            .admit_turn(&self.session_id, continuation, None)?;
        let defer_queue =
            admission.ended_at_usage_limit && self.queue.iter().any(|item| item.state == "queued");
        let running_guard = RunningFlagGuard::new(self.running.clone());
        let run_id = self.next_run_id;
        self.next_run_id = self.next_run_id.saturating_add(1);
        let (accepted_tx, accepted_rx) = oneshot::channel();
        let task = self.daemon.spawn_turn_task(
            admission,
            prompt,
            attachments,
            running_guard,
            self.command_tx.clone(),
            run_id,
            Some(accepted_tx),
        )?;
        self.quota_retry_run = defer_queue.then_some(run_id);
        self.running_turn = Some(task);
        Ok(accepted_rx)
    }

    fn set_effort(&mut self, mut effort: String) -> io::Result<Value> {
        if self.running_turn.is_some() && !self.reap_finished_turn() {
            return Err(invalid("Cannot change effort during a turn."));
        }
        self.running_turn = None;
        let mut journal = self.daemon.open_client_journal(&self.session_id)?;
        if journal.turn_is_open() || journal.pending_restore_intent()?.is_some() {
            return Err(invalid("Finish session recovery before changing effort."));
        }
        let mut meta = journal.meta();
        // Older clients offer "off" on every connection. On a Chat connection
        // it sends no field, exactly like "default".
        if effort == "off"
            && self.daemon.reasoning_state(&self.session_id, &meta)["configurable"] == true
        {
            effort = "default".into();
        }
        meta.insert("reasoning_effort".into(), json!(effort));
        let state = self.daemon.reasoning_state(&self.session_id, &meta);
        if state["supported"] != true
            || !state["choices"]
                .as_array()
                .is_some_and(|levels| levels.iter().any(|e| e == &effort))
        {
            return Err(invalid(
                "This effort is not supported by the session model and provider.",
            ));
        }
        let mut update = json!({"reasoning_effort":effort});
        if let Some(facts) = self.daemon.facts_snapshot(
            state["provider"].as_str().unwrap_or_default(),
            state["model"].as_str().unwrap_or_default(),
        ) {
            update["model_facts"] = facts;
        }
        journal.emit("meta", update)?;
        self.daemon.publish_model_state(&self.session_id, &meta);
        Ok(state)
    }

    fn set_permission_mode(&mut self, mode: String) -> io::Result<Value> {
        let mut journal = self.daemon.open_client_journal(&self.session_id)?;
        let mut meta = journal.meta();
        meta.insert("permission_mode".into(), json!(mode));
        let state = self.daemon.permissions_state(&self.session_id, &meta);
        journal.emit("meta", json!({"permission_mode": mode}))?;
        self.daemon.publish_live(WireEvent::live(
            &self.session_id,
            self.daemon.next_event_n(&self.session_id),
            "permissions",
            state.clone(),
        ));
        Ok(state)
    }

    /// Actor-side revalidation of an operator-override target, run inside
    /// the loop before any model switch or spawn: no turn running or
    /// open, target is the latest closed turn, and the session is
    /// chat-admissible (no recovery facts). Returns the journal's
    /// current (model, reasoning_effort) for the one-shot switch
    /// bookkeeping, so restoration can reinstate both.
    fn validate_override_target(
        &mut self,
        target: &str,
    ) -> io::Result<(Option<String>, Option<String>)> {
        if self.running_turn.is_some() && !self.reap_finished_turn() {
            return Err(invalid(
                "override_refusal cannot target a turn while a turn is in progress",
            ));
        }
        let mut journal = self.daemon.open_client_journal(&self.session_id)?;
        journal.refresh()?;
        if journal.turn_is_open() {
            return Err(invalid(
                "override_refusal cannot target a turn while a turn is open",
            ));
        }
        let events = journal.read_all()?;
        let last_closed = events
            .iter()
            .rev()
            .find(|event| event.kind() == Some("turn_end"))
            .and_then(|event| event.get("turn_id").and_then(Value::as_str));
        if last_closed != Some(target) {
            return Err(invalid(
                "override_refusal must target the latest closed turn",
            ));
        }
        let recovery = kepik_core::recover_journal(&mut journal)?;
        if journal.turn_is_open() || recovery.requires_operator_review() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "session requires explicit recovery before a new chat turn",
            ));
        }
        let meta = journal.meta();
        Ok((
            meta.get("model").and_then(Value::as_str).map(str::to_owned),
            meta.get("reasoning_effort")
                .and_then(Value::as_str)
                .map(str::to_owned),
        ))
    }

    /// Restore the pre-override model after a one-shot override turn.
    /// Best-effort by design: the switch itself is the durable fact if
    /// the daemon dies mid-turn; a later attach shows the true model.
    fn apply_override_restore(&mut self) {
        let Some((previous, effort)) = self.override_restore_model.take() else {
            return;
        };
        let current = self
            .daemon
            .open_client_journal(&self.session_id)
            .map(|journal| {
                journal
                    .meta()
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .ok()
            .flatten();
        if current.as_deref() != Some(previous.as_str()) {
            let _ = self.set_model_inner(previous, Some(effort));
        }
    }

    fn set_model(&mut self, model: String) -> io::Result<Value> {
        self.set_model_inner(model, None)
    }

    /// `restore_effort: Some(Some(prior))` reinstates the pre-switch
    /// reasoning effort (one-shot override restore); `Some(None)` and
    /// `None` keep the historical behavior: reset a present
    /// `reasoning_effort` to `default` on a model change.
    fn set_model_inner(
        &mut self,
        model: String,
        restore_effort: Option<Option<String>>,
    ) -> io::Result<Value> {
        self.apply_model_choice(model, restore_effort, None)
    }

    fn apply_model_choice(
        &mut self,
        model: String,
        restore_effort: Option<Option<String>>,
        provider: Option<String>,
    ) -> io::Result<Value> {
        require_real_model(Some(&model))?;
        if self.running_turn.is_some() && !self.reap_finished_turn() {
            return Err(invalid("cannot change model while a turn is running"));
        }
        self.running_turn = None;
        let mut journal = self.daemon.open_client_journal(&self.session_id)?;
        let _lease = if provider.is_some() {
            let lease = journal.try_acquire_turn_lease()?;
            journal.refresh()?;
            Some(lease)
        } else {
            None
        };
        if provider.is_none() && journal.meta().contains_key("connection") {
            return Err(invalid(
                "This model is pinned. Use the paired model picker.",
            ));
        }
        if journal.turn_is_open() || journal.pending_restore_intent()?.is_some() {
            return Err(invalid("Finish session recovery before changing model."));
        }
        let mut update = json!({"model":model});
        let facts = self
            .daemon
            .facts_snapshot(provider.as_deref().unwrap_or_default(), &model);
        if facts.is_some() || journal.meta().contains_key("model_facts") {
            update["model_facts"] = facts.unwrap_or(Value::Null);
        }
        if let Some(id) = &provider {
            update["model_switch"] = json!(true);
            update["connection"] = json!((!id.is_empty()).then_some(id));
        }
        match &restore_effort {
            Some(Some(prior)) => {
                update["reasoning_effort"] = json!(prior);
            }
            _ if journal.meta().contains_key("reasoning_effort") => {
                update["reasoning_effort"] = json!("default");
            }
            _ => {}
        }
        let row = journal.emit("meta", update)?;
        let composer = self.daemon.composer_metadata(&model, row.n());
        let mut event = with_composer(
            json!({"model": model, "context_boundary_n": row.n().unwrap_or_default()}),
            composer.as_ref(),
        );
        self.daemon
            .add_model_state(&mut event, &self.session_id, &journal.meta());
        if let Some(id) = provider {
            // The empty ID explicitly clears a previous connection on every client.
            self.daemon.describe_switch(&mut event, &id, &model);
        }
        self.daemon.publish_live(WireEvent::live(
            &self.session_id,
            self.daemon.next_event_n(&self.session_id),
            "meta",
            event.clone(),
        ));
        let mut sessions = self
            .daemon
            .sessions
            .write()
            .expect("daemon session registry lock poisoned");
        if let Some(summary) = sessions.get_mut(&self.session_id) {
            summary.model = model.clone();
        }
        drop(sessions);
        event.as_object_mut().unwrap().remove("context_boundary_n");
        event["accepted"] = json!(true);
        event["session_id"] = json!(self.session_id);
        Ok(event)
    }

    /// Settle every recovery fact that exists now. Refuses while a turn runs
    /// or a restore intent is pending.
    ///
    /// B2 settlement: every in-doubt `write`/`edit` must carry an operator
    /// decision (`applied` | `not_applied` | `unknown`); silence is refused
    /// with the call ids named, and a decision for a call that is not
    /// currently in doubt is a usage error. Each decision appends ONE linked
    /// terminal `tool_result` row before the open turn is closed with its
    /// `interrupted` terminal; a `recovery_acknowledged` row then records the
    /// scope and every decision. Nothing is ever replayed.
    fn acknowledge_recovery(
        &mut self,
        reason: String,
        settlements: BTreeMap<String, kepik_core::tools::receipt::SettlementDecision>,
        expected_last_event_n: Option<u64>,
        expected_chat: Option<(String, u64)>,
    ) -> io::Result<Value> {
        use kepik_core::tools::receipt::{is_workspace_mutation, settlement_row};

        if self.running_turn.is_some() && !self.reap_finished_turn() {
            return Err(invalid(
                "cannot acknowledge recovery while a turn is running",
            ));
        }
        self.running_turn = None;
        let mut journal = self.daemon.open_client_journal(&self.session_id)?;
        // Another process may still own the foreground turn. Take its lock
        // before refreshing the evidence and hold it through the durable ACK.
        let lease = journal.try_acquire_turn_lease()?;
        journal.refresh()?;
        if journal.pending_restore_intent()?.is_some() {
            return Err(invalid(
                "a checkpoint restore intent is pending; resolve the restore before acknowledging recovery",
            ));
        }
        let before = kepik_core::recover_journal(&mut journal)?;
        // A Desktop decision applies only to the snapshot the user reviewed.
        // Compare inside the serialized actor, before writing any settlements.
        if expected_last_event_n.is_some() && expected_last_event_n != before.last_event_n {
            return Err(invalid(
                "Session changed during review. Reload the session before continuing.",
            ));
        }
        let was_open = journal.turn_is_open();
        let folderless = self.daemon.config.folderless;
        if journal.is_folderless()? != folderless {
            return Err(invalid("The conversation scope changed."));
        }
        if folderless {
            let Some((turn, last)) = expected_chat else {
                return Err(invalid("Reload the conversation before recovery."));
            };
            if !was_open
                || before.turn_id.as_deref() != Some(&turn)
                || before.last_event_n != Some(last)
                || before.terminal_event_n.is_some()
                || !before.in_flight_effects.is_empty()
                || !before.steering_facts.is_empty()
                || !settlements.is_empty()
            {
                return Err(invalid(
                    "The unfinished reply changed or requires additional review.",
                ));
            }
        }
        if !was_open && !before.requires_operator_review() {
            if !settlements.is_empty() {
                return Err(invalid(
                    "recover settlements name no in-doubt call in this session",
                ));
            }
            return Ok(json!({
                "acknowledged": false,
                "session_id": self.session_id,
                "detail": "no recovery facts to acknowledge",
            }));
        }
        // Both refusals happen before any row is written: a refused
        // acknowledgement must not close the turn or record a partial decision.
        let in_doubt: Vec<(String, u64, String)> = before
            .in_flight_effects
            .iter()
            .filter(|effect| {
                effect.disposition == kepik_core::RecoveryDisposition::Uncertain
                    && is_workspace_mutation(&effect.tool)
            })
            .map(|effect| (effect.call_id.clone(), effect.action_n, effect.tool.clone()))
            .collect();
        for call_id in settlements.keys() {
            if !in_doubt.iter().any(|(id, _, _)| id == call_id) {
                return Err(invalid(format!(
                    "recover settlement for call '{call_id}' refused: the call is not currently in doubt in this session"
                )));
            }
        }
        let missing: Vec<&str> = in_doubt
            .iter()
            .filter(|(call_id, _, _)| !settlements.contains_key(call_id))
            .map(|(call_id, _, _)| call_id.as_str())
            .collect();
        if !missing.is_empty() {
            return Err(invalid(format!(
                "recovery acknowledgement refused: in-doubt write/edit call(s) {} need an operator decision (applied | not_applied | unknown); no decision was recorded",
                missing.join(", ")
            )));
        }
        // One linked terminal row per decision, in action order. The row is
        // an attestation (`settled_by: "operator"`), never an observation.
        let events = journal.read_all()?;
        let mut decided = Vec::new();
        for (call_id, action_n, tool) in &in_doubt {
            let decision = settlements
                .get(call_id)
                .copied()
                .expect("every in-doubt call was checked for a decision");
            let action = events
                .iter()
                .find(|row| row.n() == Some(*action_n))
                .ok_or_else(|| {
                    invalid(format!(
                        "recover settlement cannot find the action row for call '{call_id}'"
                    ))
                })?;
            let row = settlement_row(action, decision).ok_or_else(|| {
                invalid(format!(
                    "recover settlement cannot link the action row for call '{call_id}'"
                ))
            })?;
            let emitted = journal.emit("tool_result", row)?;
            decided.push(json!({
                "call_id": call_id,
                "tool": tool,
                "decision": decision.as_str(),
                "action_id": format!("ev:{action_n}"),
                "settlement_n": emitted.n(),
            }));
        }
        // Children that died with the daemon end before their turn does.
        // Children that a client drives through this daemon are still alive.
        if self.swarm.active.is_empty() {
            kepik_core::settle_lost_subagents(&self.daemon.config.kepik_home, &mut journal)?;
        }
        if was_open {
            journal.emit(
                "turn_end",
                json!({
                    "reason": "interrupted",
                    "status": "cancelled",
                    "turn_id": before.turn_id,
                    "detail": "closed by explicit operator recovery; no request or effect was replayed",
                }),
            )?;
        }
        let through_n = journal
            .read_all()?
            .last()
            .and_then(|event| event.n())
            .unwrap_or(0);
        let resume_kinds: Vec<&str> = before
            .resume_facts
            .iter()
            .map(|f| f.kind.as_str())
            .collect();
        let steering_kinds: Vec<&str> = before
            .steering_facts
            .iter()
            .map(|f| f.kind.as_str())
            .collect();
        journal.emit(
            kepik_core::RECOVERY_ACKNOWLEDGED_KIND,
            json!({
                "through_n": through_n,
                "reason": reason,
                "closed_open_turn": was_open,
                "turn_id": before.turn_id,
                "prior_disposition": before.disposition,
                "resume_facts": resume_kinds,
                "steering_facts": steering_kinds,
                "in_flight_effects": decided,
            }),
        )?;
        let after = kepik_core::recover_journal(&mut journal)?;
        drop(lease);
        self.apply_override_restore();
        // Marking an unfinished chat reply never submits another message.
        if !folderless {
            self.promotion_suppressed = false;
            let _ = self.promote_next_queued(None);
        }
        let mut reply = json!({
            "acknowledged": true,
            "session_id": self.session_id,
            "through_n": through_n,
            "closed_open_turn": was_open,
            "settlements": decided,
            "recovery_required": journal.turn_is_open() || after.requires_operator_review(),
        });
        if folderless {
            reply["turn_id"] = json!(before.turn_id);
        }
        Ok(reply)
    }

    fn interrupt(&mut self) -> io::Result<Value> {
        self.interrupt_with_mode("now")
    }

    /// Explicit `interrupt{mode}`. `now` answers like the mode-less call plus
    /// the mode; `message` only arms a stop at the end of the current
    /// message, so it reports `armed` and never claims `interrupted` yet.
    fn interrupt_moded(&mut self, mode: &str) -> io::Result<Value> {
        if !matches!(mode, "now" | "message") {
            return Err(invalid("interrupt mode must be now or message"));
        }
        let cooperative = self
            .running_turn
            .as_ref()
            .is_some_and(|turn| turn.cooperative && !turn.handle.is_finished());
        let mut value = self.interrupt_with_mode(mode)?;
        value["mode"] = Value::String(mode.into());
        if mode == "message"
            && cooperative
            && value["delivery"] != "idle"
            && value["terminal_already_emitted"].is_null()
        {
            value["armed"] = Value::Bool(true);
            value["interrupted"] = Value::Bool(false);
        }
        Ok(value)
    }

    fn interrupt_with_mode(&mut self, mode: &str) -> io::Result<Value> {
        let Some(turn) = self.running_turn.as_ref() else {
            return Ok(json!({
                "accepted": true,
                "session_id": self.session_id,
                "delivery": "idle",
                "interrupted": false,
            }));
        };
        let terminal = turn.terminal_latched.load(Ordering::Acquire);
        if turn.handle.is_finished() || (turn.cooperative && terminal) {
            return Ok(json!({
                "accepted": true,
                "session_id": self.session_id,
                "delivery": "idle",
                "interrupted": false,
            }));
        }
        if terminal {
            self.running.store(false, Ordering::Release);
            return Ok(json!({
                "accepted": true,
                "session_id": self.session_id,
                "delivery": "accepted",
                "interrupted": true,
                "terminal_already_emitted": true,
            }));
        }
        let interrupted_gates = self.daemon.interrupt_pending_gates(&self.session_id)?;
        let is_cooperative = turn.cooperative;
        if mode != "message" {
            let _ = self.subagent_release_all("cancelled", "turn_interrupted");
        }
        if is_cooperative {
            self.promotion_suppressed = true;
            let turn = self
                .running_turn
                .as_ref()
                .expect("cooperative active turn was present");
            let changed = if mode == "message" {
                turn.cancellation.request_message()
            } else {
                turn.cancellation.request_now()
            };
            if mode == "message" {
                turn.stop_preserved
                    .lock()
                    .expect("stop facts lock poisoned")
                    .push("current_message".into());
                turn.stop_discarded
                    .lock()
                    .expect("stop facts lock poisoned")
                    .push("pending_tool_lot".into());
            }
            return Ok(json!({
                "accepted": true,
                "session_id": self.session_id,
                "delivery": "accepted",
                "interrupted": true,
                "cancellation_requested": changed,
                "interrupted_gates": interrupted_gates,
            }));
        }

        let turn = self
            .running_turn
            .take()
            .expect("synthetic active turn was present");
        turn.cancellation.request_now();
        turn.handle.abort();
        self.running.store(false, Ordering::Release);
        let turn_id = turn
            .turn_id
            .lock()
            .expect("turn id lock poisoned")
            .clone()
            .unwrap_or_else(|| format!("turn_{}", uuid::Uuid::new_v4().simple()));
        let mut journal = self.daemon.open_client_journal(&self.session_id)?;
        journal.refresh()?;
        let already_terminated = journal.read_all()?.iter().any(|event| {
            event.kind() == Some("turn_end")
                && event
                    .get("turn_id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| id == turn_id)
        });
        if already_terminated {
            return Ok(json!({
                "accepted": true,
                "session_id": self.session_id,
                "delivery": "accepted",
                "interrupted": true,
                "terminal_already_emitted": true,
            }));
        }
        journal
            .emit(
                "turn_end",
                json!({"reason": "interrupted", "status": "cancelled", "turn_id": turn_id}),
            )
            .map_err(|error| io::Error::other(error.to_string()))?;
        turn.terminal_latched.store(true, Ordering::Release);
        let event_n = self.daemon.next_event_n(&self.session_id);
        self.daemon.publish_live(WireEvent::live(
            &self.session_id,
            event_n,
            "turn_end",
            json!({"reason": "interrupted", "status": "cancelled", "turn_id": turn_id}),
        ));
        Ok(json!({
            "accepted": true,
            "session_id": self.session_id,
            "delivery": "accepted",
            "interrupted": true,
            "interrupted_gates": interrupted_gates,
        }))
    }

    #[cfg(test)]
    fn queue(
        &mut self,
        text: Option<String>,
        mode: Option<String>,
        cqid: Option<String>,
    ) -> io::Result<Value> {
        self.queue_with_reconciliation(text, mode, cqid, None)
    }

    #[cfg(test)]
    fn queue_with_reconciliation(
        &mut self,
        text: Option<String>,
        mode: Option<String>,
        cqid: Option<String>,
        reconciliation: Option<String>,
    ) -> io::Result<Value> {
        self.queue_with_reconciliation_and_attachments(text, mode, cqid, reconciliation, Vec::new())
    }

    fn queue_with_reconciliation_and_attachments(
        &mut self,
        text: Option<String>,
        mode: Option<String>,
        cqid: Option<String>,
        reconciliation: Option<String>,
        attachments: Vec<Value>,
    ) -> io::Result<Value> {
        if text.is_none() && attachments.is_empty() {
            if reconciliation.is_some() {
                return Err(invalid("queue reconciliation requires text"));
            }
            return Ok(json!({
                "session_id": self.session_id,
                "queue": self.queue,
                "queue_max": QUEUE_MAX,
                "turn_running": !self.reap_finished_turn(),
                "active_objective": self.active_objective(),
                "objective_reconciliations": self.objective_reconciliations,
            }));
        }
        let text = text.unwrap_or_default();
        if !text.trim().is_empty() || attachments.is_empty() {
            steering_validation::validate_text(&text).map_err(io::Error::other)?;
        }
        let mode = mode.unwrap_or_else(|| "seam".into());
        if !matches!(mode.as_str(), "seam" | "message" | "now") {
            return Err(invalid("queue mode must be seam, message, or now"));
        }
        let decision = resolve_queue_reconciliation_decision(&mode, reconciliation.as_deref())?;
        let journal = self.daemon.open_client_journal(&self.session_id)?;
        let rows = journal.events();
        // Cancelled items disappear from the restarted actor's snapshot, but
        // their acceptance still owns the client submission ID.
        if let Some((cqid, qid, accepted_text, accepted_attachments)) =
            cqid.as_deref().and_then(|cqid| {
                rows.iter().find_map(|row| {
                    if row.kind() == Some("queue_added")
                        && row.get("cqid").and_then(Value::as_str) == Some(cqid)
                    {
                        Some((
                            cqid,
                            row.get("qid")?.as_str()?,
                            row.get("text").and_then(Value::as_str)?,
                            row.get("attachments")
                                .and_then(Value::as_array)
                                .map(Vec::as_slice)
                                .unwrap_or_default(),
                        ))
                    } else {
                        None
                    }
                })
            })
        {
            // Idempotency means "the same submission again", not "this ID was
            // used once". Reusing the ID with DIFFERENT text must never be
            // acknowledged while the new text is discarded: that loses a
            // request the caller believes was accepted.
            // The journal holds the redacted form of both.
            if accepted_text != redact_text_full(&text) {
                return Err(invalid(
                    "cqid already accepted with different text; submit the new text without that cqid, or edit the queued item explicitly",
                ));
            }
            if !accepted_attachments.iter().eq(attachments
                .iter()
                .map(redact_value)
                .collect::<Vec<_>>()
                .iter())
            {
                return Err(invalid("cqid already accepted with different attachments"));
            }
            // A copy that never ran must not read as a success.
            let delivery = rows
                .iter()
                .rev()
                .find(|row| {
                    row.kind().is_some_and(|kind| kind.starts_with("queue_"))
                        && row.get("qid").and_then(Value::as_str) == Some(qid)
                })
                .and_then(|row| row.get("state")?.as_str())
                .filter(|state| matches!(*state, "expired" | "cancelled"))
                .unwrap_or("duplicate");
            let existing_reconciliation = self
                .objective_reconciliations
                .iter()
                .rfind(|record| record.qid == qid)
                .cloned();
            return Ok(json!({
                "accepted": true,
                "idempotent": true,
                "session_id": self.session_id,
                "qid": qid,
                "cqid": cqid,
                "queue": self.queue,
                "delivery": delivery,
                "turn_running": !self.reap_finished_turn(),
                "active_objective": self.active_objective(),
                "objective_reconciliation": existing_reconciliation,
                "objective_reconciliations": self.objective_reconciliations,
            }));
        }
        let validation_text = if text.trim().is_empty() {
            "attachment"
        } else {
            text.as_str()
        };
        kepik_core::SteeringLedger::from_journal_events(rows)
            .validate_enqueue_text(validation_text)
            .map_err(io::Error::other)?;
        drop(journal);
        if self.reap_finished_turn() {
            self.running_turn = None;
        }
        let qid = format!("q_{}_{}", self.session_id, uuid::Uuid::new_v4().simple());
        let cqid = cqid.unwrap_or_else(|| qid.clone());
        let has_media = !attachments.is_empty();
        let item = QueueItem {
            qid: qid.clone(),
            cqid,
            text,
            has_media,
            state: "queued".into(),
            queued_ts: unix_seconds(),
            queued_by: "client".into(),
            origin_client: None,
            origin_session: Some(self.session_id.clone()),
            handle: None,
            seam: None,
            reason: None,
            detail: None,
            event_n: None,
            replayed: false,
            mode: Some(mode.clone()),
            revision: 1,
            claim_id: None,
            attachments,
        };
        let reconciliation_record = self.active_objective().map(|prior| {
            ObjectiveReconciliationRecord::for_queue(
                decision, &mode, &qid, &item.cqid, prior, &item.text,
            )
        });
        let extra = match &reconciliation_record {
            Some(record) => json!({"objective_reconciliation": record}),
            None => json!({}),
        };
        self.persist_queue_event_with("queue_added", &item, extra)?;
        self.queue.push(item.clone());
        if let Some(record) = reconciliation_record.clone() {
            self.objective_reconciliations.push(record);
        }
        self.sync_queue_cache();
        self.publish_queue_with_reconciliation(
            "queue_added",
            Some(&item),
            reconciliation_record.as_ref(),
        );
        let mut stop = json!({
            "mode": mode,
            "stops": false,
            "armed": false,
            "effected": false,
            "interrupted": false,
        });
        if mode == "now" {
            let interrupt = self.interrupt_with_mode("now")?;
            if interrupt["delivery"] == "idle" {
                stop["no_target"] = Value::Bool(true);
            } else {
                // An immediate queued replacement may run after the stop.
                self.promotion_suppressed = false;
                stop["stops"] = Value::Bool(true);
                stop["armed"] = Value::Bool(true);
                stop["effected"] = interrupt["interrupted"].clone();
                stop["interrupted"] = interrupt["interrupted"].clone();
            }
        } else if mode == "message" {
            if let Some(turn) = self.running_turn.as_ref().filter(|turn| {
                !(turn.handle.is_finished() || turn.terminal_latched.load(Ordering::Acquire))
            }) {
                stop["stops"] = Value::Bool(true);
                stop["armed"] = Value::Bool(true);
                stop["cancellation_requested"] = Value::Bool(turn.cancellation.request_message());
            } else {
                stop["no_target"] = Value::Bool(true);
            }
        }
        let delivery = if self.running_turn.is_none() && !self.promotion_suppressed {
            match self.promote_next_queued(Some(&qid)) {
                Ok(())
                    if self
                        .queue
                        .iter()
                        .any(|item| item.qid == qid && item.state == "promoted") =>
                {
                    "promoted"
                }
                Ok(()) => "queued",
                Err(_) => "expired",
            }
        } else {
            "queued"
        };
        Ok(json!({
            "accepted": true,
            "session_id": self.session_id,
            "qid": qid,
            "cqid": item.cqid,
            "queue": self.queue,
            "delivery": delivery,
            "stop": stop,
            "turn_running": !self.reap_finished_turn(),
            "active_objective": self.active_objective(),
            "objective_reconciliation": reconciliation_record,
            "objective_reconciliations": self.objective_reconciliations,
        }))
    }

    fn queue_edit(&mut self, qid: String, text: String) -> io::Result<Value> {
        // Same payload contract as enqueue: refuse before any state changes.
        steering_validation::validate_text(&text).map_err(io::Error::other)?;
        let index = self
            .queue
            .iter()
            .position(|item| item.qid == qid)
            .ok_or_else(|| invalid("unknown_qid"))?;
        if self.queue[index].state != "queued" {
            return Err(invalid("too_late"));
        }
        // Journal first: memory changes only after the durable row exists.
        let mut updated = self.queue[index].clone();
        updated.text = text;
        updated.revision = updated.revision.saturating_add(1);
        self.persist_queue_event("queue_updated", &updated)?;
        self.queue[index] = updated.clone();
        self.sync_queue_cache();
        self.publish_queue("queue_updated", Some(&updated));
        Ok(json!({"accepted": true, "qid": qid, "queue": self.queue}))
    }

    fn queue_cancel(&mut self, qid: String) -> io::Result<Value> {
        let index = self
            .queue
            .iter()
            .position(|item| item.qid == qid)
            .ok_or_else(|| invalid("unknown_qid"))?;
        if self.queue[index].state != "queued" {
            return Err(invalid("too_late"));
        }
        let mut cancelled = self.queue[index].clone();
        cancelled.state = "cancelled".into();
        cancelled.reason = Some("user".into());
        self.persist_queue_event("queue_cancelled", &cancelled)?;
        self.finish_queue_item(index, "queue_cancelled", &cancelled, None);
        Ok(json!({"accepted": true, "qid": qid, "queue": self.queue}))
    }

    /// Apply a journaled terminal transition. Pruning can shift every index
    /// or even remove the transitioned item, so publish its exact saved value.
    fn finish_queue_item(
        &mut self,
        index: usize,
        kind: &str,
        item: &QueueItem,
        reconciliation: Option<&ObjectiveReconciliationRecord>,
    ) {
        self.queue[index] = item.clone();
        if let Some(record) = reconciliation {
            self.objective_reconciliations.push(record.clone());
        }
        self.prune_terminal_history();
        self.sync_queue_cache();
        self.publish_queue_with_reconciliation(kind, Some(item), reconciliation);
    }

    /// FIFO head eligible for a seam claim. An earlier `injecting` item (a
    /// live claim or an uncertain one recovered from the journal) holds the
    /// head: nothing may overtake it. `message`/`now` items start a new turn
    /// through promotion instead and are never injected at a seam.
    fn next_claimable(&self) -> Option<usize> {
        if self
            .running_turn
            .as_ref()
            .is_some_and(|turn| self.quota_retry_run == Some(turn.run_id))
        {
            return None;
        }
        for (index, item) in self.queue.iter().enumerate() {
            match item.state.as_str() {
                "injecting" => return None,
                // A steering seam only carries text. Keep the FIFO head for
                // idle promotion so every attachment reaches its own turn.
                "queued" if item.has_media => return None,
                "queued" if item.mode.as_deref().unwrap_or("seam") == "seam" => return Some(index),
                _ => {}
            }
        }
        None
    }

    /// `ClaimSteering`: CAS `Pending@revision -> Claimed` for the engine
    /// running this session's turn. `queue_claimed` is durable before the
    /// grant leaves the actor; an append failure grants nothing and leaves
    /// the item pending. Edits and cancels that the actor processed earlier
    /// are already in the claimed revision; later ones see `injecting` and
    /// answer `too_late`.
    fn claim_steering(
        &mut self,
        request: kepik_core::steering::SeamClaimRequest,
    ) -> io::Result<Option<kepik_core::steering::ClaimGrant>> {
        let Some(turn) = self.running_turn.as_ref() else {
            return Err(invalid("steering claim without an active turn"));
        };
        let active = turn.turn_id.lock().expect("turn id lock poisoned").clone();
        if active.as_deref() != Some(request.turn_id.as_str()) {
            return Err(invalid("steering claim for a turn that is not active"));
        }
        if !matches!(request.seam.as_str(), "A" | "C") {
            return Err(invalid("steering claim seam must be A or C"));
        }
        // A stop may have reached this mailbox after the engine's pre-check.
        // Recheck here, where stops (message or now) and claims are ordered.
        if turn.cancellation.message_stop_requested() {
            return Ok(None);
        }
        let Some(index) = self.next_claimable() else {
            return Ok(None);
        };
        let claim_id = format!("clm_{}", uuid::Uuid::new_v4().simple());
        let mut claimed = self.queue[index].clone();
        claimed.state = "injecting".into();
        claimed.seam = Some(request.seam.clone());
        claimed.claim_id = Some(claim_id.clone());
        self.persist_queue_event_with(
            "queue_claimed",
            &claimed,
            json!({"turn_id": request.turn_id}),
        )?;
        self.queue[index] = claimed.clone();
        self.sync_queue_cache();
        self.publish_queue("queue_updated", Some(&claimed));
        Ok(Some(kepik_core::steering::ClaimGrant {
            qid: claimed.qid,
            cqid: claimed.cqid,
            text: claimed.text,
            has_media: claimed.has_media,
            queued_by: claimed.queued_by,
            origin_client: claimed.origin_client,
            origin_session: claimed.origin_session,
            revision: claimed.revision,
            claim_id,
        }))
    }

    /// Engine acknowledgement that the steering `user` row for a grant is
    /// durable. Journals `queue_injected` with the same claim identity. The
    /// `user` row is already the delivery fact, so a lost acknowledgement is
    /// repaired by replay, never by redelivery.
    fn steering_delivered(
        &mut self,
        delivery: kepik_core::steering::SteeringDelivery,
    ) -> io::Result<()> {
        let index = self
            .queue
            .iter()
            .position(|item| item.qid == delivery.qid)
            .ok_or_else(|| invalid("unknown_qid"))?;
        let current = &self.queue[index];
        if current.claim_id.as_deref() != Some(delivery.claim_id.as_str())
            || current.revision != delivery.revision
        {
            return Err(invalid(
                "steering delivery does not match the durable claim",
            ));
        }
        if current.state == "injected" {
            return Ok(());
        }
        if current.state != "injecting" {
            return Err(invalid("steering delivery for an item that is not claimed"));
        }
        let mut injected = current.clone();
        injected.state = "injected".into();
        injected.seam = Some(delivery.seam.clone());
        let merge_record = self.active_objective().and_then(|prior| {
            let already_recorded = self.objective_reconciliations.iter().any(|existing| {
                existing.qid == injected.qid
                    && existing.decision
                        == crate::objective::ObjectiveReconciliationDecision::MergeQueuedFollowup
                    && existing.prior_objective.request_id == prior.request_id
            });
            (!already_recorded).then(|| {
                ObjectiveReconciliationRecord::for_merged_followup(
                    injected.mode.as_deref().unwrap_or("seam"),
                    &injected.qid,
                    &injected.cqid,
                    prior,
                    &injected.text,
                )
            })
        });
        let mut extra = json!({"turn_id": delivery.turn_id, "user_n": delivery.user_n});
        if let Some(record) = &merge_record {
            extra["objective_reconciliation"] = json!(record);
        }
        self.persist_queue_event_with("queue_injected", &injected, extra)?;
        self.finish_queue_item(index, "queue_injected", &injected, merge_record.as_ref());
        Ok(())
    }

    fn promote_next_queued(&mut self, submitted_qid: Option<&str>) -> io::Result<()> {
        if !self.queue.iter().any(|item| item.state == "queued") {
            return Ok(());
        }
        let mut journal = self.daemon.open_client_journal(&self.session_id)?;
        journal.refresh()?;
        let events = journal.events();
        // The engine's `SteeringInjected` notification is best effort. A
        // marked steering `user` row is the delivery commit, so reconcile
        // from the journal before choosing anything to promote.
        self.reconcile_delivered_steering(events)?;
        let Some(index) = self.queue.iter().position(|item| item.state == "queued") else {
            return Ok(());
        };
        require_real_model(journal.meta().get("model").and_then(Value::as_str))?;
        let recovery = kepik_core::recover_events(events)?;
        if journal.turn_is_open()
            || recovery.requires_operator_review()
            || journal.pending_restore_intent()?.is_some()
        {
            // Keep the accepted prompt editable and durable; do not expire it
            // merely because the earlier turn needs operator recovery.
            return Ok(());
        }
        // A settled usage limit is safe to retry manually, but automatically
        // starting another turn would consume the next prompt on the same
        // blocked route. A fresh idle submission may start only itself. If
        // work is waiting, leave the FIFO intact until an explicit chat turn.
        if submitted_qid != Some(self.queue[index].qid.as_str())
            && ended_at_usage_limit(events, &recovery)
        {
            return Ok(());
        }
        drop(journal);
        let mut injecting = self.queue[index].clone();
        injecting.state = "injecting".into();
        injecting.seam = Some("idle".into());
        self.persist_queue_event("queue_updated", &injecting)?;
        self.queue[index] = injecting;
        self.sync_queue_cache();
        self.publish_queue("queue_updated", Some(&self.queue[index]));
        let prompt = self.queue[index].text.clone();
        let attachments = self.queue[index].attachments.clone();
        let promoting_qid = self.queue[index].qid.clone();
        let running_guard = RunningFlagGuard::new(self.running.clone());
        let run_id = self.next_run_id;
        self.next_run_id = self.next_run_id.saturating_add(1);
        // The claim above changed the journal. Admit against the new rows,
        // and handle admission errors exactly like other promotion failures.
        let turn = self
            .daemon
            .admit_turn(&self.session_id, None, Some(&promoting_qid))
            .and_then(|admission| {
                self.daemon.spawn_turn_task(
                    admission,
                    prompt,
                    attachments,
                    running_guard,
                    self.command_tx.clone(),
                    run_id,
                    None,
                )
            });
        let turn = match turn {
            Ok(turn) => turn,
            Err(error) => {
                let mut expired = self.queue[index].clone();
                expired.state = "expired".into();
                expired.reason = Some("promote_failed".into());
                expired.detail = Some(error.to_string());
                // If this append fails the item stays `injecting`: visibly
                // non-editable and non-promotable rather than a memory-only
                // terminal state the journal does not prove.
                self.persist_queue_event("queue_updated", &expired)?;
                self.finish_queue_item(index, "queue_updated", &expired, None);
                return Err(error);
            }
        };
        // Keep the turn handle before any further fallible write so a journal
        // error cannot detach a running turn from the actor.
        self.running_turn = Some(turn);
        let mut promoted = self.queue[index].clone();
        promoted.state = "promoted".into();
        promoted.event_n = Some(run_id);
        self.persist_queue_event("queue_injected", &promoted)?;
        self.finish_queue_item(index, "queue_injected", &promoted, None);
        Ok(())
    }

    /// Mark live items whose text the journal already proves was delivered
    /// (a `user` row carrying `steer_qid`). Journal first, memory second.
    fn reconcile_delivered_steering(
        &mut self,
        events: &[kepik_core::journal::JournalEvent],
    ) -> io::Result<()> {
        for event in events {
            if event.kind() != Some("user") {
                continue;
            }
            let Some(qid) = event.get("steer_qid").and_then(Value::as_str) else {
                continue;
            };
            let Some(index) = self
                .queue
                .iter()
                .position(|item| item.qid == qid && item.state == "queued")
            else {
                continue;
            };
            let mut injected = self.queue[index].clone();
            injected.state = "injected".into();
            if injected.seam.is_none() {
                injected.seam = Some("reconciled".into());
            }
            self.persist_queue_event("queue_injected", &injected)?;
            self.finish_queue_item(index, "queue_injected", &injected, None);
        }
        Ok(())
    }

    fn sync_queue_cache(&self) {
        // Queue authority lives in this SessionActor and its journal events.
        // Attach/replay rebuilds from journal truth; no daemon-wide mutable
        // queue cache may compete with the actor.
    }

    fn persist_queue_event(&self, kind: &str, item: &QueueItem) -> io::Result<()> {
        self.persist_queue_event_with(kind, item, json!({}))
    }

    /// Append one queue row: the item projection plus row-only facts
    /// (`turn_id`, `user_n`) that are not part of the 15-key wire item.
    fn persist_queue_event_with(
        &self,
        kind: &str,
        item: &QueueItem,
        extra: Value,
    ) -> io::Result<()> {
        let mut row =
            serde_json::to_value(item).map_err(|error| io::Error::other(error.to_string()))?;
        if let (Value::Object(row), Value::Object(extra)) = (&mut row, extra) {
            row.extend(extra);
        }
        #[cfg(test)]
        if let Some(fault) = self.daemon.queue_fault_for_test(kind) {
            return Err(fault);
        }
        let mut journal = self.daemon.open_client_journal(&self.session_id)?;
        journal.emit(kind, row)?;
        Ok(())
    }

    fn publish_queue(&self, kind: &str, item: Option<&QueueItem>) {
        self.publish_queue_with_reconciliation(kind, item, None);
    }

    fn publish_queue_with_reconciliation(
        &self,
        kind: &str,
        item: Option<&QueueItem>,
        reconciliation: Option<&ObjectiveReconciliationRecord>,
    ) {
        let event_n = self.daemon.next_event_n(&self.session_id);
        let turn_running = self
            .running_turn
            .as_ref()
            .is_some_and(|turn| !turn.handle.is_finished());
        let queue = self
            .queue
            .iter()
            .filter_map(|item| serde_json::to_value(item).ok())
            .collect::<Vec<_>>();
        let mut payload = json!({
            "v": 1,
            "queue": queue,
            "phase": if turn_running { "running" } else { "idle" },
            "turn_running": turn_running,
            "active_objective": self.active_objective(),
            "ts": unix_seconds(),
        });
        if let Some(item) = item {
            payload["qid"] = Value::String(item.qid.clone());
            payload["item"] = serde_json::to_value(item).unwrap_or(Value::Null);
        }
        if let Some(record) = reconciliation {
            payload["objective_reconciliation"] =
                serde_json::to_value(record).unwrap_or(Value::Null);
        }
        self.daemon
            .publish_live(WireEvent::live(&self.session_id, event_n, kind, payload));
    }

    fn active_turn_id(&self) -> Option<String> {
        self.running_turn
            .as_ref()
            .and_then(|turn| turn.turn_id.lock().expect("turn id lock poisoned").clone())
    }

    fn persist_subagent_row(&self, kind: &str, payload: Value) -> io::Result<u64> {
        let mut journal = self.daemon.open_client_journal(&self.session_id)?;
        let row = journal.emit(kind, payload)?;
        Ok(row.n().unwrap_or_default())
    }

    fn publish_subagent_wire(&self, event: &SubagentWireEvent) -> io::Result<WireEvent> {
        let turn_id = self.active_turn_id();
        let wire = subagent_event_to_wire(event, &self.daemon.event_seq, turn_id.as_deref())?;
        self.daemon.publish_live(wire.clone());
        Ok(wire)
    }

    /// Spawn a subagent child under `SwarmBudget` (`depth <= 2`,
    /// `children <= 4`) and territory-lease conflict enforcement, journal the
    /// spawn row, and publish the ordered `subagent_spawn` live frame.
    pub(crate) fn subagent_spawn(&mut self, mut event: SubagentSpawnEvent) -> io::Result<Value> {
        if event.session_id.trim().is_empty() {
            event.session_id = self.session_id.clone();
        } else if event.session_id != self.session_id {
            return Err(invalid(format!(
                "subagent_spawn session_id '{}' does not match actor session '{}'",
                event.session_id, self.session_id
            )));
        }
        self.swarm.spawn(&event)?;
        let payload =
            serde_json::to_value(&event).map_err(|error| io::Error::other(error.to_string()))?;
        let journal_n = match self.persist_subagent_row("subagent_spawn", payload) {
            Ok(n) => n,
            Err(error) => {
                // Journal-first invariant: roll back memory if append fails.
                let _ = self.swarm.active.remove(&event.handle);
                return Err(error);
            }
        };
        let wire = self.publish_subagent_wire(&SubagentWireEvent::Spawn(event.clone()))?;
        Ok(json!({
            "accepted": true,
            "session_id": self.session_id,
            "handle": event.handle,
            "depth": event.depth,
            "active_children": self.swarm.active_count(),
            "journal_n": journal_n,
            "event_n": wire.event_n,
        }))
    }

    /// Record child progress against its `SwarmBudget` step/token caps and
    /// surface `subagent_progress` on the ordered live stream.
    pub(crate) fn subagent_progress(
        &mut self,
        mut event: SubagentProgressEvent,
    ) -> io::Result<Value> {
        if event.session_id.trim().is_empty() {
            event.session_id = self.session_id.clone();
        } else if event.session_id != self.session_id {
            return Err(invalid(format!(
                "subagent_progress session_id '{}' does not match actor session '{}'",
                event.session_id, self.session_id
            )));
        }
        self.swarm.record_progress(&event)?;
        let wire = self.publish_subagent_wire(&SubagentWireEvent::Progress(event.clone()))?;
        Ok(json!({
            "accepted": true,
            "session_id": self.session_id,
            "handle": event.handle,
            "step_n": event.step_n,
            "tokens_used": event.tokens_used,
            "status": event.status,
            "event_n": wire.event_n,
        }))
    }

    /// Route a live seam-based steering command (`subagent_steer` at Seam A or
    /// Seam C) into the child's ordered FIFO steering queue without killing
    /// in-flight work.
    pub(crate) fn subagent_steer(&mut self, mut event: SubagentSteerEvent) -> io::Result<Value> {
        if event.session_id.trim().is_empty() {
            event.session_id = self.session_id.clone();
        } else if event.session_id != self.session_id {
            return Err(invalid(format!(
                "subagent_steer session_id '{}' does not match actor session '{}'",
                event.session_id, self.session_id
            )));
        }
        // Snapshot the child's steering queue so journal failure rolls back
        // cleanly without losing or duplicating queued items.
        let prev_state = self
            .swarm
            .active
            .get(&event.handle)
            .map(|child| (child.steering_queue.clone(), child.interrupt_requested));
        let queued_len = self.swarm.enqueue_steer(event.clone())?;
        let payload =
            serde_json::to_value(&event).map_err(|error| io::Error::other(error.to_string()))?;
        let journal_n = match self.persist_subagent_row("subagent_steer", payload) {
            Ok(n) => n,
            Err(error) => {
                if let (Some(child), Some((queue, interrupted))) =
                    (self.swarm.active.get_mut(&event.handle), prev_state)
                {
                    child.steering_queue = queue;
                    child.interrupt_requested = interrupted;
                }
                return Err(error);
            }
        };
        event.journal_seq = Some(journal_n);
        if let Some(child) = self.swarm.active.get_mut(&event.handle) {
            if let Some(entry) = child
                .steering_queue
                .iter_mut()
                .find(|item| item.steering_id == event.steering_id)
            {
                entry.journal_seq = Some(journal_n);
            }
        }
        let wire = self.publish_subagent_wire(&SubagentWireEvent::Steer(event.clone()))?;
        Ok(json!({
            "accepted": true,
            "session_id": self.session_id,
            "handle": event.handle,
            "steering_id": event.steering_id,
            "queued_len": queued_len,
            "journal_n": journal_n,
            "event_n": wire.event_n,
        }))
    }

    /// Claim the next queued FIFO steering command for `handle` at `seam`
    /// (`SeamA` or `SeamC`) without dropping in-flight work.
    pub(crate) fn subagent_claim_steer(
        &mut self,
        handle: &str,
        seam: SteeringSeam,
    ) -> io::Result<Option<SubagentSteerEvent>> {
        self.swarm.claim_steer(handle, seam)
    }

    /// Surface a structured, evidence-carrying [`SubagentReportEnvelope`],
    /// release the child's territory lease, journal `subagent_finish`, and
    /// publish ordered `subagent_report`, `subagent_lease_released`, and
    /// `subagent_terminal` frames.
    pub(crate) fn subagent_report(
        &mut self,
        mut envelope: SubagentReportEnvelope,
    ) -> io::Result<Value> {
        if envelope.session_id.trim().is_empty() {
            envelope.session_id = self.session_id.clone();
        } else if envelope.session_id != self.session_id {
            return Err(invalid(format!(
                "subagent_report session_id '{}' does not match actor session '{}'",
                envelope.session_id, self.session_id
            )));
        }
        let terminal_status = self.swarm.validate_report(&envelope)?;
        let handle = envelope.handle.clone();
        let journal_n = self.persist_subagent_row(
            "subagent_finish",
            json!({
                "handle": handle,
                "report_path": envelope.report_path,
                "report_ok": envelope.report_ok,
                "verified_count": envelope.verified_count,
                "unverified_count": envelope.unverified_count,
                "evidence_refs": envelope.evidence_refs,
                "error": envelope.error,
                "status": terminal_status,
            }),
        )?;
        let released_lease = self
            .swarm
            .complete_with_report(envelope.clone(), terminal_status);
        let report_wire =
            self.publish_subagent_wire(&SubagentWireEvent::Report(envelope.clone()))?;
        let _ = self.publish_subagent_wire(&SubagentWireEvent::LeaseReleased {
            session_id: self.session_id.clone(),
            handle: handle.clone(),
            lease: released_lease,
            reason: terminal_status.to_owned(),
        })?;
        let terminal_wire = self.publish_subagent_wire(&SubagentWireEvent::Terminal {
            session_id: self.session_id.clone(),
            handle: handle.clone(),
            status: terminal_status.to_owned(),
            reason: envelope.error.clone(),
            leases_released: 1,
        })?;
        Ok(json!({
            "accepted": true,
            "session_id": self.session_id,
            "handle": handle,
            "status": terminal_status,
            "report_ok": envelope.report_ok,
            "all_evidence_verified": !envelope.evidence_refs.is_empty() && envelope.all_evidence_verified(),
            "verified_count": envelope.verified_count,
            "unverified_count": envelope.unverified_count,
            "active_children": self.swarm.active_count(),
            "journal_n": journal_n,
            "report_event_n": report_wire.event_n,
            "terminal_event_n": terminal_wire.event_n,
        }))
    }

    /// Cancel a single active child, releasing its territory lease and
    /// emitting truthful `subagent_lease_released` and `subagent_terminal`
    /// live frames plus a durable `subagent_finish` row.
    pub(crate) fn subagent_cancel(&mut self, handle: &str, reason: &str) -> io::Result<Value> {
        let released_lease = self.swarm.cancel_child(handle, "cancelled")?;
        let journal_n = self.persist_subagent_row(
            "subagent_finish",
            json!({
                "handle": handle,
                "report_ok": false,
                "error": reason,
                "status": "cancelled",
            }),
        )?;
        let _ = self.publish_subagent_wire(&SubagentWireEvent::LeaseReleased {
            session_id: self.session_id.clone(),
            handle: handle.to_owned(),
            lease: released_lease,
            reason: reason.to_owned(),
        })?;
        let terminal_wire = self.publish_subagent_wire(&SubagentWireEvent::Terminal {
            session_id: self.session_id.clone(),
            handle: handle.to_owned(),
            status: "cancelled".into(),
            reason: Some(reason.to_owned()),
            leases_released: 1,
        })?;
        Ok(json!({
            "accepted": true,
            "session_id": self.session_id,
            "handle": handle,
            "status": "cancelled",
            "reason": reason,
            "active_children": self.swarm.active_count(),
            "journal_n": journal_n,
            "terminal_event_n": terminal_wire.event_n,
        }))
    }

    /// Cleanly release every active child lease on disconnect, cancel, or
    /// shutdown and emit truthful terminal state for each child.
    pub(crate) fn subagent_release_all(&mut self, status: &str, reason: &str) -> io::Result<Value> {
        let released = self.swarm.release_all(status);
        let mut released_handles = Vec::with_capacity(released.len());
        for (handle, lease) in released {
            let _ = self.persist_subagent_row(
                "subagent_finish",
                json!({
                    "handle": handle,
                    "report_ok": false,
                    "error": reason,
                    "status": status,
                }),
            );
            let _ = self.publish_subagent_wire(&SubagentWireEvent::LeaseReleased {
                session_id: self.session_id.clone(),
                handle: handle.clone(),
                lease,
                reason: reason.to_owned(),
            });
            let _ = self.publish_subagent_wire(&SubagentWireEvent::Terminal {
                session_id: self.session_id.clone(),
                handle: handle.clone(),
                status: status.to_owned(),
                reason: Some(reason.to_owned()),
                leases_released: 1,
            });
            released_handles.push(handle);
        }
        Ok(json!({
            "released": released_handles.len(),
            "handles": released_handles,
            "status": status,
            "reason": reason,
        }))
    }

    fn persist_deepthink_row(&self, kind: &str, payload: Value) -> io::Result<u64> {
        let mut journal = self.daemon.open_client_journal(&self.session_id)?;
        let row = journal.emit(kind, payload)?;
        Ok(row.n().unwrap_or_default())
    }

    fn publish_deepthink_wire(&self, event: &DeepThinkWireEvent) -> io::Result<WireEvent> {
        let turn_id = self.active_turn_id();
        let wire = deepthink_event_to_wire(
            &self.session_id,
            event,
            &self.daemon.event_seq,
            turn_id.as_deref(),
        )?;
        self.daemon.publish_live(wire.clone());
        Ok(wire)
    }

    /// Emit a DeepThink vNext phase transition (`dt_phase`), updating the
    /// session's live thinking lock and enforcing `EffectsScope::None` during
    /// all exploration phases (`Frame`, `Research`, `Imagine`, `Falsify`).
    pub(crate) fn deepthink_transition_phase(
        &mut self,
        mut payload: DtPhasePayload,
    ) -> io::Result<Value> {
        if !self.daemon.config.deepthink_enabled {
            return Err(invalid(
                "DeepThink vNext is disabled (default OFF); enable KEPIK_DEEPTHINK=1 explicitly",
            ));
        }
        if payload.run.trim().is_empty() {
            return Err(invalid("dt_phase requires a non-empty run id"));
        }
        // Engine-owned DeepThink runs persist their telemetry directly through
        // the core journal sink, so this actor's in-memory projection may not
        // have observed their terminal score. Consult the durable journal too:
        // a caller must not reopen a completed run by injecting another phase.
        let journal = self.daemon.open_client_journal(&self.session_id)?;
        let already_closed = journal.read_all()?.iter().any(|row| {
            row.kind() == Some("dt_score")
                && row.fields.get("run").and_then(Value::as_str) == Some(payload.run.as_str())
        });
        if already_closed {
            return Err(invalid("cannot transition a completed DeepThink run"));
        }
        if payload.depth.is_none() {
            payload.depth = Some(self.daemon.config.deepthink_effort().to_owned());
        }
        let thinking = payload.phase.is_thinking_phase();
        let configured_scope = self.daemon.configured_effects_scope();
        let effective_scope = if thinking {
            EffectsScope::None
        } else {
            configured_scope
        };
        payload.effects_scope = Some(match effective_scope {
            EffectsScope::None => "none".to_owned(),
            EffectsScope::WriteEdit => "write_edit".to_owned(),
            EffectsScope::WriteEditExec => "write_edit_exec".to_owned(),
        });

        let event = DeepThinkWireEvent::Phase(payload.clone());
        let row_payload =
            serde_json::to_value(&payload).map_err(|error| io::Error::other(error.to_string()))?;
        let journal_n = self.persist_deepthink_row(event.event_name(), row_payload)?;
        self.deepthink.observe_event(&event);
        self.daemon
            .set_deepthink_thinking_lock(&self.session_id, self.deepthink.is_thinking());
        let wire = self.publish_deepthink_wire(&event)?;
        Ok(json!({
            "accepted": true,
            "session_id": self.session_id,
            "run": payload.run,
            "phase": payload.phase.as_str(),
            "thinking": self.deepthink.is_thinking(),
            "effects_scope": payload.effects_scope,
            "journal_n": journal_n,
            "event_n": wire.event_n,
        }))
    }

    /// Surface any DeepThink vNext telemetry event (`dt_route`, `dt_phase`,
    /// `dt_candidate`, `dt_probe`, `dt_critique`, `dt_score`, `dt_scratch`,
    /// `dt_nullspace`, `dt_budget`) cleanly on the journal and ordered actor
    /// live event stream.
    pub(crate) fn deepthink_emit(&mut self, event: DeepThinkWireEvent) -> io::Result<Value> {
        if !self.daemon.config.deepthink_enabled {
            return Err(invalid(
                "DeepThink vNext is disabled (default OFF); enable KEPIK_DEEPTHINK=1 explicitly",
            ));
        }
        if let DeepThinkWireEvent::Phase(payload) = event {
            return self.deepthink_transition_phase(payload);
        }
        let kind = event.event_name();
        let run = event.run_id().to_owned();
        let wire = deepthink_event_to_wire(
            &self.session_id,
            &event,
            &self.daemon.event_seq,
            self.active_turn_id().as_deref(),
        )?;
        let journal_n = self.persist_deepthink_row(kind, wire.payload.clone())?;
        self.deepthink.observe_event(&event);
        self.daemon
            .set_deepthink_thinking_lock(&self.session_id, self.deepthink.is_thinking());
        self.daemon.publish_live(wire.clone());
        Ok(json!({
            "accepted": true,
            "session_id": self.session_id,
            "run": run,
            "event": kind,
            "thinking": self.deepthink.is_thinking(),
            "journal_n": journal_n,
            "event_n": wire.event_n,
        }))
    }

    #[cfg(test)]
    fn prime_turn_for_interrupt_race(
        &mut self,
        turn_id: String,
        terminal_latched: bool,
        persist_terminal: bool,
    ) -> io::Result<()> {
        if self
            .running_turn
            .as_ref()
            .is_some_and(|turn| !turn.handle.is_finished())
        {
            return Err(invalid("turn already running"));
        }
        if persist_terminal {
            let mut journal =
                Journal::open_existing(&self.daemon.config.kepik_home, &self.session_id)?;
            journal.emit(
                "turn_end",
                json!({"reason": "done", "status": "done", "turn_id": turn_id}),
            )?;
        }
        self.running.store(true, Ordering::Release);
        let objective = ActiveObjective::new(
            turn_id.clone(),
            Some(turn_id.clone()),
            "primed turn",
            unix_seconds(),
        );
        let turn_id_ref = Arc::new(Mutex::new(Some(turn_id)));
        let terminal = Arc::new(AtomicBool::new(terminal_latched));
        let run_id = self.next_run_id;
        self.next_run_id = self.next_run_id.saturating_add(1);
        let task = tokio::spawn(async {
            std::future::pending::<()>().await;
        });
        self.running_turn = Some(ActiveTurn {
            run_id,
            handle: task,
            cancellation: TurnCancellation::default(),
            cooperative: false,
            turn_id: turn_id_ref,
            objective,
            terminal_latched: terminal,
            stop_preserved: Arc::new(Mutex::new(Vec::new())),
            stop_discarded: Arc::new(Mutex::new(Vec::new())),
        });
        Ok(())
    }

    #[cfg(test)]
    fn start_hold(&mut self, duration: std::time::Duration) -> io::Result<Value> {
        self.start_hold_with_objective(duration, None)
    }

    #[cfg(test)]
    fn start_hold_with_objective(
        &mut self,
        duration: std::time::Duration,
        objective: Option<String>,
    ) -> io::Result<Value> {
        if !self.reap_finished_turn() {
            return Err(invalid("turn already running"));
        }
        let running_guard = RunningFlagGuard::new(self.running.clone());
        let turn_id = Arc::new(Mutex::new(None));
        let terminal_latched = Arc::new(AtomicBool::new(false));
        let run_id = self.next_run_id;
        self.next_run_id = self.next_run_id.saturating_add(1);
        let objective = ActiveObjective::new(
            format!("run_{run_id}"),
            None,
            objective.as_deref().unwrap_or("held turn"),
            unix_seconds(),
        );
        let command_tx = self.command_tx.clone();
        let task = tokio::spawn(async move {
            let _running_guard = running_guard;
            tokio::time::sleep(duration).await;
            let _ = command_tx
                .send(SessionActorCommand::TurnFinished {
                    run_id,
                    publication: None,
                })
                .await;
        });
        self.running_turn = Some(ActiveTurn {
            run_id,
            handle: task,
            cancellation: TurnCancellation::default(),
            cooperative: false,
            turn_id,
            objective: objective.clone(),
            terminal_latched,
            stop_preserved: Arc::new(Mutex::new(Vec::new())),
            stop_discarded: Arc::new(Mutex::new(Vec::new())),
        });
        Ok(json!({
            "accepted": true,
            "delivery": "accepted",
            "kind": "hold",
            "active_objective": objective,
        }))
    }

    #[cfg(test)]
    fn start_cooperative_hold(&mut self) -> io::Result<Value> {
        self.start_cooperative_hold_with_objective(None)
    }

    #[cfg(test)]
    fn start_cooperative_hold_with_objective(
        &mut self,
        objective: Option<String>,
    ) -> io::Result<Value> {
        if !self.reap_finished_turn() {
            return Err(invalid("turn already running"));
        }
        let turn = "cooperative-hold".to_owned();
        let objective_text = objective.unwrap_or_else(|| "held".into());
        let mut journal = Journal::open_existing(&self.daemon.config.kepik_home, &self.session_id)?;
        journal.emit("turn_start", json!({"turn_id": turn}))?;
        journal.emit("user", json!({"text": objective_text, "turn_id": turn}))?;
        let running_guard = RunningFlagGuard::new(self.running.clone());
        let cancellation = TurnCancellation::default();
        let run_id = self.next_run_id;
        self.next_run_id = self.next_run_id.saturating_add(1);
        let command_tx = self.command_tx.clone();
        let task_cancellation = cancellation.clone();
        let kepik_home = self.daemon.config.kepik_home.clone();
        let session_id = self.session_id.clone();
        let terminal_latched = Arc::new(AtomicBool::new(false));
        let task_terminal = terminal_latched.clone();
        let task_turn = turn.clone();
        let active_objective = ActiveObjective::new(
            turn.clone(),
            Some(turn.clone()),
            &objective_text,
            unix_seconds(),
        );
        let task = tokio::spawn(async move {
            {
                let _running_guard = running_guard;
                task_cancellation.now_cancelled().await;
                if let Ok(mut journal) = Journal::open_existing(&kepik_home, &session_id) {
                    let _ = journal.emit(
                        "turn_end",
                        json!({"reason": "interrupted", "status": "cancelled", "turn_id": task_turn}),
                    );
                }
                task_terminal.store(true, Ordering::Release);
            }
            let _ = command_tx
                .send(SessionActorCommand::TurnFinished {
                    run_id,
                    publication: None,
                })
                .await;
        });
        self.running_turn = Some(ActiveTurn {
            run_id,
            handle: task,
            cancellation,
            cooperative: true,
            turn_id: Arc::new(Mutex::new(Some(turn))),
            objective: active_objective.clone(),
            terminal_latched,
            stop_preserved: Arc::new(Mutex::new(Vec::new())),
            stop_discarded: Arc::new(Mutex::new(Vec::new())),
        });
        Ok(json!({
            "accepted": true,
            "delivery": "accepted",
            "kind": "cooperative_hold",
            "active_objective": active_objective,
        }))
    }

    fn reap_finished_turn(&mut self) -> bool {
        match self.running_turn.as_ref() {
            None => true,
            Some(turn) if turn.handle.is_finished() => true,
            Some(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DaemonConfig;
    use kepik_core::{ClaimGrant, SeamClaimRequest, SteeringDelivery};
    use kepik_types::RpcRequest;

    const SEAM_TURN: &str = "turn_seam_test";

    #[tokio::test]
    async fn chat_ack_reports_identity_or_indeterminate() {
        let (tx, rx) = oneshot::channel();
        tx.send(42).unwrap();
        let value = chat_ack("session", rx, std::time::Duration::from_secs(1)).await;
        assert_eq!(value["accepted"], true);
        assert_eq!(value["accepted_event_n"], 42);
        assert_eq!(value["accepted_event_id"], "e_journal_session_42");

        let (tx, rx) = oneshot::channel();
        drop(tx);
        let value = chat_ack("session", rx, std::time::Duration::from_secs(1)).await;
        assert_eq!(value["delivery"], "indeterminate");
        assert!(value.get("accepted").is_none());

        let (_tx, rx) = oneshot::channel();
        let value = chat_ack("session", rx, std::time::Duration::ZERO).await;
        assert_eq!(value["delivery"], "indeterminate");
        assert!(value.get("accepted").is_none());
    }

    #[tokio::test]
    async fn pending_chat_ack_does_not_block_actor_commands() {
        let root = tempfile::tempdir().unwrap();
        let actor = seam_actor(&root, "pending-ack");
        let command_tx = actor.command_tx.clone();
        let actor_task = tokio::spawn(async move { actor.run().await });
        let (accepted_tx, accepted_rx) = oneshot::channel();
        let (response_tx, mut response_rx) = oneshot::channel();
        spawn_chat_ack("pending-ack".into(), accepted_rx, response_tx);

        let (pending_tx, pending_rx) = oneshot::channel();
        command_tx
            .send(SessionActorCommand::SteeringPending {
                response: pending_tx,
            })
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), pending_rx)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(response_rx.try_recv().is_err());
        accepted_tx.send(7).unwrap();
        assert_eq!(response_rx.await.unwrap().unwrap()["accepted_event_n"], 7);
        let (ack, stopped) = oneshot::channel();
        command_tx
            .send(SessionActorCommand::Shutdown { ack })
            .await
            .unwrap();
        stopped.await.unwrap();
        actor_task.await.unwrap();
    }

    #[tokio::test]
    async fn mailbox_backpressure_preserves_queue_edits_after_caller_disconnects() {
        let root = tempfile::tempdir().unwrap();
        let mut actor = seam_actor(&root, "mailbox-backpressure");
        let added = actor.queue(Some("original".into()), None, None).unwrap();
        let qid = added["qid"].as_str().unwrap().to_owned();
        let tx = actor.command_tx.clone();
        assert_eq!(tx.max_capacity(), 16);
        for index in 0..tx.max_capacity() {
            let (response, receive) = oneshot::channel();
            assert!(tx
                .try_send(SessionActorCommand::QueueEdit {
                    qid: qid.clone(),
                    text: format!("edit {index}"),
                    response,
                })
                .is_ok());
            drop(receive); // Mailbox handoff owns the command, not the reply waiter.
        }
        let (response, receive) = oneshot::channel();
        let send = tx.send(SessionActorCommand::Queue {
            text: None,
            attachments: Vec::new(),
            mode: None,
            cqid: None,
            reconciliation: None,
            response,
        });
        tokio::pin!(send);
        assert!(futures_util::poll!(&mut send).is_pending());

        let task = tokio::spawn(async move { actor.run().await });
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            send.await.unwrap();
            let queue = receive.await.unwrap().unwrap();
            assert_eq!(queue["queue"][0]["qid"], qid);
            assert_eq!(queue["queue"][0]["text"], "edit 15");
            assert_eq!(queue["queue"][0]["revision"], 17);
            let (ack, stopped) = oneshot::channel();
            tx.send(SessionActorCommand::Shutdown { ack })
                .await
                .unwrap();
            stopped.await.unwrap();
            task.await.unwrap();
        })
        .await
        .expect("actor did not release mailbox backpressure");

        let events = Journal::open_existing(root.path(), "mailbox-backpressure")
            .unwrap()
            .read_all()
            .unwrap();
        let edits: Vec<_> = events
            .iter()
            .filter(|event| event.kind() == Some("queue_updated"))
            .collect();
        assert_eq!(edits.len(), 16);
        for (index, edit) in edits.iter().enumerate() {
            assert_eq!(edit.get("text"), Some(&json!(format!("edit {index}"))));
        }
    }

    #[tokio::test]
    async fn drain_preserves_queued_work_and_closes_the_mailbox() {
        let root = tempfile::tempdir().unwrap();
        let session = "drain-mailbox";
        let mut actor = idle_actor(&root, session);
        actor.start_cooperative_hold().unwrap();
        let pending = actor.queue(Some("keep queued".into()), None, None).unwrap();
        actor.refresh_snapshot();
        let tx = actor.command_tx.clone();
        let snapshot = actor.snapshot.clone();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        let (response, drained) = oneshot::channel();
        tx.send(SessionActorCommand::Drain { deadline, response })
            .await
            .unwrap();
        let (response, has_pending) = oneshot::channel();
        tx.send(SessionActorCommand::SteeringPending { response })
            .await
            .unwrap();
        let (response, claim) = oneshot::channel();
        tx.send(SessionActorCommand::ClaimSteering {
            request: SeamClaimRequest {
                turn_id: "cooperative-hold".into(),
                seam: "C".into(),
            },
            response,
        })
        .await
        .unwrap();
        let (response, late_queue) = oneshot::channel();
        tx.send(SessionActorCommand::Queue {
            text: Some("do not accept during drain".into()),
            attachments: Vec::new(),
            mode: None,
            cqid: None,
            reconciliation: None,
            response,
        })
        .await
        .unwrap();

        tokio::time::timeout_at(deadline, actor.run())
            .await
            .expect("actor did not finish draining");
        assert_eq!(drained.await.unwrap(), DrainOutcome::Completed);
        assert!(tx.is_closed());
        assert!(!has_pending.await.unwrap().unwrap());
        assert!(claim.await.unwrap().unwrap().is_none());
        assert!(late_queue.await.is_err());
        let snapshot = snapshot.lock().unwrap();
        assert!(!snapshot.running);
        assert_eq!(snapshot.queue.len(), 1);
        assert_eq!(snapshot.queue[0]["qid"], pending["qid"]);
        assert_eq!(snapshot.queue[0]["state"], "queued");
        let journal = Journal::open_existing(root.path(), session).unwrap();
        assert!(!journal.turn_is_open());
        let events = journal.read_all().unwrap();
        assert_eq!(
            events
                .iter()
                .filter_map(|event| event.kind())
                .collect::<Vec<_>>(),
            ["meta", "turn_start", "user", "queue_added", "turn_end"]
        );
    }

    fn idle_actor(root: &tempfile::TempDir, session: &str) -> SessionActor {
        let mut config = DaemonConfig::loopback(root.path());
        config.provider_base_url.clear();
        config.provider_api_key.clear();
        let daemon = Daemon::new(config).unwrap();
        Journal::create_session(root.path(), session, root.path(), None, "fixture-model").unwrap();
        let (tx, rx) = mpsc::channel(16);
        SessionActor::new(
            daemon,
            session.to_owned(),
            1,
            Arc::new(AtomicBool::new(false)),
            tx,
            Arc::new(Mutex::new(ActorSnapshot::default())),
            rx,
        )
    }

    /// Actor with a synthetic held turn whose durable turn id is known, so the
    /// claim port sees an active turn without a provider.
    fn seam_actor(root: &tempfile::TempDir, session: &str) -> SessionActor {
        let mut actor = idle_actor(root, session);
        Journal::open_existing(root.path(), session)
            .unwrap()
            .emit("turn_start", json!({"turn_id": SEAM_TURN}))
            .unwrap();
        actor
            .start_hold(std::time::Duration::from_secs(60))
            .unwrap();
        *actor
            .running_turn
            .as_ref()
            .unwrap()
            .turn_id
            .lock()
            .expect("turn id lock poisoned") = Some(SEAM_TURN.into());
        actor
    }

    #[tokio::test]
    async fn queued_attachments_wait_for_promotion_and_bind_the_submission_id() {
        let root = tempfile::tempdir().unwrap();
        let mut actor = seam_actor(&root, "queued-media");
        let file = json!({"name":"notes.txt","staged_id":"abcdef1234"});
        let enqueue = |actor: &mut SessionActor, file: Value| {
            actor.queue_with_reconciliation_and_attachments(
                Some("Read this".into()),
                None,
                Some("draft1".into()),
                None,
                vec![file],
            )
        };
        enqueue(&mut actor, file.clone()).unwrap();
        assert_eq!(
            enqueue(&mut actor, file.clone()).unwrap()["idempotent"],
            true
        );
        assert!(enqueue(&mut actor, json!({"name":"other.txt"})).is_err());
        actor.queue(Some("Next".into()), None, None).unwrap();
        assert!(claim_for(&mut actor, "A").unwrap().is_none());
        assert_eq!(actor.queue[0].attachments, vec![file]);
    }

    #[tokio::test]
    async fn a_repeated_submission_reports_what_happened_to_its_first_copy() {
        let root = tempfile::tempdir().unwrap();
        let mut actor = seam_actor(&root, "repeat");
        let send = |actor: &mut SessionActor, text: &str, id: &str| {
            actor.queue_with_reconciliation_and_attachments(
                Some(text.into()),
                None,
                Some(id.into()),
                None,
                vec![json!({"name":"password=abcdefghijklmnop1234"})],
            )
        };
        // The journal redacts this text, and the same message must still match.
        let secret = "Use password=abcdefghijklmnop1234";
        let first = send(&mut actor, secret, "one").unwrap();
        assert!(rows(&actor)
            .iter()
            .filter(|row| row.kind() == Some("queue_added"))
            .all(|row| ["text", "attachments"]
                .iter()
                .all(|field| !json!(row.get(field))
                    .to_string()
                    .contains("abcdefghijklmnop1234"))));
        let again = send(&mut actor, secret, "one").unwrap();
        assert_eq!(
            (&again["qid"], &again["delivery"]),
            (&first["qid"], &json!("duplicate"))
        );
        assert!(send(&mut actor, "Another message", "one").is_err());
        let qid = first["qid"].as_str().unwrap().to_owned();
        actor.queue_cancel(qid).unwrap();
        let cancelled = send(&mut actor, secret, "one").unwrap();
        assert_eq!(
            (&cancelled["idempotent"], &cancelled["delivery"]),
            (&json!(true), &json!("cancelled"))
        );

        send(&mut actor, "Start", "two").unwrap();
        let mut expired = actor.queue.last().unwrap().clone();
        expired.state = "expired".into();
        actor
            .persist_queue_event("queue_updated", &expired)
            .unwrap();
        assert_eq!(
            send(&mut actor, "Start", "two").unwrap()["delivery"],
            "expired"
        );
    }

    #[tokio::test]
    async fn terminal_handoff_cannot_claim_a_queue_stop() {
        for mode in ["now", "message"] {
            let root = tempfile::tempdir().unwrap();
            let mut actor = seam_actor(&root, "stopping-after-done");
            let turn = actor.running_turn.as_mut().unwrap();
            turn.cooperative = true;
            turn.terminal_latched.store(true, Ordering::Release);
            let reply = actor
                .queue(Some("keep this request".into()), Some(mode.into()), None)
                .unwrap();
            assert_eq!(reply["stop"]["no_target"], true);
            assert_eq!(reply["stop"]["armed"], false);
            assert_eq!(reply["stop"]["effected"], false);
            assert_eq!(reply["stop"]["interrupted"], false);
            assert_eq!(reply["delivery"], "queued");
            assert_eq!(actor.interrupt_moded(mode).unwrap()["interrupted"], false);
            assert!(actor.running.load(Ordering::Acquire));
            actor.running_turn.take().unwrap().handle.abort();
        }
    }

    fn claim_for(actor: &mut SessionActor, seam: &str) -> io::Result<Option<ClaimGrant>> {
        actor.claim_steering(SeamClaimRequest {
            turn_id: SEAM_TURN.into(),
            seam: seam.into(),
        })
    }

    fn deliver(actor: &mut SessionActor, grant: &ClaimGrant) -> io::Result<()> {
        actor.steering_delivered(SteeringDelivery {
            qid: grant.qid.clone(),
            claim_id: grant.claim_id.clone(),
            revision: grant.revision,
            turn_id: SEAM_TURN.into(),
            seam: "A".into(),
            user_n: Some(7),
        })
    }

    fn rows(actor: &SessionActor) -> Vec<kepik_core::journal::JournalEvent> {
        Journal::open_existing(&actor.daemon.config.kepik_home, &actor.session_id)
            .unwrap()
            .read_all()
            .unwrap()
    }

    fn kinds(actor: &SessionActor) -> Vec<String> {
        rows(actor)
            .iter()
            .filter_map(|event| event.kind().map(str::to_owned))
            .collect()
    }

    // Exercise the real TurnFinished handler and reload the durable queue.
    // Both commands are ready on a single-thread runtime, so shutdown aborts
    // any promoted task before it can run. No provider or timer is involved.
    async fn finish_queue_turn(
        mut actor: SessionActor,
        root: &tempfile::TempDir,
        turn_id: &str,
        code: Option<&str>,
    ) -> SessionActor {
        let session = actor.session_id.clone();
        let turn = actor.running_turn.as_mut().unwrap();
        turn.handle.abort();
        // Production drops its foreground lease before sending TurnFinished.
        // Cancellation is asynchronous, so join before simulating that send.
        assert!((&mut turn.handle).await.unwrap_err().is_cancelled());
        let mut journal = Journal::open_existing(root.path(), &session).unwrap();
        if let Some(code) = code {
            journal
                .emit(
                    "error",
                    json!({
                        "turn_id": turn_id, "stage": "stream", "classification": "unknown",
                        "provider_code": code, "text": "subscription_sharing_usage_limit_exceeded"
                    }),
                )
                .unwrap();
        }
        let reason = if code.is_some() { "error" } else { "done" };
        journal
            .emit("turn_end", json!({"turn_id": turn_id, "reason": reason}))
            .unwrap();
        let tx = actor.command_tx.clone();
        assert!(tx
            .try_send(SessionActorCommand::TurnFinished {
                run_id: turn.run_id,
                publication: None,
            })
            .is_ok());
        let (ack, _) = oneshot::channel();
        assert!(tx.try_send(SessionActorCommand::Shutdown { ack }).is_ok());
        actor.run().await;
        let mut reloaded = idle_actor(root, &session);
        reloaded.queue = crate::daemon::queue_items_from_events(&rows(&reloaded));
        reloaded
    }

    #[tokio::test(flavor = "current_thread")]
    async fn queue_usage_limit_preserves_fifo_across_restart_and_retry() {
        let root = tempfile::tempdir().unwrap();
        let mut actor = seam_actor(&root, "queue-limit");
        let first = actor.queue(Some("first".into()), None, None).unwrap();
        let second = actor.queue(Some("second".into()), None, None).unwrap();
        let mut actor = finish_queue_turn(
            actor,
            &root,
            SEAM_TURN,
            Some("subscription_sharing_usage_limit_exceeded"),
        )
        .await;
        assert_eq!(actor.queue.len(), 2);
        assert!(actor.queue.iter().all(|item| item.state == "queued"));
        let third = actor.queue(Some("third".into()), None, None).unwrap();
        assert_eq!(third["delivery"], "queued");
        assert!(actor.running_turn.is_none());
        actor
            .queue_edit(first["qid"].as_str().unwrap().into(), "edited".into())
            .unwrap();
        actor
            .queue_cancel(third["qid"].as_str().unwrap().into())
            .unwrap();

        for (id, code) in [("retry1", Some("insufficient_quota")), ("retry2", None)] {
            let _accepted = actor.start_chat("retry".into(), None).unwrap();
            assert!(actor.next_claimable().is_none());
            Journal::open_existing(root.path(), &actor.session_id)
                .unwrap()
                .emit("turn_start", json!({"turn_id": id}))
                .unwrap();
            actor = finish_queue_turn(actor, &root, id, code).await;
            if code.is_some() {
                assert!(actor.queue.iter().all(|item| item.state == "queued"));
                assert!(!kinds(&actor).iter().any(|kind| kind == "queue_injected"));
            }
        }
        assert_eq!(actor.queue.len(), 2);
        assert_eq!(actor.queue[0].qid, first["qid"]);
        assert_eq!(actor.queue[0].text, "edited");
        assert_eq!(actor.queue[0].state, "promoted");
        assert_eq!(actor.queue[1].qid, second["qid"]);
        assert_eq!(actor.queue[1].state, "queued");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn queue_usage_limit_allows_fresh_idle_work_and_ordinary_failures() {
        let root = tempfile::tempdir().unwrap();
        let actor = seam_actor(&root, "queue-fresh");
        let mut actor =
            finish_queue_turn(actor, &root, SEAM_TURN, Some("usage_limit_reached")).await;
        let fresh = actor.queue(Some("fresh".into()), None, None).unwrap();
        assert_eq!(fresh["delivery"], "promoted");
        Journal::open_existing(root.path(), &actor.session_id)
            .unwrap()
            .emit("turn_start", json!({"turn_id": "fresh"}))
            .unwrap();
        actor.queue(Some("later".into()), None, None).unwrap();
        let actor = finish_queue_turn(actor, &root, "fresh", Some("rate_limit_exceeded")).await;
        assert_eq!(actor.queue[1].state, "promoted");
    }

    /// Slice B divergence repro (originally
    /// `/var/tmp/kern-continuation-eb2hos65/daemon-steering-repro`), now
    /// asserting the durable protocol: an acknowledged edit is what the claim
    /// grants, an acknowledged cancel is never granted, and edit/cancel after
    /// a durable claim answer `too_late`.
    #[tokio::test]
    async fn edit_and_cancel_after_engine_claim_never_disagree_with_delivery() {
        let root = tempfile::tempdir().unwrap();
        let mut actor = seam_actor(&root, "seam-race");

        // 1. An accepted edit is what the engine claims.
        let added = actor
            .queue(Some("original edit text".into()), Some("seam".into()), None)
            .unwrap();
        let qid = added["qid"].as_str().unwrap().to_owned();
        actor
            .queue_edit(qid.clone(), "replacement edit text".into())
            .unwrap();
        let grant = claim_for(&mut actor, "A").unwrap().unwrap();
        assert_eq!(grant.qid, qid);
        assert_eq!(grant.text, "replacement edit text");
        assert_eq!(grant.revision, 2, "the claim cites the edited revision");
        deliver(&mut actor, &grant).unwrap();

        // 2. An accepted cancel is never granted.
        let added = actor
            .queue(Some("cancelled text".into()), Some("seam".into()), None)
            .unwrap();
        let qid = added["qid"].as_str().unwrap().to_owned();
        actor.queue_cancel(qid.clone()).unwrap();
        assert!(claim_for(&mut actor, "A").unwrap().is_none());

        // 3. After a durable claim, an edit or cancel is too late.
        let added = actor
            .queue(
                Some("already claimed text".into()),
                Some("seam".into()),
                None,
            )
            .unwrap();
        let qid = added["qid"].as_str().unwrap().to_owned();
        let grant = claim_for(&mut actor, "C").unwrap().unwrap();
        assert_eq!(grant.qid, qid);
        let edit = actor
            .queue_edit(qid.clone(), "too-late edit".into())
            .unwrap_err();
        assert_eq!(edit.to_string(), "too_late");
        let cancel = actor.queue_cancel(qid.clone()).unwrap_err();
        assert_eq!(cancel.to_string(), "too_late");
        // The claim survives the refused mutations.
        let stored = actor
            .queue
            .iter()
            .find(|item| item.qid == qid)
            .expect("claimed item");
        assert_eq!(stored.state, "injecting");
        assert_eq!(stored.text, "already claimed text");
        assert_eq!(stored.claim_id.as_deref(), Some(grant.claim_id.as_str()));
        actor.running_turn.take().unwrap().handle.abort();
    }

    #[tokio::test]
    async fn claim_is_durable_before_the_grant_and_the_ack_completes_it() {
        let root = tempfile::tempdir().unwrap();
        let mut actor = seam_actor(&root, "seam-durable");
        actor
            .queue(Some("deliver me".into()), Some("seam".into()), None)
            .unwrap();
        let grant = claim_for(&mut actor, "A").unwrap().unwrap();
        // `queue_claimed` is already durable when the grant is returned.
        let claimed = rows(&actor)
            .into_iter()
            .find(|event| event.kind() == Some("queue_claimed"))
            .expect("queue_claimed is journaled before the grant");
        assert_eq!(claimed.get("qid"), Some(&json!(grant.qid)));
        assert_eq!(claimed.get("claim_id"), Some(&json!(grant.claim_id)));
        assert_eq!(claimed.get("revision"), Some(&json!(grant.revision)));
        assert_eq!(claimed.get("turn_id"), Some(&json!(SEAM_TURN)));
        assert_eq!(claimed.get("seam"), Some(&json!("A")));
        assert_eq!(claimed.get("state"), Some(&json!("injecting")));

        deliver(&mut actor, &grant).unwrap();
        let injected = rows(&actor)
            .into_iter()
            .find(|event| event.kind() == Some("queue_injected"))
            .expect("queue_injected after the ack");
        assert_eq!(injected.get("claim_id"), Some(&json!(grant.claim_id)));
        assert_eq!(injected.get("revision"), Some(&json!(grant.revision)));
        assert_eq!(injected.get("user_n"), Some(&json!(7)));
        let stored = actor
            .queue
            .iter()
            .find(|item| item.qid == grant.qid)
            .unwrap();
        assert_eq!(stored.state, "injected");
        // A repeated acknowledgement is idempotent, not a second row.
        deliver(&mut actor, &grant).unwrap();
        assert_eq!(
            kinds(&actor)
                .iter()
                .filter(|kind| *kind == "queue_injected")
                .count(),
            1
        );
        actor.running_turn.take().unwrap().handle.abort();
    }

    #[tokio::test]
    async fn claims_are_fifo_and_nothing_overtakes_an_unresolved_claim() {
        let root = tempfile::tempdir().unwrap();
        let mut actor = seam_actor(&root, "seam-fifo");
        for text in ["first", "second"] {
            actor
                .queue(Some(text.into()), Some("seam".into()), None)
                .unwrap();
        }
        let first = claim_for(&mut actor, "A").unwrap().unwrap();
        assert_eq!(first.text, "first");
        // The unresolved head holds the queue: no overtaking.
        assert!(claim_for(&mut actor, "A").unwrap().is_none());
        deliver(&mut actor, &first).unwrap();
        let second = claim_for(&mut actor, "A").unwrap().unwrap();
        assert_eq!(second.text, "second");
        deliver(&mut actor, &second).unwrap();
        assert!(claim_for(&mut actor, "A").unwrap().is_none());
        actor.running_turn.take().unwrap().handle.abort();
    }

    #[tokio::test]
    async fn claim_refuses_a_turn_that_is_not_active_or_an_unknown_seam() {
        let root = tempfile::tempdir().unwrap();
        let mut actor = seam_actor(&root, "seam-turn");
        actor
            .queue(Some("guarded".into()), Some("seam".into()), None)
            .unwrap();
        let wrong_turn = actor.claim_steering(SeamClaimRequest {
            turn_id: "turn_other".into(),
            seam: "A".into(),
        });
        assert!(wrong_turn.is_err());
        let wrong_seam = actor.claim_steering(SeamClaimRequest {
            turn_id: SEAM_TURN.into(),
            seam: "idle".into(),
        });
        assert!(wrong_seam.is_err());
        // Neither refusal wrote a claim.
        assert!(!kinds(&actor).iter().any(|kind| kind == "queue_claimed"));
        assert_eq!(
            actor.queue.first().map(|item| item.state.as_str()),
            Some("queued")
        );
        actor.running_turn.take().unwrap().handle.abort();
    }

    #[tokio::test]
    async fn a_failed_claim_append_grants_nothing_and_keeps_the_item_pending() {
        let root = tempfile::tempdir().unwrap();
        let mut actor = seam_actor(&root, "seam-claim-fail");
        let added = actor
            .queue(Some("still pending".into()), Some("seam".into()), None)
            .unwrap();
        let qid = added["qid"].as_str().unwrap().to_owned();
        *actor.daemon.queue_fault.lock().unwrap() = Some("queue_claimed".into());
        let error = claim_for(&mut actor, "A").unwrap_err();
        assert!(error.to_string().contains("injected"), "{error}");
        let stored = actor.queue.iter().find(|item| item.qid == qid).unwrap();
        assert_eq!(stored.state, "queued");
        assert!(stored.claim_id.is_none());
        assert!(!kinds(&actor).iter().any(|kind| kind == "queue_claimed"));
        assert!(!actor.snapshot_value().queue.is_empty());
        // After the failpoint clears the item is still claimable.
        let grant = claim_for(&mut actor, "A").unwrap().unwrap();
        assert_eq!(grant.text, "still pending");
        actor.running_turn.take().unwrap().handle.abort();
    }

    #[tokio::test]
    async fn a_claim_without_its_user_row_recovers_as_explicit_uncertainty() {
        // Crash after `queue_claimed`, before the engine's steering `user` row:
        // reopening must surface an uncertain claim, not pending work and not
        // a silent edit/cancel/redelivery.
        let root = tempfile::tempdir().unwrap();
        let mut actor = seam_actor(&root, "seam-uncertain");
        let added = actor
            .queue(Some("maybe seen".into()), Some("seam".into()), None)
            .unwrap();
        let qid = added["qid"].as_str().unwrap().to_owned();
        let grant = claim_for(&mut actor, "A").unwrap().unwrap();
        drop(actor);

        let daemon = Daemon::new({
            let mut config = DaemonConfig::loopback(root.path());
            config.provider_base_url.clear();
            config.provider_api_key.clear();
            config
        })
        .unwrap();
        let projected = daemon
            .handle_request(RpcRequest::new(
                "q",
                "queue",
                json!({"session_id":"seam-uncertain"}),
            ))
            .await
            .result
            .unwrap();
        let item = projected["queue"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["qid"] == json!(qid))
            .expect("uncertain claim stays visible");
        assert_eq!(item["state"], "injecting");
        assert_eq!(item["reason"], "recovery_required");
        assert_eq!(item["detail"], "steering_claim_without_user");
        assert_eq!(item["claim_id"], json!(grant.claim_id));
        let events = Journal::open_existing(root.path(), "seam-uncertain")
            .unwrap()
            .read_all()
            .unwrap();
        let summary = kepik_core::recover_events(&events).unwrap();
        assert!(summary.requires_operator_review());
        assert_eq!(summary.steering_facts.len(), 1);
        assert_eq!(summary.steering_facts[0].qid, qid);
        assert!(!events
            .iter()
            .any(|event| event.kind() == Some("queue_injected")));
    }

    #[tokio::test]
    async fn a_failed_delivery_append_keeps_the_claim_and_never_requeues() {
        let root = tempfile::tempdir().unwrap();
        let mut actor = seam_actor(&root, "seam-deliver-fail");
        let added = actor
            .queue(Some("delivered anyway".into()), Some("seam".into()), None)
            .unwrap();
        let qid = added["qid"].as_str().unwrap().to_owned();
        let grant = claim_for(&mut actor, "A").unwrap().unwrap();
        *actor.daemon.queue_fault.lock().unwrap() = Some("queue_injected".into());
        assert!(deliver(&mut actor, &grant).is_err());
        // The `user` row is the delivery fact; the item is not pending again.
        let stored = actor.queue.iter().find(|item| item.qid == qid).unwrap();
        assert_eq!(stored.state, "injecting");
        assert_eq!(stored.claim_id.as_deref(), Some(grant.claim_id.as_str()));
        assert!(!kinds(&actor).iter().any(|kind| kind == "queue_injected"));
        let summary = kepik_core::recover_events(&rows(&actor)).unwrap();
        assert!(summary.requires_operator_review());
        actor.running_turn.take().unwrap().handle.abort();
    }

    fn make_spawn_event(
        session_id: &str,
        handle: &str,
        parent_handle: Option<&str>,
        prefix: &str,
        access_mode: kepik_types::TerritoryAccessMode,
        depth: u8,
        budget: SwarmBudget,
    ) -> SubagentSpawnEvent {
        SubagentSpawnEvent {
            schema_version: kepik_types::SUBAGENT_VNEXT_SCHEMA_VERSION,
            session_id: session_id.into(),
            handle: handle.into(),
            parent_handle: parent_handle.map(str::to_owned),
            task: format!("task for {handle}"),
            objective: Some("verify actor invariants".into()),
            deliverable: Some("report".into()),
            model: "fixture-model".into(),
            depth,
            lease: TerritoryLease::new(handle, prefix, access_mode, 1),
            budget,
            started_at: Some(100.0),
            extra: BTreeMap::new(),
        }
    }

    #[tokio::test]
    async fn actor_subagent_spawn_lease_conflict_and_concurrent_ro() {
        use kepik_types::TerritoryAccessMode;

        let root = tempfile::tempdir().unwrap();
        let mut actor = seam_actor(&root, "sa-leases");
        let mut rx = actor.daemon.event_tx.subscribe();
        let budget = SwarmBudget::default();

        // Exclusive RW lease on crates/kepik-daemon/src.
        let res = actor
            .subagent_spawn(make_spawn_event(
                "sa-leases",
                "sub_rw",
                None,
                "crates/kepik-daemon/src",
                TerritoryAccessMode::ReadWrite,
                1,
                budget,
            ))
            .unwrap();
        assert_eq!(res["accepted"], true);
        assert_eq!(res["active_children"], 1);

        // Overlapping RW child prefix must be refused.
        let err = actor
            .subagent_spawn(make_spawn_event(
                "sa-leases",
                "sub_rw_conflict",
                None,
                "crates/kepik-daemon/src/actor.rs",
                TerritoryAccessMode::ReadWrite,
                1,
                budget,
            ))
            .unwrap_err();
        assert!(
            err.to_string().contains("territory lease conflict"),
            "{err}"
        );

        // Overlapping RO against active RW must be refused.
        let err = actor
            .subagent_spawn(make_spawn_event(
                "sa-leases",
                "sub_ro_conflict",
                None,
                "crates/kepik-daemon",
                TerritoryAccessMode::ReadOnly,
                1,
                budget,
            ))
            .unwrap_err();
        assert!(
            err.to_string().contains("territory lease conflict"),
            "{err}"
        );

        // Disjoint concurrent RO leases on the same prefix are allowed.
        actor
            .subagent_spawn(make_spawn_event(
                "sa-leases",
                "sub_ro_1",
                None,
                "crates/kepik-types",
                TerritoryAccessMode::ReadOnly,
                1,
                budget,
            ))
            .unwrap();
        actor
            .subagent_spawn(make_spawn_event(
                "sa-leases",
                "sub_ro_2",
                None,
                "crates/kepik-types/src",
                TerritoryAccessMode::ReadOnly,
                1,
                budget,
            ))
            .unwrap();
        assert_eq!(actor.swarm.active_count(), 3);

        // Parent traversal prefix is refused.
        let err = actor
            .subagent_spawn(make_spawn_event(
                "sa-leases",
                "sub_escape",
                None,
                "../outside",
                TerritoryAccessMode::ReadOnly,
                1,
                budget,
            ))
            .unwrap_err();
        assert!(err.to_string().contains("parent traversal"), "{err}");

        // Live stream received the 3 accepted spawns in order.
        let mut spawn_handles = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            if frame.event == kepik_types::EVENT_SUBAGENT_SPAWN {
                spawn_handles.push(frame.handle.unwrap());
            }
        }
        assert_eq!(spawn_handles, vec!["sub_rw", "sub_ro_1", "sub_ro_2"]);
        actor.running_turn.take().unwrap().handle.abort();
    }

    #[tokio::test]
    async fn actor_subagent_budget_gate_rejects_depth_gt_2_and_children_gt_4() {
        use kepik_types::TerritoryAccessMode;

        let root = tempfile::tempdir().unwrap();
        let mut actor = seam_actor(&root, "sa-budget");
        let budget = SwarmBudget::default();

        // Depth > 2 rejected even with default budget.
        let err = actor
            .subagent_spawn(make_spawn_event(
                "sa-budget",
                "sub_too_deep",
                None,
                "a",
                TerritoryAccessMode::ReadOnly,
                3,
                budget,
            ))
            .unwrap_err();
        assert!(
            err.to_string().contains("max_depth") || err.to_string().contains("depth"),
            "{err}"
        );

        // Spawn 4 children across disjoint territories (max allowed = 4).
        for i in 1..=4 {
            actor
                .subagent_spawn(make_spawn_event(
                    "sa-budget",
                    &format!("sub_{i}"),
                    None,
                    &format!("dir_{i}"),
                    TerritoryAccessMode::ReadWrite,
                    if i == 1 { 1 } else { 2 },
                    budget,
                ))
                .unwrap();
        }
        assert_eq!(actor.swarm.active_count(), 4);

        // 5th concurrent child must be rejected by the actor budget gate.
        let err = actor
            .subagent_spawn(make_spawn_event(
                "sa-budget",
                "sub_5",
                None,
                "dir_5",
                TerritoryAccessMode::ReadOnly,
                1,
                budget,
            ))
            .unwrap_err();
        assert!(
            err.to_string().contains("live child limit reached"),
            "{err}"
        );

        // Cancel one child frees a slot and its lease; next spawn succeeds.
        actor.subagent_cancel("sub_4", "rebalance").unwrap();
        assert_eq!(actor.swarm.active_count(), 3);
        actor
            .subagent_spawn(make_spawn_event(
                "sa-budget",
                "sub_5",
                None,
                "dir_4",
                TerritoryAccessMode::ReadWrite,
                1,
                budget,
            ))
            .unwrap();
        assert_eq!(actor.swarm.active_count(), 4);

        // Step/token cap enforcement on progress.
        let err = actor
            .subagent_progress(SubagentProgressEvent {
                schema_version: kepik_types::SUBAGENT_VNEXT_SCHEMA_VERSION,
                session_id: "sa-budget".into(),
                handle: "sub_1".into(),
                step_n: budget.step_cap() + 1,
                tokens_used: 100,
                status: "running".into(),
                message: None,
                active_tool: None,
                blackboard_hits: None,
                extra: BTreeMap::new(),
            })
            .unwrap_err();
        assert!(err.to_string().contains("step_cap"), "{err}");

        let err = actor
            .subagent_progress(SubagentProgressEvent {
                schema_version: kepik_types::SUBAGENT_VNEXT_SCHEMA_VERSION,
                session_id: "sa-budget".into(),
                handle: "sub_1".into(),
                step_n: 1,
                tokens_used: budget.token_cap() + 1,
                status: "running".into(),
                message: None,
                active_tool: None,
                blackboard_hits: None,
                extra: BTreeMap::new(),
            })
            .unwrap_err();
        assert!(err.to_string().contains("token_cap"), "{err}");

        actor.running_turn.take().unwrap().handle.abort();
    }

    #[tokio::test]
    async fn actor_subagent_live_seam_steering_is_fifo_and_preserves_inflight_work() {
        use kepik_types::TerritoryAccessMode;

        let root = tempfile::tempdir().unwrap();
        let mut actor = seam_actor(&root, "sa-steer");
        let budget = SwarmBudget::default();

        actor
            .subagent_spawn(make_spawn_event(
                "sa-steer",
                "sub_worker",
                None,
                "crates/kepik-daemon",
                TerritoryAccessMode::ReadWrite,
                1,
                budget,
            ))
            .unwrap();

        // Enqueue 3 live seam steering items: SeamA, SeamC, and edit/cancel.
        let mk_steer = |id: &str,
                        action: SubagentSteerAction,
                        seam: Option<SteeringSeam>,
                        instruction: Option<&str>| SubagentSteerEvent {
            schema_version: kepik_types::SUBAGENT_VNEXT_SCHEMA_VERSION,
            session_id: "sa-steer".into(),
            handle: "sub_worker".into(),
            steering_id: id.into(),
            action,
            seam,
            instruction: instruction.map(str::to_owned),
            journal_seq: None,
            extra: BTreeMap::new(),
        };

        actor
            .subagent_steer(mk_steer(
                "st_1",
                SubagentSteerAction::Queue,
                Some(SteeringSeam::SeamA),
                Some("first instruction"),
            ))
            .unwrap();
        actor
            .subagent_steer(mk_steer(
                "st_2",
                SubagentSteerAction::Queue,
                Some(SteeringSeam::SeamC),
                Some("second original"),
            ))
            .unwrap();
        actor
            .subagent_steer(mk_steer(
                "st_3",
                SubagentSteerAction::Queue,
                None,
                Some("third to cancel"),
            ))
            .unwrap();

        // Live edit st_2 and cancel st_3 before claim.
        actor
            .subagent_steer(mk_steer(
                "st_2",
                SubagentSteerAction::QueueEdit,
                Some(SteeringSeam::SeamC),
                Some("second edited"),
            ))
            .unwrap();
        actor
            .subagent_steer(mk_steer(
                "st_3",
                SubagentSteerAction::QueueCancel,
                None,
                None,
            ))
            .unwrap();

        // Child remains active throughout (in-flight work not killed).
        assert_eq!(actor.swarm.active_count(), 1);

        // Claiming at SeamC while head is pinned to SeamA must NOT overtake head.
        assert!(actor
            .subagent_claim_steer("sub_worker", SteeringSeam::SeamC)
            .unwrap()
            .is_none());

        // Claim at SeamA pops st_1 first.
        let claimed_1 = actor
            .subagent_claim_steer("sub_worker", SteeringSeam::SeamA)
            .unwrap()
            .expect("st_1 claimed at SeamA");
        assert_eq!(claimed_1.steering_id, "st_1");
        assert_eq!(claimed_1.instruction.as_deref(), Some("first instruction"));
        assert!(claimed_1.journal_seq.is_some());

        // Claim at SeamC pops edited st_2 next; cancelled st_3 never appears.
        let claimed_2 = actor
            .subagent_claim_steer("sub_worker", SteeringSeam::SeamC)
            .unwrap()
            .expect("st_2 claimed at SeamC");
        assert_eq!(claimed_2.steering_id, "st_2");
        assert_eq!(claimed_2.instruction.as_deref(), Some("second edited"));

        assert!(actor
            .subagent_claim_steer("sub_worker", SteeringSeam::SeamA)
            .unwrap()
            .is_none());
        actor.running_turn.take().unwrap().handle.abort();
    }

    #[tokio::test]
    async fn actor_subagent_report_and_drain_release_leases_with_truthful_terminal_state() {
        use kepik_types::{
            EvidenceKind, EvidenceRef, ReportConfidence, SubagentReportSections,
            TerritoryAccessMode,
        };

        let root = tempfile::tempdir().unwrap();
        let mut actor = idle_actor(&root, "sa-shutdown");
        actor.start_cooperative_hold().unwrap();
        let mut rx = actor.daemon.event_tx.subscribe();
        let budget = SwarmBudget::default();

        actor
            .subagent_spawn(make_spawn_event(
                "sa-shutdown",
                "sub_done",
                None,
                "crates/kepik-daemon/src/wire.rs",
                TerritoryAccessMode::ReadWrite,
                1,
                budget,
            ))
            .unwrap();
        actor
            .subagent_spawn(make_spawn_event(
                "sa-shutdown",
                "sub_inflight",
                None,
                "crates/kepik-daemon/src/actor.rs",
                TerritoryAccessMode::ReadWrite,
                1,
                budget,
            ))
            .unwrap();

        // Contradictory report (report_ok=true with unverified evidence) is refused.
        let bad_report = SubagentReportEnvelope {
            schema_version: kepik_types::SUBAGENT_VNEXT_SCHEMA_VERSION,
            session_id: "sa-shutdown".into(),
            handle: "sub_done".into(),
            sections: SubagentReportSections {
                answer: "Claimed done".into(),
                evidence_summary: None,
                artifacts: vec![],
                confidence: ReportConfidence::High,
                confidence_note: None,
                open_questions: vec![],
                extra: BTreeMap::new(),
            },
            evidence_refs: vec![EvidenceRef {
                kind: EvidenceKind::File,
                path_or_uri: "crates/kepik-daemon/src/wire.rs".into(),
                line_range: None,
                sha256: "sha256:fake".into(),
                journal_event_ref: None,
                verified: false,
                extra: BTreeMap::new(),
            }],
            report_path: None,
            verified_count: 0,
            unverified_count: 1,
            report_ok: true,
            error: None,
            extra: BTreeMap::new(),
        };
        assert!(actor.subagent_report(bad_report).is_err());
        assert_eq!(actor.swarm.active_count(), 2);

        // Verified report completes sub_done and releases its lease.
        let good_report = SubagentReportEnvelope {
            schema_version: kepik_types::SUBAGENT_VNEXT_SCHEMA_VERSION,
            session_id: "sa-shutdown".into(),
            handle: "sub_done".into(),
            sections: SubagentReportSections {
                answer: "Verified".into(),
                evidence_summary: Some("All hashes checked".into()),
                artifacts: vec!["crates/kepik-daemon/src/wire.rs".into()],
                confidence: ReportConfidence::High,
                confidence_note: None,
                open_questions: vec![],
                extra: BTreeMap::new(),
            },
            evidence_refs: vec![EvidenceRef {
                kind: EvidenceKind::File,
                path_or_uri: "crates/kepik-daemon/src/wire.rs".into(),
                line_range: None,
                sha256: "sha256:valid".into(),
                journal_event_ref: Some("e_3".into()),
                verified: true,
                extra: BTreeMap::new(),
            }],
            report_path: Some("reports/sub_done.md".into()),
            verified_count: 1,
            unverified_count: 0,
            report_ok: true,
            error: None,
            extra: BTreeMap::new(),
        };
        let completed = actor.subagent_report(good_report).unwrap();
        assert_eq!(completed["status"], "completed");
        assert_eq!(completed["all_evidence_verified"], true);
        assert_eq!(actor.swarm.active_count(), 1);

        // Drain the actor: sub_inflight's lease must be cleanly released with shutdown terminal.
        let tx = actor.command_tx.clone();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        let (response, drained) = oneshot::channel();
        tx.send(SessionActorCommand::Drain { deadline, response })
            .await
            .unwrap();
        tokio::time::timeout_at(deadline, actor.run())
            .await
            .expect("actor drained");
        assert_eq!(drained.await.unwrap(), DrainOutcome::Completed);

        let mut events = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            events.push(frame);
        }
        assert!(events.iter().any(|e| {
            e.event == kepik_types::EVENT_SUBAGENT_REPORT && e.handle.as_deref() == Some("sub_done")
        }));
        assert!(events.iter().any(|e| {
            e.event == crate::wire::EVENT_SUBAGENT_LEASE_RELEASED
                && e.handle.as_deref() == Some("sub_inflight")
                && e.payload["lease"]["revoked"] == true
        }));
        assert!(events.iter().any(|e| {
            e.event == crate::wire::EVENT_SUBAGENT_TERMINAL
                && e.handle.as_deref() == Some("sub_inflight")
                && e.payload["status"] == "shutdown"
                && e.payload["leases_released"] == 1
        }));
    }

    #[tokio::test]
    async fn actor_mailbox_routes_subagent_lifecycle_and_releases_on_disconnect() {
        use kepik_types::{
            EvidenceKind, EvidenceRef, ReportConfidence, SubagentReportSections,
            TerritoryAccessMode,
        };

        let root = tempfile::tempdir().unwrap();
        let actor = idle_actor(&root, "sa-mailbox");
        let tx = actor.command_tx.clone();
        let mut rx = actor.daemon.event_tx.subscribe();
        let actor_task = tokio::spawn(async move { actor.run().await });
        let budget = SwarmBudget::default();

        // 1. Spawn two children over the real SessionActor mailbox.
        let (resp_tx, resp_rx) = oneshot::channel();
        tx.send(SessionActorCommand::SubagentSpawn {
            event: Box::new(make_spawn_event(
                "sa-mailbox",
                "sub_a",
                None,
                "crates/kepik-daemon/src/actor.rs",
                TerritoryAccessMode::ReadWrite,
                1,
                budget,
            )),
            response: resp_tx,
        })
        .await
        .unwrap();
        assert_eq!(resp_rx.await.unwrap().unwrap()["accepted"], true);

        let (resp_tx, resp_rx) = oneshot::channel();
        tx.send(SessionActorCommand::SubagentSpawn {
            event: Box::new(make_spawn_event(
                "sa-mailbox",
                "sub_b",
                None,
                "crates/kepik-daemon/src/wire.rs",
                TerritoryAccessMode::ReadWrite,
                1,
                budget,
            )),
            response: resp_tx,
        })
        .await
        .unwrap();
        assert_eq!(resp_rx.await.unwrap().unwrap()["accepted"], true);

        // 2. Progress update + live steering over the mailbox.
        let (resp_tx, resp_rx) = oneshot::channel();
        tx.send(SessionActorCommand::SubagentProgress {
            event: SubagentProgressEvent {
                schema_version: kepik_types::SUBAGENT_VNEXT_SCHEMA_VERSION,
                session_id: "sa-mailbox".into(),
                handle: "sub_a".into(),
                step_n: 2,
                tokens_used: 1500,
                status: "running".into(),
                message: Some("Working".into()),
                active_tool: Some("read".into()),
                blackboard_hits: Some(3),
                extra: BTreeMap::new(),
            },
            response: resp_tx,
        })
        .await
        .unwrap();
        assert_eq!(resp_rx.await.unwrap().unwrap()["step_n"], 2);

        let (resp_tx, resp_rx) = oneshot::channel();
        tx.send(SessionActorCommand::SubagentSteer {
            event: SubagentSteerEvent {
                schema_version: kepik_types::SUBAGENT_VNEXT_SCHEMA_VERSION,
                session_id: "sa-mailbox".into(),
                handle: "sub_a".into(),
                steering_id: "st_mb_1".into(),
                action: SubagentSteerAction::Queue,
                seam: Some(SteeringSeam::SeamA),
                instruction: Some("Check lease cleanup".into()),
                journal_seq: None,
                extra: BTreeMap::new(),
            },
            response: resp_tx,
        })
        .await
        .unwrap();
        assert_eq!(resp_rx.await.unwrap().unwrap()["queued_len"], 1);

        let (resp_tx, resp_rx) = oneshot::channel();
        tx.send(SessionActorCommand::SubagentClaimSteer {
            handle: "sub_a".into(),
            seam: SteeringSeam::SeamA,
            response: resp_tx,
        })
        .await
        .unwrap();
        let claimed = resp_rx.await.unwrap().unwrap().expect("claimed at SeamA");
        assert_eq!(claimed.steering_id, "st_mb_1");

        // 3. Complete sub_a via verified report over the mailbox.
        let (resp_tx, resp_rx) = oneshot::channel();
        tx.send(SessionActorCommand::SubagentReport {
            envelope: Box::new(SubagentReportEnvelope {
                schema_version: kepik_types::SUBAGENT_VNEXT_SCHEMA_VERSION,
                session_id: "sa-mailbox".into(),
                handle: "sub_a".into(),
                sections: SubagentReportSections {
                    answer: "Complete".into(),
                    evidence_summary: Some("Verified".into()),
                    artifacts: vec![],
                    confidence: ReportConfidence::High,
                    confidence_note: None,
                    open_questions: vec![],
                    extra: BTreeMap::new(),
                },
                evidence_refs: vec![EvidenceRef {
                    kind: EvidenceKind::Receipt,
                    path_or_uri: "receipt://1".into(),
                    line_range: None,
                    sha256: "sha256:1234".into(),
                    journal_event_ref: Some("e_1".into()),
                    verified: true,
                    extra: BTreeMap::new(),
                }],
                report_path: None,
                verified_count: 1,
                unverified_count: 0,
                report_ok: true,
                error: None,
                extra: BTreeMap::new(),
            }),
            response: resp_tx,
        })
        .await
        .unwrap();
        assert_eq!(resp_rx.await.unwrap().unwrap()["status"], "completed");

        // 4. Close the mailbox (simulating disconnect/drop): sub_b must be
        // cleanly released with disconnected terminal state on actor exit.
        let (resp_tx, resp_rx) = oneshot::channel();
        tx.send(SessionActorCommand::SubagentReleaseAll {
            reason: "client_disconnect".into(),
            response: resp_tx,
        })
        .await
        .unwrap();
        let released = resp_rx.await.unwrap().unwrap();
        assert_eq!(released["released"], 1);
        assert_eq!(released["handles"], json!(["sub_b"]));

        let (ack, stopped) = oneshot::channel();
        tx.send(SessionActorCommand::Shutdown { ack })
            .await
            .unwrap();
        stopped.await.unwrap();
        actor_task.await.unwrap();

        let mut kinds = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            kinds.push((frame.event, frame.handle));
        }
        assert!(kinds.contains(&(
            kepik_types::EVENT_SUBAGENT_SPAWN.to_owned(),
            Some("sub_a".into())
        )));
        assert!(kinds.contains(&(
            kepik_types::EVENT_SUBAGENT_PROGRESS.to_owned(),
            Some("sub_a".into())
        )));
        assert!(kinds.contains(&(
            kepik_types::EVENT_SUBAGENT_STEER.to_owned(),
            Some("sub_a".into())
        )));
        assert!(kinds.contains(&(
            kepik_types::EVENT_SUBAGENT_REPORT.to_owned(),
            Some("sub_a".into())
        )));
        assert!(kinds.contains(&(
            crate::wire::EVENT_SUBAGENT_LEASE_RELEASED.to_owned(),
            Some("sub_b".into())
        )));
        assert!(kinds.contains(&(
            crate::wire::EVENT_SUBAGENT_TERMINAL.to_owned(),
            Some("sub_b".into())
        )));
    }

    fn actor_at_history_limit(root: &tempfile::TempDir) -> SessionActor {
        let mut actor = idle_actor(root, "prune-boundary");
        actor.promotion_suppressed = true;
        actor.queue(Some("next prompt".into()), None, None).unwrap();
        let pending = actor.queue.pop().unwrap();
        for i in 0..MAX_TERMINAL_QUEUE_HISTORY {
            actor.queue.push(QueueItem {
                qid: format!("old-{i}"),
                cqid: format!("old-{i}"),
                state: "cancelled".into(),
                ..pending.clone()
            });
        }
        actor.queue.push(pending);
        actor
    }

    // The single-thread runtime never polls the promoted worker before abort.
    #[tokio::test(flavor = "current_thread")]
    async fn terminal_queue_pruning_keeps_promotion_and_expiration_identity() {
        for succeeds in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let mut actor = actor_at_history_limit(&root);
            let qid = actor.queue.last().unwrap().qid.clone();
            let mut live = actor.daemon.event_tx.subscribe();
            actor.promotion_suppressed = false;
            // The fixture uses the daemon home as its workspace, which
            // deterministically fails the read-only slice isolation check.
            actor.daemon.config.read_only_slice = !succeeds;
            let result = actor.promote_next_queued(None);
            let (kind, state) = if succeeds {
                result.unwrap();
                actor.running_turn.take().unwrap().handle.abort();
                ("queue_injected", "promoted")
            } else {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
                assert!(actor.running_turn.is_none());
                ("queue_updated", "expired")
            };
            assert_eq!(
                live.try_recv().unwrap().payload["item"]["state"],
                "injecting"
            );
            let frame = live.try_recv().unwrap();
            assert_eq!(frame.event, kind);
            assert_eq!(frame.payload["qid"], qid);
            assert_eq!(frame.payload["item"]["state"], state);
            let queue = frame.payload["queue"].as_array().unwrap();
            assert_eq!(queue.len(), MAX_TERMINAL_QUEUE_HISTORY);
            assert_eq!(queue.last(), Some(&frame.payload["item"]));
            let events = rows(&actor);
            let row = events.last().unwrap();
            assert_eq!(row.kind(), Some(kind));
            assert_eq!(row.get("qid"), Some(&frame.payload["qid"]));
            assert_eq!(row.get("state"), Some(&frame.payload["item"]["state"]));
        }
    }

    #[test]
    fn terminal_queue_pruning_reconciles_the_delivered_item_and_keeps_its_successor() {
        let root = tempfile::tempdir().unwrap();
        let mut actor = actor_at_history_limit(&root);
        let qid = actor.queue.last().unwrap().qid.clone();
        let next = actor.queue(Some("later".into()), None, None).unwrap();
        let mut live = actor.daemon.event_tx.subscribe();
        let delivery = Journal::open_existing(root.path(), &actor.session_id)
            .unwrap()
            .emit("user", json!({"steer_qid":qid,"text":"next prompt"}))
            .unwrap();
        actor.reconcile_delivered_steering(&[delivery]).unwrap();
        let frame = live.try_recv().unwrap();
        assert_eq!(frame.event, "queue_injected");
        assert_eq!(frame.payload["qid"], qid);
        assert_eq!(frame.payload["item"]["state"], "injected");
        let queue = frame.payload["queue"].as_array().unwrap();
        assert_eq!(queue.len(), MAX_TERMINAL_QUEUE_HISTORY + 1);
        assert_eq!(queue.last().unwrap()["qid"], next["qid"]);
        assert_eq!(queue.last().unwrap()["state"], "queued");
    }

    #[test]
    fn terminal_queue_and_completed_reports_are_pruned_to_bounded_caps() {
        let root = tempfile::tempdir().unwrap();
        let mut actor = idle_actor(&root, "prune-test");

        for i in 0..50 {
            actor.queue.push(QueueItem {
                qid: format!("q_{i}"),
                cqid: format!("cq_{i}"),
                text: format!("msg {i}"),
                has_media: false,
                state: if i == 10 {
                    "queued".into()
                } else {
                    "injected".into()
                },
                queued_ts: i as u64,
                queued_by: "client".into(),
                origin_client: None,
                origin_session: Some("prune-test".into()),
                handle: None,
                seam: None,
                reason: None,
                detail: None,
                event_n: None,
                replayed: false,
                mode: Some("seam".into()),
                revision: 1,
                claim_id: None,
                attachments: Vec::new(),
            });
        }
        actor.prune_terminal_history();
        assert!(actor
            .queue
            .iter()
            .any(|item| item.qid == "q_10" && item.state == "queued"));
        let terminal_remaining = actor
            .queue
            .iter()
            .filter(|item| item.state == "injected")
            .count();
        assert_eq!(terminal_remaining, MAX_TERMINAL_QUEUE_HISTORY);
        assert_eq!(actor.queue.last().unwrap().qid, "q_49");

        let budget = SwarmBudget::default();
        for i in 0..25 {
            let handle = format!("sub_{i:02}");
            let spawn = make_spawn_event(
                "prune-test",
                &handle,
                None,
                &format!("src/f{i}.rs"),
                kepik_types::TerritoryAccessMode::ReadOnly,
                1,
                budget,
            );
            actor.swarm.spawn(&spawn).unwrap();
            let env = SubagentReportEnvelope {
                schema_version: kepik_types::SUBAGENT_VNEXT_SCHEMA_VERSION,
                session_id: "prune-test".into(),
                handle: handle.clone(),
                sections: kepik_types::SubagentReportSections {
                    answer: "ok".into(),
                    evidence_summary: None,
                    artifacts: vec![],
                    confidence: kepik_types::ReportConfidence::High,
                    confidence_note: None,
                    open_questions: vec![],
                    extra: BTreeMap::new(),
                },
                evidence_refs: vec![],
                report_path: None,
                verified_count: 0,
                unverified_count: 0,
                report_ok: true,
                error: None,
                extra: BTreeMap::new(),
            };
            actor.swarm.complete_with_report(env, "completed");
        }
        assert_eq!(actor.swarm.completed_reports.len(), MAX_COMPLETED_REPORTS);
        assert_eq!(actor.swarm.terminated.len(), MAX_COMPLETED_REPORTS);
        assert!(actor.swarm.completed_reports.contains_key("sub_24"));
        assert!(!actor.swarm.completed_reports.contains_key("sub_00"));
    }
}

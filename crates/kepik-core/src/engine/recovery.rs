//! Journal-only recovery facts for restart and attach paths.
//!
//! This module never invokes a provider or effect. It classifies durable facts
//! conservatively so a restarted runtime can resume or surface uncertainty
//! without guessing that an in-flight operation completed.

use crate::journal::{Journal, JournalEvent};
use crate::native_journal::{NativeEvent, NativeJournal};
use crate::steering_ledger::{SteeringIssue, SteeringLedger};
use crate::tools::receipt::{is_workspace_mutation, receipt_tool, settled_mutation};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryDisposition {
    Completed,
    Resumable,
    Failed,
    Interrupted,
    Uncertain,
    Idle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InFlightEffect {
    pub call_id: String,
    pub action_n: u64,
    pub tool: String,
    pub args_hash: Option<String>,
    pub turn_id: Option<String>,
    pub disposition: RecoveryDisposition,
    pub result_n: Option<u64>,
    pub receipt_status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderAttempt {
    pub request_id: String,
    pub turn_id: Option<String>,
    pub retry: u64,
    pub completed: bool,
    pub terminal_kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeFact {
    pub kind: String,
    pub turn_id: Option<String>,
    pub request_id: Option<String>,
    pub call_id: Option<String>,
    pub action_n: Option<u64>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoverySummary {
    pub disposition: RecoveryDisposition,
    pub turn_id: Option<String>,
    pub turn_start_n: Option<u64>,
    pub last_event_n: Option<u64>,
    /// Sequence number of the terminal event (turn_end) for this turn, if any.
    /// Used by acknowledgement logic to determine if a turn is settled.
    #[serde(default)]
    pub terminal_event_n: Option<u64>,
    pub provider_attempts: Vec<ProviderAttempt>,
    pub in_flight_effects: Vec<InFlightEffect>,
    pub completed_call_ids: Vec<String>,
    pub pending_call_ids: Vec<String>,
    pub retry_count: u64,
    pub budget_events: u64,
    pub activity_event_count: usize,
    pub resume_facts: Vec<ResumeFact>,
    /// Session-wide steering queue facts from the pure steering ledger:
    /// a durable claim with no model-visible user row
    /// (`steering_claim_without_user`) or a contradictory queue history.
    /// Not turn-scoped, so they do not change `disposition`, but any one of
    /// them requires an explicit operator decision.
    #[serde(default)]
    pub steering_facts: Vec<SteeringIssue>,
}

impl RecoverySummary {
    pub fn requires_operator_review(&self) -> bool {
        self.disposition == RecoveryDisposition::Uncertain
            || !self.resume_facts.is_empty()
            || !self.steering_facts.is_empty()
            || self
                .in_flight_effects
                .iter()
                .any(|effect| effect.disposition == RecoveryDisposition::Uncertain)
    }

    pub fn can_resume_without_repeating_effects(&self) -> bool {
        self.disposition == RecoveryDisposition::Resumable
            && self.pending_call_ids.is_empty()
            && self.resume_facts.is_empty()
            && !self.requires_operator_review()
    }
}

pub fn recover_journal(journal: &mut Journal) -> io::Result<RecoverySummary> {
    journal.refresh()?;
    recover_events(&journal.read_all()?)
}

pub fn recover_events(events: &[JournalEvent]) -> io::Result<RecoverySummary> {
    let mut summary = reduce_recovery_events(events)?;
    summary.steering_facts = SteeringLedger::from_journal_events(events)
        .issues()
        .to_vec();
    apply_recovery_acknowledgement(&mut summary, last_acknowledged_through(events));
    Ok(summary)
}

/// Read-only native-state projection. The imported `legacy` provenance is not
/// used: native kind/sequence/payload alone must suffice after conversion.
pub fn recover_native_events(events: &[NativeEvent]) -> io::Result<RecoverySummary> {
    let mut summary = reduce_recovery_events(events)?;
    summary.steering_facts = SteeringLedger::from_native_events(events).issues().to_vec();
    apply_recovery_acknowledgement(&mut summary, last_acknowledged_through(events));
    Ok(summary)
}

/// Journal kind written when an operator explicitly settles the recovery
/// facts that exist at a given journal sequence. It never replays a provider
/// request or effect; it only records the human decision durably.
pub const RECOVERY_ACKNOWLEDGED_KIND: &str = "recovery_acknowledged";
const PENDING_TOOL_CALL: &str = "finalized_tool_call_pending";

/// Highest trusted `through_n` of any `recovery_acknowledged` event.
///
/// Fail closed: a missing/invalid `through_n`, a missing acknowledgement row
/// sequence, or a `through_n` that reaches past that acknowledgement row is
/// ignored. Future prefixes must never settle later journal facts.
fn last_acknowledged_through<E: RecoveryRecord>(events: &[E]) -> Option<u64> {
    events
        .iter()
        .filter(|event| event.kind() == Some(RECOVERY_ACKNOWLEDGED_KIND))
        .filter_map(|event| {
            let through = event.get("through_n").and_then(Value::as_u64)?;
            let ack_n = event.n()?;
            (through <= ack_n).then_some(through)
        })
        .max()
}

/// Settle facts the operator acknowledged. A fact is settled only if the row
/// that exposed it is at or before `through_n`; anything that appears later,
/// or carries no sequence number, still requires review. An acknowledgement
/// only closes a turn that already has a durable terminal at or before that
/// prefix; open turns remain blocked for operator review.
fn apply_recovery_acknowledgement(summary: &mut RecoverySummary, through: Option<u64>) {
    let Some(through) = through else {
        return;
    };
    summary
        .steering_facts
        .retain(|issue| issue.n.is_none_or(|n| n > through));
    summary.resume_facts.retain(|fact| {
        // The open-turn gate treats this as a replay blocker. Acknowledging
        // evidence alone must not let it project a disputed result as truth.
        if fact.kind == PENDING_TOOL_CALL && summary.terminal_event_n.is_none_or(|n| n > through) {
            return true;
        }
        // Fail closed on sequence-less facts: without a row number there is no
        // way to prove they were part of the reviewed prefix.
        fact.action_n.is_none_or(|n| n > through)
    });
    for effect in &mut summary.in_flight_effects {
        if effect.disposition == RecoveryDisposition::Uncertain && effect.action_n <= through {
            effect.disposition = RecoveryDisposition::Interrupted;
        }
    }
    let uncertain_effects = summary
        .in_flight_effects
        .iter()
        .any(|effect| effect.disposition == RecoveryDisposition::Uncertain);
    // A turn is settled only when the reviewed prefix already includes a
    // durable terminal (or the session is idle). An open turn cannot become
    // resumable from acknowledgement alone.
    let turn_settled = matches!(
        summary.disposition,
        RecoveryDisposition::Interrupted
            | RecoveryDisposition::Failed
            | RecoveryDisposition::Completed
            | RecoveryDisposition::Idle
    ) || summary.disposition == RecoveryDisposition::Uncertain
        && summary
            .terminal_event_n
            .is_some_and(|terminal_n| terminal_n <= through)
        && summary.resume_facts.is_empty()
        && !uncertain_effects;
    if turn_settled
        && summary.resume_facts.is_empty()
        && !uncertain_effects
        && summary.steering_facts.is_empty()
        && matches!(
            summary.disposition,
            RecoveryDisposition::Uncertain | RecoveryDisposition::Resumable
        )
    {
        summary.disposition = RecoveryDisposition::Interrupted;
    }
}

pub fn recover_native_journal(journal: &mut NativeJournal) -> io::Result<RecoverySummary> {
    journal.refresh()?;
    recover_native_events(journal.events())
}

pub(crate) trait RecoveryRecord {
    fn kind(&self) -> Option<&str>;
    fn n(&self) -> Option<u64>;
    fn get(&self, field: &str) -> Option<&Value>;
}

impl RecoveryRecord for JournalEvent {
    fn kind(&self) -> Option<&str> {
        JournalEvent::kind(self)
    }
    fn n(&self) -> Option<u64> {
        JournalEvent::n(self)
    }
    fn get(&self, field: &str) -> Option<&Value> {
        JournalEvent::get(self, field)
    }
}

impl RecoveryRecord for NativeEvent {
    fn kind(&self) -> Option<&str> {
        Some(&self.kind)
    }
    fn n(&self) -> Option<u64> {
        Some(self.seq)
    }
    fn get(&self, field: &str) -> Option<&Value> {
        self.payload.get(field)
    }
}

/// One turn's receipt evidence. Recovery and history must agree on which
/// result rows are trustworthy; acknowledgement is not part of this test.
struct MutationReceipts<'a, E> {
    rows: BTreeMap<&'a str, Vec<&'a E>>,
    links: BTreeMap<(&'static str, &'a str), Vec<&'a E>>,
    tools: BTreeMap<&'a str, &'a str>,
    orphan_results: Vec<u64>,
}

struct MutationCheck<'a, E> {
    action: Option<&'a E>,
    first_row_n: Option<u64>,
    latest_evidence_n: Option<u64>,
    settled: Option<&'a E>,
    unverified_results: Vec<u64>,
}

impl<'a, E: RecoveryRecord> MutationReceipts<'a, E> {
    fn new() -> Self {
        Self {
            rows: BTreeMap::new(),
            links: BTreeMap::new(),
            tools: BTreeMap::new(),
            orphan_results: Vec::new(),
        }
    }

    fn note_tool(&mut self, call_id: &'a str, tool: &'a str) {
        if is_workspace_mutation(tool) {
            self.tools.entry(call_id).or_insert(tool);
        }
    }

    /// Returns true for mutation evidence without a usable call ID.
    fn observe(&mut self, event: &'a E) -> bool {
        if !matches!(
            event.kind(),
            Some("action" | "effect_started" | "tool_result")
        ) {
            return false;
        }
        for key in ["action_id", "effect_id"] {
            if let Some(link) = event.get(key).and_then(Value::as_str) {
                self.links.entry((key, link)).or_default().push(event);
            }
        }
        let tool = receipt_tool(event).filter(|tool| is_workspace_mutation(tool));
        if let Some(call_id) = event
            .get("call_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        {
            self.rows.entry(call_id).or_default().push(event);
            if let Some(tool) = tool {
                self.note_tool(call_id, tool);
            }
            false
        } else if tool.is_some() {
            if let Some(n) = terminal_receipt_n(event) {
                self.orphan_results.push(n);
            }
            true
        } else {
            false
        }
    }

    fn exited_exec(&self, call_id: &str, turn_id: Option<&str>, terminal_n: u64) -> bool {
        let Some(rows) = self.rows.get(call_id) else {
            return false;
        };
        let [action, _, result] = rows.as_slice() else {
            return false;
        };
        let Some(action_n) = action.n() else {
            return false;
        };
        let Some(effect) = action.get("effect_id").and_then(Value::as_str) else {
            return false;
        };
        let action_id = format!("ev:{action_n}");
        result.n().is_some_and(|n| n < terminal_n)
            && self
                .links
                .get(&("action_id", action_id.as_str()))
                .is_some_and(|v| v.len() == 2)
            && self
                .links
                .get(&("effect_id", effect))
                .is_some_and(|v| v.len() == 3)
            && crate::tools::receipt::exited_exec(rows, call_id, turn_id)
    }

    fn check(
        &self,
        call_id: &str,
        tool: &str,
        turn_id: Option<&str>,
    ) -> Option<MutationCheck<'a, E>> {
        let rows = self.rows.get(call_id)?;
        let action = rows
            .iter()
            .copied()
            .find(|row| row.kind() == Some("action"));
        let action_link = action
            .and_then(RecoveryRecord::n)
            .map(|n| format!("ev:{n}"));
        let effect_id = action
            .and_then(|row| row.get("effect_id"))
            .and_then(Value::as_str);
        let foreign = [
            ("action_id", action_link.as_deref()),
            ("effect_id", effect_id),
        ]
        .into_iter()
        .filter_map(|(key, link)| self.links.get(&(key, link?)))
        .flatten()
        .copied()
        .filter(|row| row.get("call_id").and_then(Value::as_str) != Some(call_id));
        let mut foreign_link = false;
        let mut unverified_results = Vec::new();
        let mut latest_evidence_n = Some(0_u64);
        for row in rows {
            latest_evidence_n = latest_evidence_n.zip(row.n()).map(|(max, n)| max.max(n));
        }
        for row in foreign {
            foreign_link = true;
            latest_evidence_n = latest_evidence_n.zip(row.n()).map(|(max, n)| max.max(n));
            unverified_results.extend(terminal_receipt_n(row));
        }
        let settled = if foreign_link {
            None
        } else {
            settled_mutation(rows, call_id, tool, None, turn_id)
        };
        if settled.is_none() {
            unverified_results.extend(rows.iter().filter_map(|row| terminal_receipt_n(*row)));
        }
        Some(MutationCheck {
            action,
            first_row_n: rows.iter().find_map(|row| row.n()),
            latest_evidence_n,
            settled,
            unverified_results,
        })
    }
}

fn terminal_receipt_n(event: &impl RecoveryRecord) -> Option<u64> {
    if event.kind() == Some("tool_result") {
        event.n()
    } else {
        None
    }
}

fn finalized_tool_identities<E: RecoveryRecord>(event: &E) -> impl Iterator<Item = (&str, &str)> {
    // Legacy message interrupts can commit an assistant line whose finalized
    // tools were expressly not dispatched.
    let calls = (event.get("interrupted").and_then(Value::as_bool) != Some(true))
        .then(|| event.get("tool_calls").and_then(Value::as_array))
        .flatten();
    calls.into_iter().flatten().filter_map(|call| {
        let id = call.get("id")?.as_str()?;
        let tool = call.get("name")?.as_str()?;
        (!id.is_empty() && !tool.is_empty()).then_some((id, tool))
    })
}

/// Terminal mutation rows whose outcome must not be presented as verified.
/// This is a read-only projection over the complete durable prefix, even
/// when a client asks for only a replay suffix. It never uses an ACK as a
/// receipt, and never joins records across turns.
pub fn unverified_mutation_result_sequences(events: &[JournalEvent]) -> BTreeSet<u64> {
    let mut unverified = BTreeSet::new();
    let mut scan = |span: &[JournalEvent]| {
        let turn_id = span
            .first()
            .and_then(|row| row.get("turn_id"))
            .and_then(Value::as_str);
        let mut receipts = MutationReceipts::new();
        for row in span {
            receipts.observe(row);
            if row.kind() == Some("assistant") {
                for (call_id, tool) in finalized_tool_identities(row) {
                    receipts.note_tool(call_id, tool);
                }
            }
        }
        for (&call_id, &tool) in &receipts.tools {
            if let Some(check) = receipts.check(call_id, tool, turn_id) {
                unverified.extend(check.unverified_results);
            }
        }
        unverified.extend(receipts.orphan_results);
    };
    let mut start = 0;
    let mut in_native_turn = false;
    for (index, row) in events.iter().enumerate() {
        match row.kind() {
            Some("turn_start") => {
                scan(&events[start..index]);
                start = index;
                in_native_turn = true;
            }
            // Legacy histories can lack turn_start. Do not split a native
            // turn on user messages injected by steering.
            Some("user") if !in_native_turn => {
                scan(&events[start..index]);
                start = index;
            }
            Some("turn_end") => in_native_turn = false,
            _ => {}
        }
    }
    scan(&events[start..]);
    unverified
}

fn reduce_recovery_events<E: RecoveryRecord>(events: &[E]) -> io::Result<RecoverySummary> {
    let last_start = events
        .iter()
        .rposition(|event| event.kind() == Some("turn_start"));
    let last_user = events
        .iter()
        .rposition(|event| event.kind() == Some("user"));
    // Python journals may have user events but no persisted turn_start. Also
    // distinguish a new legacy user after a prior turn_end from that old turn.
    let boundary = match (last_start, last_user) {
        (Some(start), Some(user))
            if user > start
                && events[start..user]
                    .iter()
                    .any(|event| event.kind() == Some("turn_end")) =>
        {
            Some(user)
        }
        (Some(start), _) => Some(start),
        (None, user) => user,
    };
    let Some(turn_start_index) = boundary else {
        return Ok(RecoverySummary {
            disposition: RecoveryDisposition::Idle,
            turn_id: None,
            turn_start_n: None,
            last_event_n: events.last().and_then(RecoveryRecord::n),
            terminal_event_n: None,
            provider_attempts: Vec::new(),
            in_flight_effects: Vec::new(),
            completed_call_ids: Vec::new(),
            pending_call_ids: Vec::new(),
            retry_count: 0,
            budget_events: 0,
            activity_event_count: 0,
            resume_facts: Vec::new(),
            steering_facts: Vec::new(),
        });
    };
    let turn_start_event = &events[turn_start_index];
    let turn_id = turn_start_event
        .get("turn_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let tail = &events[turn_start_index..];
    let activity_event_count = tail.len();
    let mut provider_attempts = BTreeMap::<String, ProviderAttempt>::new();
    let mut uncommitted_provider_responses = BTreeMap::<String, Option<String>>::new();
    let mut cancelled_requests = Vec::<String>::new();
    let mut retries = 0_u64;
    let mut budget_events = 0_u64;
    let mut actions = BTreeMap::<String, (u64, String, Option<String>, Option<String>)>::new();
    let mut results = BTreeMap::<String, (u64, String, Option<String>)>::new();
    let mut finalized_tool_calls = BTreeMap::<String, (u64, String)>::new();
    let mut mutation_receipts = MutationReceipts::new();
    let mut terminal: Option<RecoveryDisposition> = None;
    let mut terminal_event_n: Option<u64> = None;
    let mut resume_facts = Vec::new();

    for event in tail {
        if mutation_receipts.observe(event) {
            resume_facts.push(ResumeFact {
                kind: PENDING_TOOL_CALL.into(),
                turn_id: turn_id.clone(),
                request_id: None,
                call_id: None,
                action_n: event.n(),
                reason: "write/edit receipt has no usable call ID; its outcome is unverified"
                    .into(),
            });
        }
        match event.kind() {
            Some("retry") => retries = retries.saturating_add(1),
            Some("budget") => budget_events = budget_events.saturating_add(1),
            Some("provider_request") => {
                if let Some(request_id) = event.get("request_id").and_then(Value::as_str) {
                    resume_facts.push(ResumeFact {
                        kind: "provider_request_in_flight".into(),
                        turn_id: event
                            .get("turn_id")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        request_id: Some(request_id.to_owned()),
                        call_id: None,
                        action_n: event.n(),
                        reason: "provider request has no durable terminal response".into(),
                    });
                    provider_attempts.insert(
                        request_id.to_owned(),
                        ProviderAttempt {
                            request_id: request_id.to_owned(),
                            turn_id: event
                                .get("turn_id")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            retry: event.get("retry").and_then(Value::as_u64).unwrap_or(0),
                            completed: false,
                            terminal_kind: None,
                        },
                    );
                }
            }
            Some("provider_cancelled") => {
                // Local cancellation evidence for exactly one request. The
                // remote outcome stays unknown (billing is not claimed either
                // way), but the attempt is resolved: the operator's own `now`
                // stop is durable and there is no response to replay. It never
                // resolves a different or missing request id.
                if let Some(request_id) = event.get("request_id").and_then(Value::as_str) {
                    if let Some(attempt) = provider_attempts.get_mut(request_id) {
                        attempt.completed = true;
                        attempt.terminal_kind = Some("provider_cancelled".into());
                        cancelled_requests.push(request_id.to_owned());
                        resume_facts.retain(|fact| fact.request_id.as_deref() != Some(request_id));
                    }
                }
            }
            Some("provider_response") | Some("provider_done") | Some("provider_error") => {
                if let Some(request_id) = event.get("request_id").and_then(Value::as_str) {
                    let attempt = provider_attempts
                        .entry(request_id.to_owned())
                        .or_insert_with(|| ProviderAttempt {
                            request_id: request_id.to_owned(),
                            turn_id: event
                                .get("turn_id")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            retry: event.get("retry").and_then(Value::as_u64).unwrap_or(0),
                            completed: false,
                            terminal_kind: None,
                        });
                    attempt.completed = true;
                    attempt.terminal_kind = event.kind().map(str::to_owned);
                    resume_facts.retain(|fact| fact.request_id.as_deref() != Some(request_id));
                    if matches!(event.kind(), Some("provider_response" | "provider_done")) {
                        let response_turn = event
                            .get("turn_id")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        uncommitted_provider_responses
                            .insert(request_id.to_owned(), response_turn.clone());
                        resume_facts.push(ResumeFact {
                            kind: "provider_response_uncommitted".into(),
                            turn_id: response_turn,
                            request_id: Some(request_id.to_owned()),
                            call_id: None,
                            action_n: event.n(),
                            reason: "provider response completed without a durable assistant message; replay could duplicate a billed request".into(),
                        });
                    } else {
                        uncommitted_provider_responses.remove(request_id);
                    }
                }
            }
            Some("assistant") => {
                // An explicit request identity is authoritative. Only ID-less
                // assistant events may use the single-response fallback.
                let committed_request = match event.get("request_id").and_then(Value::as_str) {
                    Some(request_id) => uncommitted_provider_responses
                        .contains_key(request_id)
                        .then(|| request_id.to_owned()),
                    None => {
                        let assistant_turn = event
                            .get("turn_id")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        if uncommitted_provider_responses.len() == 1 {
                            uncommitted_provider_responses
                                .iter()
                                .find(|(_, turn)| {
                                    turn.as_ref() == assistant_turn.as_ref() || turn.is_none()
                                })
                                .map(|(request_id, _)| request_id.clone())
                        } else {
                            None
                        }
                    }
                };
                if let Some(request_id) = committed_request {
                    uncommitted_provider_responses.remove(&request_id);
                    resume_facts.retain(|fact| {
                        fact.kind != "provider_response_uncommitted"
                            || fact.request_id.as_deref() != Some(request_id.as_str())
                    });
                }
                for (call_id, tool) in finalized_tool_identities(event) {
                    mutation_receipts.note_tool(call_id, tool);
                    finalized_tool_calls.insert(
                        call_id.to_owned(),
                        (event.n().unwrap_or_default(), tool.to_owned()),
                    );
                }
            }
            Some("action") => {
                if let Some(call_id) = event.get("call_id").and_then(Value::as_str) {
                    finalized_tool_calls.remove(call_id);
                    if uncommitted_provider_responses.len() == 1 {
                        let request_id = uncommitted_provider_responses
                            .keys()
                            .next()
                            .expect("length checked")
                            .clone();
                        uncommitted_provider_responses.remove(&request_id);
                        resume_facts.retain(|fact| {
                            fact.kind != "provider_response_uncommitted"
                                || fact.request_id.as_deref() != Some(request_id.as_str())
                        });
                    }
                    if let Some(action_n) = event.n() {
                        actions.insert(
                            call_id.to_owned(),
                            (
                                action_n,
                                event
                                    .get("tool")
                                    .or_else(|| event.get("name"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("unknown")
                                    .to_owned(),
                                event
                                    .get("args_hash")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned),
                                event
                                    .get("turn_id")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned),
                            ),
                        );
                    }
                }
            }
            Some("tool_result") => {
                if let Some(call_id) = event.get("call_id").and_then(Value::as_str) {
                    finalized_tool_calls.remove(call_id);
                    if uncommitted_provider_responses.len() == 1 {
                        let request_id = uncommitted_provider_responses
                            .keys()
                            .next()
                            .expect("length checked")
                            .clone();
                        uncommitted_provider_responses.remove(&request_id);
                        resume_facts.retain(|fact| {
                            fact.kind != "provider_response_uncommitted"
                                || fact.request_id.as_deref() != Some(request_id.as_str())
                        });
                    }
                    results.insert(
                        call_id.to_owned(),
                        (
                            event.n().unwrap_or_default(),
                            event
                                .get("status")
                                .and_then(Value::as_str)
                                .unwrap_or("unknown")
                                .to_owned(),
                            event
                                .get("turn_id")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                        ),
                    );
                }
            }
            Some("turn_end") => {
                let disposition = match event.get("reason").and_then(Value::as_str) {
                    Some("done") => RecoveryDisposition::Completed,
                    Some("interrupted") | Some("cancelled") => RecoveryDisposition::Interrupted,
                    Some("error") | Some("budget") => RecoveryDisposition::Failed,
                    _ => RecoveryDisposition::Completed,
                };
                terminal = Some(disposition);
                terminal_event_n = event.n();
                // A durable terminal event makes replay ineligible. The
                // uncommitted response is a recovery concern only while the
                // turn remains open.
                uncommitted_provider_responses.clear();
                resume_facts.retain(|fact| fact.kind != "provider_response_uncommitted");
            }
            _ => {}
        }
    }

    // A cancelled request is only settled by a durable terminal. Without one
    // (crash between the cancel record and `turn_end`) the remote outcome is
    // unknown and the turn is not replayable without operator review.
    if terminal.is_none() {
        for request_id in &cancelled_requests {
            resume_facts.push(ResumeFact {
                kind: "provider_cancelled_turn_open".into(),
                turn_id: turn_id.clone(),
                request_id: Some(request_id.clone()),
                call_id: None,
                action_n: None,
                reason: "provider request was cancelled locally but the turn has no durable terminal; remote outcome is unknown and replay could duplicate a billed request".into(),
            });
        }
    }

    let mut in_flight_effects = Vec::new();
    for (&call_id, &tool) in &mutation_receipts.tools {
        let Some(check) = mutation_receipts.check(call_id, tool, turn_id.as_deref()) else {
            continue; // The finalized-call check covers calls with no receipt rows.
        };
        actions.remove(call_id);
        results.remove(call_id);
        finalized_tool_calls.remove(call_id);
        let action = check.action;
        let (disposition, result_n, receipt_status) = if let Some(result) = check.settled {
            // Historical non-owning hosts could refuse without an action;
            // preserve the settled tool lot without inventing an effect row.
            if action.is_none() {
                continue;
            }
            (
                RecoveryDisposition::Completed,
                result.n(),
                result
                    .get("status")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            )
        } else {
            // Unlike a dangling legacy read, this cannot be safely projected
            // by the historical open-turn resume path. Use its existing
            // pending-call blocker until the operator settles the receipt.
            resume_facts.push(ResumeFact {
                kind: PENDING_TOOL_CALL.into(),
                turn_id: turn_id.clone(),
                request_id: None,
                call_id: Some(call_id.into()),
                // An ACK must cover even the newest contradictory row, and
                // cannot cover evidence that lacks a durable sequence.
                action_n: check.latest_evidence_n,
                reason:
                    "write/edit outcome is unverified: no consistent terminal receipt for this call"
                        .into(),
            });
            (RecoveryDisposition::Uncertain, None, None)
        };
        in_flight_effects.push(InFlightEffect {
            call_id: call_id.into(),
            action_n: action
                .and_then(|row| row.n())
                .or(check.first_row_n)
                .unwrap_or_default(),
            tool: tool.into(),
            args_hash: action
                .and_then(|row| row.get("args_hash"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            turn_id: turn_id.clone(),
            disposition,
            result_n,
            receipt_status,
        });
    }
    for (call_id, (assistant_n, tool)) in &finalized_tool_calls {
        resume_facts.push(ResumeFact {
            kind: PENDING_TOOL_CALL.into(),
            turn_id: turn_id.clone(),
            request_id: None,
            call_id: Some(call_id.clone()),
            action_n: Some(*assistant_n),
            reason: format!(
                "finalized {tool} call has no durable action or result; explicit recovery must decide whether to dispatch it"
            ),
        });
    }
    for (call_id, (action_n, tool, args_hash, action_turn_id)) in actions {
        if let Some((result_n, status, result_turn_id)) = results
            .get(&call_id)
            .filter(|(result_n, _, _)| *result_n > action_n)
        {
            let disposition = if matches!(
                status.as_str(),
                "succeeded"
                    | "benign_no_match"
                    | "failed"
                    | "denied"
                    | "rejected"
                    | "cached"
                    // A prewarmed read has a durable action/result pair but
                    // reports FileSlate observation rather than execution.
                    | "slate"
                    | "dry_run"
                    | "not_started"
                    | "aborted"
                    | "not_executed"
            ) || (tool == "exec"
                && status == "uncertain"
                && terminal_event_n.is_some_and(|n| {
                    mutation_receipts.exited_exec(&call_id, turn_id.as_deref(), n)
                })) {
                RecoveryDisposition::Completed
            } else {
                RecoveryDisposition::Uncertain
            };
            in_flight_effects.push(InFlightEffect {
                call_id,
                action_n,
                tool,
                args_hash,
                turn_id: result_turn_id.clone().or(action_turn_id),
                disposition,
                result_n: Some(*result_n),
                receipt_status: Some(status.clone()),
            });
        } else {
            resume_facts.push(ResumeFact {
                kind: "effect_in_flight".into(),
                turn_id: action_turn_id.clone(),
                request_id: None,
                call_id: Some(call_id.clone()),
                action_n: Some(action_n),
                reason: "effect action has no later durable result receipt".into(),
            });
            in_flight_effects.push(InFlightEffect {
                call_id,
                action_n,
                tool,
                args_hash,
                turn_id: action_turn_id,
                disposition: RecoveryDisposition::Uncertain,
                result_n: None,
                receipt_status: None,
            });
        }
    }
    in_flight_effects.sort_by_key(|effect| effect.action_n);
    resume_facts.retain(|fact| match fact.kind.as_str() {
        "provider_request_in_flight" => provider_attempts
            .get(fact.request_id.as_deref().unwrap_or_default())
            .is_some_and(|attempt| !attempt.completed),
        "provider_response_uncommitted" => fact
            .request_id
            .as_deref()
            .is_some_and(|request_id| uncommitted_provider_responses.contains_key(request_id)),
        "effect_in_flight" => fact.call_id.as_deref().is_some_and(|call_id| {
            let action_n = fact.action_n.unwrap_or_default();
            !results
                .get(call_id)
                .is_some_and(|(result_n, _, _)| *result_n > action_n)
        }),
        _ => true,
    });
    let completed_call_ids = in_flight_effects
        .iter()
        .filter(|effect| {
            effect.result_n.is_some() && effect.disposition == RecoveryDisposition::Completed
        })
        .map(|effect| effect.call_id.clone())
        .collect::<Vec<_>>();
    let pending_call_ids = in_flight_effects
        .iter()
        .filter(|effect| effect.result_n.is_none())
        .map(|effect| effect.call_id.clone())
        .collect::<Vec<_>>();
    let disposition = if !resume_facts.is_empty()
        || in_flight_effects
            .iter()
            .any(|effect| effect.disposition == RecoveryDisposition::Uncertain)
    {
        RecoveryDisposition::Uncertain
    } else {
        terminal.unwrap_or(RecoveryDisposition::Resumable)
    };
    Ok(RecoverySummary {
        disposition,
        turn_id,
        turn_start_n: turn_start_event.n(),
        last_event_n: events.last().and_then(RecoveryRecord::n),
        terminal_event_n,
        provider_attempts: provider_attempts.into_values().collect(),
        in_flight_effects,
        completed_call_ids,
        pending_call_ids,
        retry_count: retries,
        budget_events,
        activity_event_count,
        resume_facts,
        steering_facts: Vec::new(),
    })
}

pub fn recover_session(
    kepik_home: impl AsRef<Path>,
    session_id: &str,
) -> io::Result<RecoverySummary> {
    let mut journal = Journal::open_existing(kepik_home, session_id)?;
    recover_journal(&mut journal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::Journal;
    use tempfile::tempdir;

    #[test]
    fn historical_receipt_projection_does_not_join_across_turns() {
        use serde_json::json;

        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "history").unwrap();
        journal.emit("turn_start", json!({"turn_id":"t1"})).unwrap();
        let action = journal
            .emit(
                "action",
                json!({
                    "call_id":"call", "tool":"write", "executed":false,
                    "args_hash":"args", "effect_id":"effect", "attempt":1
                }),
            )
            .unwrap();
        let action_id = format!("ev:{}", action.n().unwrap());
        journal
            .emit(
                "effect_started",
                json!({
                    "call_id":"call", "tool":"write", "executed":true, "action_id":action_id,
                    "args_hash":"args", "effect_id":"effect", "attempt":1
                }),
            )
            .unwrap();
        journal
            .emit("turn_end", json!({"reason":"interrupted"}))
            .unwrap();
        journal.emit("turn_start", json!({"turn_id":"t2"})).unwrap();
        let terminal = journal
            .emit(
                "tool_result",
                json!({
                    "call_id":"call", "tool":"write", "executed":true, "action_id":action_id,
                    "effect_id":"effect", "attempt":1, "status":"succeeded"
                }),
            )
            .unwrap();
        assert_eq!(
            unverified_mutation_result_sequences(&journal.read_all().unwrap()),
            BTreeSet::from([terminal.n().unwrap()])
        );
    }

    #[test]
    fn recovery_acknowledgement_settles_only_facts_through_sequence() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "recovery-ack").unwrap();
        journal
            .emit("turn_start", serde_json::json!({"turn_id":"t1"}))
            .unwrap();
        journal
            .emit("user", serde_json::json!({"text":"stuck"}))
            .unwrap();
        journal
            .emit(
                "provider_request",
                serde_json::json!({"request_id":"r1","turn_id":"t1"}),
            )
            .unwrap();
        let terminal = journal
            .emit("turn_end", serde_json::json!({"reason":"interrupted"}))
            .unwrap();
        journal
            .emit(
                RECOVERY_ACKNOWLEDGED_KIND,
                serde_json::json!({"through_n": terminal.n().unwrap(), "reason":"reviewed"}),
            )
            .unwrap();
        let summary = recover_journal(&mut journal).unwrap();
        assert_eq!(summary.disposition, RecoveryDisposition::Interrupted);
        assert!(summary.resume_facts.is_empty());
        assert!(!summary.requires_operator_review());

        journal
            .emit(
                "queue_added",
                serde_json::json!({"qid":"q-late","text":"later","state":"queued"}),
            )
            .unwrap();
        journal
            .emit(
                "queue_updated",
                serde_json::json!({"qid":"q-late","state":"injecting"}),
            )
            .unwrap();
        let late = recover_journal(&mut journal).unwrap();
        assert_eq!(late.steering_facts.len(), 1);
        assert!(late.requires_operator_review());
    }
    #[test]
    fn recovery_ack_cannot_cover_future_rows() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "future-ack").unwrap();
        journal
            .emit("turn_start", serde_json::json!({"turn_id":"t"}))
            .unwrap();
        journal
            .emit("user", serde_json::json!({"text":"work"}))
            .unwrap();
        journal
            .emit(
                "provider_request",
                serde_json::json!({"request_id":"r","turn_id":"t"}),
            )
            .unwrap();
        journal
            .emit("turn_end", serde_json::json!({"reason":"interrupted"}))
            .unwrap();
        journal
            .emit(
                RECOVERY_ACKNOWLEDGED_KIND,
                serde_json::json!({"through_n":u64::MAX}),
            )
            .unwrap();
        assert!(
            recover_journal(&mut journal)
                .unwrap()
                .requires_operator_review(),
            "future prefix must not waive uncertainty"
        );
    }

    #[test]
    fn recovery_ack_cannot_hide_later_same_turn_provider_request() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "late-request-ack").unwrap();
        journal
            .emit("turn_start", serde_json::json!({"turn_id":"t"}))
            .unwrap();
        journal
            .emit("user", serde_json::json!({"text":"work"}))
            .unwrap();
        journal
            .emit(
                "provider_request",
                serde_json::json!({"request_id":"r1","turn_id":"t"}),
            )
            .unwrap();
        let terminal = journal
            .emit("turn_end", serde_json::json!({"reason":"interrupted"}))
            .unwrap();
        journal
            .emit(
                RECOVERY_ACKNOWLEDGED_KIND,
                serde_json::json!({"through_n":terminal.n().unwrap()}),
            )
            .unwrap();
        // Acknowledgement up to the terminal is valid; the turn is settled.
        assert!(!recover_journal(&mut journal)
            .unwrap()
            .requires_operator_review());
        // A later request in the same turn must still be visible.
        journal
            .emit(
                "provider_request",
                serde_json::json!({"request_id":"r2","turn_id":"t"}),
            )
            .unwrap();
        let summary = recover_journal(&mut journal).unwrap();
        assert!(
            summary.requires_operator_review(),
            "later request must remain uncertain"
        );
        assert!(summary
            .resume_facts
            .iter()
            .any(|fact| fact.request_id.as_deref() == Some("r2")));
        // An acknowledgement that covers the second request can clear it.
        journal.emit(RECOVERY_ACKNOWLEDGED_KIND, serde_json::json!({"through_n": journal.read_all().unwrap().last().unwrap().n().unwrap()})).unwrap();
        let cleared = recover_journal(&mut journal).unwrap();
        assert!(!cleared.requires_operator_review());
        assert!(cleared.resume_facts.is_empty());
    }

    #[test]
    fn recovery_ack_without_closed_turn_cannot_unblock_replay() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "open-ack").unwrap();
        journal
            .emit("user", serde_json::json!({"text":"work"}))
            .unwrap();
        let request = journal
            .emit("provider_request", serde_json::json!({"request_id":"r"}))
            .unwrap();
        journal
            .emit(
                RECOVERY_ACKNOWLEDGED_KIND,
                serde_json::json!({"through_n":request.n().unwrap()}),
            )
            .unwrap();
        assert!(recover_journal(&mut journal)
            .unwrap()
            .requires_operator_review());
    }

    #[test]
    fn unverified_mutation_blocks_open_turn_projection_even_after_prefix_ack() {
        use crate::engine::resume::{gate_open_turn, ResumeBlock, ResumeConfig, ResumeOutcome};
        use serde_json::json;

        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "mutation-resume").unwrap();
        journal.emit("turn_start", json!({"turn_id":"t"})).unwrap();
        let action = journal
            .emit("action", json!({"call_id":"c","tool":"write"}))
            .unwrap();
        let disputed = journal
            .emit(
                "tool_result",
                json!({
                    "call_id":"c","tool":"write","status":"succeeded","executed":true,
                    "action_id":format!("ev:{}", action.n().unwrap()),
                }),
            )
            .unwrap();
        journal
            .emit(
                RECOVERY_ACKNOWLEDGED_KIND,
                json!({"through_n":disputed.n().unwrap()}),
            )
            .unwrap();
        let events = journal.read_all().unwrap();
        let summary = recover_events(&events).unwrap();
        assert!(summary.completed_call_ids.is_empty());
        assert!(matches!(
            gate_open_turn(&summary, &events, ResumeConfig::disabled(), 0.0),
            ResumeOutcome::Refused { reasons } if reasons.contains(&ResumeBlock::ResumeFacts(1))
        ));

        let terminal = journal
            .emit("turn_end", json!({"reason":"interrupted"}))
            .unwrap();
        journal
            .emit(
                RECOVERY_ACKNOWLEDGED_KIND,
                json!({"through_n":terminal.n().unwrap()}),
            )
            .unwrap();
        let settled = recover_journal(&mut journal).unwrap();
        assert_eq!(settled.disposition, RecoveryDisposition::Interrupted);
        assert!(!settled.requires_operator_review());
        assert!(settled.completed_call_ids.is_empty());
    }

    #[test]
    fn exited_exec_keeps_its_verdict_without_locking_closed_turns() {
        use serde_json::json;
        let home = tempdir().unwrap();
        let mut j = Journal::new(home.path(), "exited").unwrap();
        j.emit("turn_start", json!({"turn_id":"t"})).unwrap();
        let action=j.emit("action",json!({"call_id":"c","tool":"exec","args_hash":"h","effect_id":"e","attempt":1,"executed":false})).unwrap();
        let link = format!("ev:{}", action.n().unwrap());
        j.emit("effect_started",json!({"call_id":"c","tool":"exec","action_id":link,"args_hash":"h","effect_id":"e","attempt":1,"executed":true})).unwrap();
        j.emit("tool_result",json!({
            "call_id":"c","tool":"exec","executed":true,"status":"uncertain","error_kind":"uncertain",
            "action_id":link,"effect_id":"e","attempt":1,"cancelled":false,"timed_out":false,"exit_code":0,
            "meta":{"exit_code":0,"cancelled":false,"timed_out":false,"postcondition":"unknown","path_evidence":[]}
        })).unwrap();
        assert!(recover_journal(&mut j).unwrap().requires_operator_review());
        j.emit("turn_end", json!({"turn_id":"t","reason":"done"}))
            .unwrap();
        let rows = j.read_all().unwrap();
        let summary = recover_events(&rows).unwrap();
        assert!(!summary.requires_operator_review(), "{summary:?}");
        assert_eq!(
            summary.in_flight_effects[0].receipt_status.as_deref(),
            Some("uncertain")
        );
        let mut failed = rows.clone();
        failed[3].fields.insert("exit_code".into(), json!(1));
        failed[3].fields.get_mut("meta").unwrap()["exit_code"] = json!(1);
        assert!(!recover_events(&failed).unwrap().requires_operator_review());

        for (field, bad) in [
            ("executed", json!(false)),
            ("exit_code", Value::Null),
            ("action_id", json!("ev:9999")),
            ("turn_id", json!("another")),
            ("effect_id", json!("foreign")),
            ("tool", json!("read")),
            ("timed_out", json!(true)),
            ("cancelled", json!(true)),
            ("error_kind", Value::Null),
        ] {
            let mut disputed = rows.clone();
            disputed[3].fields.insert(field.into(), bad);
            assert!(
                recover_events(&disputed)
                    .unwrap()
                    .requires_operator_review(),
                "{field}"
            );
        }
        for key in [
            "cancelled",
            "timed_out",
            "cancelled_after_action",
            "supervision_failed",
        ] {
            let mut disputed = rows.clone();
            disputed[3].fields.get_mut("meta").unwrap()[key] = json!(true);
            assert!(
                recover_events(&disputed)
                    .unwrap()
                    .requires_operator_review(),
                "{key}"
            );
        }
        for index in [2, 3] {
            let mut disputed = rows.clone();
            disputed.remove(index);
            assert!(recover_events(&disputed)
                .unwrap()
                .requires_operator_review());
        }
        let mut duplicate = rows.clone();
        duplicate.insert(3, rows[3].clone());
        assert!(recover_events(&duplicate)
            .unwrap()
            .requires_operator_review());
    }

    #[test]
    fn recovery_distinguishes_completed_effects_from_missing_receipts() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "recovery").unwrap();
        journal
            .emit("turn_start", serde_json::json!({"turn_id":"t1"}))
            .unwrap();
        journal
            .emit(
                "provider_request",
                serde_json::json!({"request_id":"r1","turn_id":"t1","retry":0}),
            )
            .unwrap();
        journal
            .emit(
                "provider_done",
                serde_json::json!({"request_id":"r1","turn_id":"t1"}),
            )
            .unwrap();
        journal.emit("action", serde_json::json!({"call_id":"done","tool":"read","args_hash":"sha256:done","turn_id":"t1"})).unwrap();
        journal.emit("tool_result", serde_json::json!({"call_id":"done","tool":"read","status":"succeeded","executed":true,"turn_id":"t1"})).unwrap();
        journal.emit("action", serde_json::json!({"call_id":"unknown","tool":"exec","args_hash":"sha256:unknown","turn_id":"t1"})).unwrap();
        let summary = recover_journal(&mut journal).unwrap();
        assert_eq!(summary.disposition, RecoveryDisposition::Uncertain);
        assert_eq!(summary.provider_attempts.len(), 1);
        assert_eq!(summary.completed_call_ids, vec!["done"]);
        assert_eq!(summary.pending_call_ids, vec!["unknown"]);
        assert_eq!(
            summary.in_flight_effects[1].disposition,
            RecoveryDisposition::Uncertain
        );
        assert!(summary.requires_operator_review());
        assert!(!summary.can_resume_without_repeating_effects());
        assert_eq!(summary.resume_facts.len(), 1);
        assert_eq!(summary.resume_facts[0].kind, "effect_in_flight");
    }

    #[test]
    fn recovery_marks_open_clean_turn_resumable_and_terminal_reasons_honestly() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "recovery-open").unwrap();
        journal
            .emit("turn_start", serde_json::json!({"turn_id":"open"}))
            .unwrap();
        journal
            .emit("user", serde_json::json!({"text":"resume me"}))
            .unwrap();
        let open = recover_journal(&mut journal).unwrap();
        assert_eq!(open.disposition, RecoveryDisposition::Resumable);
        assert!(open.can_resume_without_repeating_effects());
        journal
            .emit("turn_end", serde_json::json!({"reason":"interrupted"}))
            .unwrap();
        assert_eq!(
            recover_journal(&mut journal).unwrap().disposition,
            RecoveryDisposition::Interrupted
        );
    }

    #[test]
    fn finalized_tool_call_without_action_requires_explicit_recovery() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "recovery-finalized-call").unwrap();
        journal
            .emit("turn_start", serde_json::json!({"turn_id":"t"}))
            .unwrap();
        journal
            .emit("user", serde_json::json!({"text":"read file"}))
            .unwrap();
        journal
            .emit(
                "provider_done",
                serde_json::json!({"request_id":"r1","turn_id":"t"}),
            )
            .unwrap();
        journal
            .emit(
                "assistant",
                serde_json::json!({"turn_id":"t","tool_calls":[{"id":"call_4_0","name":"read","arguments":{"path":"a.txt"}}]}),
            )
            .unwrap();
        let pending = recover_journal(&mut journal).unwrap();
        assert_eq!(pending.disposition, RecoveryDisposition::Uncertain);
        assert!(pending.requires_operator_review());
        assert_eq!(pending.resume_facts.len(), 1);
        assert_eq!(pending.resume_facts[0].kind, "finalized_tool_call_pending");
        assert_eq!(pending.resume_facts[0].call_id.as_deref(), Some("call_4_0"));
        assert!(!pending.can_resume_without_repeating_effects());

        journal
            .emit(
                "action",
                serde_json::json!({"call_id":"call_4_0","name":"read","arguments":{"path":"a.txt"},"turn_id":"t"}),
            )
            .unwrap();
        journal
            .emit(
                "tool_result",
                serde_json::json!({"call_id":"call_4_0","name":"read","status":"succeeded","turn_id":"t"}),
            )
            .unwrap();
        let settled = recover_journal(&mut journal).unwrap();
        assert_eq!(settled.disposition, RecoveryDisposition::Resumable);
        assert!(settled.resume_facts.is_empty());
    }

    #[test]
    fn explicitly_interrupted_finalized_tool_lot_is_not_mislabeled_as_pending() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "recovery-skipped-lot").unwrap();
        journal
            .emit("turn_start", serde_json::json!({"turn_id":"t"}))
            .unwrap();
        journal
            .emit(
                "user",
                serde_json::json!({"text":"stop after this message"}),
            )
            .unwrap();
        journal
            .emit(
                "assistant",
                serde_json::json!({
                    "interrupted": true,
                    "tool_calls":[{"id":"call_2_0","name":"read","arguments":{"path":"a.txt"}}]
                }),
            )
            .unwrap();
        journal
            .emit(
                "note",
                serde_json::json!({"text":"1 finalized tool call NOT executed"}),
            )
            .unwrap();
        journal
            .emit(
                "turn_end",
                serde_json::json!({"reason":"interrupted","turn_id":"t"}),
            )
            .unwrap();
        let summary = recover_journal(&mut journal).unwrap();
        assert_eq!(summary.disposition, RecoveryDisposition::Interrupted);
        assert!(!summary.requires_operator_review());
        assert!(summary.resume_facts.is_empty());
    }

    #[test]
    fn facts_only_interrupted_assistant_is_non_dispatch_evidence() {
        // SYN-06 / contract B4 standing rule: recovery must agree with the new
        // cancel terminal shape in the same change. A facts-only interrupted
        // assistant (empty text, typed provider_artifacts, no tool lot) is durable
        // non-dispatch evidence — not a crash window — exactly like a text-bearing
        // interrupted assistant. The additive artifact fields change nothing.
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "recovery-facts-only").unwrap();
        journal
            .emit("turn_start", serde_json::json!({"turn_id":"t"}))
            .unwrap();
        journal
            .emit("user", serde_json::json!({"text":"inspect"}))
            .unwrap();
        journal
            .emit(
                "provider_request",
                serde_json::json!({"request_id":"r1","turn_id":"t"}),
            )
            .unwrap();
        journal
            .emit(
                "provider_cancelled",
                serde_json::json!({"request_id":"r1","turn_id":"t","stage":"stream",
                    "outcome":"cancelled_locally_remote_outcome_unknown"}),
            )
            .unwrap();
        journal
            .emit(
                "assistant",
                serde_json::json!({
                    "text": "",
                    "turn_id": "t",
                    "partial": true,
                    "interrupted": true,
                    "thinking": "",
                    "thinking_signature": null,
                    "usage": {"prompt_tokens":3,"completion_tokens":2,"total_tokens":5,"raw":{}},
                    "finish_metadata": null,
                    "provider_artifacts": [{
                        "schema_version": 1,
                        "identity": {"artifact_id":"r1:a0","provider":"openai","route":"responses","model":"m","request_id":"r1"},
                        "lifecycle": "not_retained",
                        "replay": "never",
                        "digest": "sha256:0000000000000000000000000000000000000000000000000000000000000000"
                    }]
                }),
            )
            .unwrap();
        journal
            .emit(
                "turn_end",
                serde_json::json!({"reason":"interrupted","status":"cancelled","turn_id":"t","partial":false,"preserved":["assistant_message"],"discarded":[]}),
            )
            .unwrap();
        let summary = recover_journal(&mut journal).unwrap();
        assert_eq!(summary.disposition, RecoveryDisposition::Interrupted);
        assert!(!summary.requires_operator_review());
        assert!(summary.resume_facts.is_empty());
    }

    #[test]
    fn native_recovery_detects_finalized_call_without_legacy_provenance() {
        let root = tempdir().unwrap();
        let mut journal =
            NativeJournal::create_session(root.path(), "native-pending", Default::default())
                .unwrap();
        journal
            .append(
                "turn_start",
                serde_json::json!({"turn_id":"t"})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        journal
            .append(
                "user",
                serde_json::json!({"text":"read a.txt","turn_id":"t"})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        journal
            .append(
                "provider_done",
                serde_json::json!({"turn_id":"t","request_id":"r1"})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        journal
            .append("assistant", serde_json::json!({"turn_id":"t","tool_calls":[{"id":"call_2_0","name":"read","arguments":{"path":"a.txt"}}]}).as_object().unwrap().clone())
            .unwrap();
        let summary = recover_native_events(journal.events()).unwrap();
        assert_eq!(summary.disposition, RecoveryDisposition::Uncertain);
        assert_eq!(summary.resume_facts.len(), 1);
        assert_eq!(summary.resume_facts[0].kind, "finalized_tool_call_pending");
        assert_eq!(summary.resume_facts[0].call_id.as_deref(), Some("call_2_0"));
    }

    #[test]
    fn recovery_keeps_a_result_that_precedes_its_action_as_uncertain() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "recovery-order").unwrap();
        journal
            .emit("turn_start", serde_json::json!({"turn_id":"t"}))
            .unwrap();
        journal
            .emit(
                "tool_result",
                serde_json::json!({"call_id":"same","status":"succeeded"}),
            )
            .unwrap();
        journal
            .emit(
                "action",
                serde_json::json!({"call_id":"same","tool":"exec","args_hash":"sha256:new"}),
            )
            .unwrap();
        let summary = recover_journal(&mut journal).unwrap();
        assert_eq!(summary.disposition, RecoveryDisposition::Uncertain);
        assert_eq!(summary.pending_call_ids, vec!["same"]);
        assert!(summary.requires_operator_review());
    }

    #[test]
    fn unresolved_provider_request_is_uncertain_even_without_an_effect() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "recovery-provider").unwrap();
        journal
            .emit("turn_start", serde_json::json!({"turn_id":"t"}))
            .unwrap();
        journal
            .emit(
                "provider_request",
                serde_json::json!({"request_id":"r","turn_id":"t"}),
            )
            .unwrap();
        let summary = recover_journal(&mut journal).unwrap();
        assert_eq!(summary.disposition, RecoveryDisposition::Uncertain);
        assert!(summary.requires_operator_review());
        assert_eq!(summary.resume_facts[0].kind, "provider_request_in_flight");
        crate::trace_contract::assert_case("resume_facts", &journal.read_all().unwrap());
    }

    fn cancelled_attempt_journal(
        name: &str,
        cancelled_payload: Option<serde_json::Value>,
    ) -> (tempfile::TempDir, Journal) {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), name).unwrap();
        journal
            .emit("turn_start", serde_json::json!({"turn_id":"t"}))
            .unwrap();
        journal
            .emit("user", serde_json::json!({"text":"go","turn_id":"t"}))
            .unwrap();
        journal
            .emit(
                "provider_request",
                serde_json::json!({"request_id":"r1","turn_id":"t"}),
            )
            .unwrap();
        if let Some(payload) = cancelled_payload {
            journal.emit("provider_cancelled", payload).unwrap();
        }
        (root, journal)
    }

    #[test]
    fn provider_cancelled_resolves_attempt_and_interrupted_turn_is_not_uncertain() {
        let (_root, mut journal) = cancelled_attempt_journal(
            "recovery-provider-cancelled",
            Some(serde_json::json!({
                "request_id":"r1","turn_id":"t","stage":"setup",
                "outcome":"cancelled_locally_remote_outcome_unknown",
            })),
        );
        journal
            .emit(
                "turn_end",
                serde_json::json!({"reason":"interrupted","status":"cancelled","turn_id":"t"}),
            )
            .unwrap();
        let summary = recover_journal(&mut journal).unwrap();
        assert_eq!(summary.disposition, RecoveryDisposition::Interrupted);
        assert!(
            summary.resume_facts.is_empty(),
            "{:?}",
            summary.resume_facts
        );
        assert!(!summary.requires_operator_review());
        assert_eq!(summary.provider_attempts.len(), 1);
        assert!(summary.provider_attempts[0].completed);
        assert_eq!(
            summary.provider_attempts[0].terminal_kind.as_deref(),
            Some("provider_cancelled")
        );
    }

    #[test]
    fn provider_cancelled_never_makes_an_open_turn_replayable_or_hides_other_attempts() {
        // Cancelled evidence closes only its own request. A different request
        // with no terminal stays in flight, and an unrelated request id never
        // resolves the open attempt.
        let (_root, mut journal) = cancelled_attempt_journal(
            "recovery-provider-cancelled-mismatch",
            Some(serde_json::json!({"request_id":"other","turn_id":"t"})),
        );
        journal
            .emit(
                "turn_end",
                serde_json::json!({"reason":"interrupted","turn_id":"t"}),
            )
            .unwrap();
        let summary = recover_journal(&mut journal).unwrap();
        assert_eq!(summary.disposition, RecoveryDisposition::Uncertain);
        assert_eq!(summary.resume_facts.len(), 1);
        assert_eq!(summary.resume_facts[0].kind, "provider_request_in_flight");
        assert_eq!(summary.resume_facts[0].request_id.as_deref(), Some("r1"));
    }

    #[test]
    fn provider_cancelled_without_durable_terminal_stays_uncertain() {
        let (_root, mut journal) = cancelled_attempt_journal(
            "recovery-provider-cancelled-open",
            Some(serde_json::json!({"request_id":"r1","turn_id":"t","stage":"setup"})),
        );
        let summary = recover_journal(&mut journal).unwrap();
        assert_eq!(summary.disposition, RecoveryDisposition::Uncertain);
        assert!(summary.requires_operator_review());
        assert_eq!(summary.resume_facts.len(), 1);
        assert_eq!(summary.resume_facts[0].kind, "provider_cancelled_turn_open");
        assert!(!summary.can_resume_without_repeating_effects());
    }

    #[test]
    fn provider_cancelled_without_request_id_does_not_resolve_anything() {
        let (_root, mut journal) = cancelled_attempt_journal(
            "recovery-provider-cancelled-anon",
            Some(serde_json::json!({"turn_id":"t"})),
        );
        let summary = recover_journal(&mut journal).unwrap();
        assert_eq!(summary.disposition, RecoveryDisposition::Uncertain);
        assert_eq!(summary.resume_facts[0].kind, "provider_request_in_flight");
    }

    #[test]
    fn interrupted_turn_end_alone_does_not_resolve_an_unrecorded_provider_request() {
        // No cancellation evidence for the request (e.g. an abort that never
        // reached the engine): stay uncertain even though the turn is closed.
        let (_root, mut journal) = cancelled_attempt_journal("recovery-provider-abort", None);
        journal
            .emit(
                "turn_end",
                serde_json::json!({"reason":"interrupted","turn_id":"t"}),
            )
            .unwrap();
        let summary = recover_journal(&mut journal).unwrap();
        assert_eq!(summary.disposition, RecoveryDisposition::Uncertain);
        assert_eq!(summary.resume_facts[0].kind, "provider_request_in_flight");
    }

    #[test]
    fn completed_provider_response_without_assistant_commit_requires_recovery() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "recovery-provider-commit-gap").unwrap();
        journal
            .emit("turn_start", serde_json::json!({"turn_id":"t"}))
            .unwrap();
        journal
            .emit("user", serde_json::json!({"text":"continue","turn_id":"t"}))
            .unwrap();
        journal
            .emit(
                "provider_request",
                serde_json::json!({"request_id":"r1","turn_id":"t"}),
            )
            .unwrap();
        journal
            .emit(
                "provider_done",
                serde_json::json!({"request_id":"r1","turn_id":"t"}),
            )
            .unwrap();
        let gap = recover_journal(&mut journal).unwrap();
        assert_eq!(gap.disposition, RecoveryDisposition::Uncertain);
        assert_eq!(gap.resume_facts.len(), 1);
        assert_eq!(gap.resume_facts[0].kind, "provider_response_uncommitted");
        assert!(!gap.can_resume_without_repeating_effects());

        journal
            .emit(
                "assistant",
                serde_json::json!({"turn_id":"t","request_id":"r1","text":"partial but committed"}),
            )
            .unwrap();
        let committed = recover_journal(&mut journal).unwrap();
        assert_eq!(committed.disposition, RecoveryDisposition::Resumable);
        assert!(committed.resume_facts.is_empty());
    }

    #[test]
    fn explicit_assistant_request_mismatch_keeps_provider_response_uncommitted() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "recovery-request-mismatch").unwrap();
        journal
            .emit("turn_start", serde_json::json!({"turn_id":"t"}))
            .unwrap();
        journal
            .emit(
                "provider_request",
                serde_json::json!({"request_id":"r1","turn_id":"t"}),
            )
            .unwrap();
        journal
            .emit(
                "provider_done",
                serde_json::json!({"request_id":"r1","turn_id":"t"}),
            )
            .unwrap();
        journal
            .emit(
                "assistant",
                serde_json::json!({"request_id":"another-request","turn_id":"t","text":"unrelated commit"}),
            )
            .unwrap();

        let summary = recover_journal(&mut journal).unwrap();
        assert_eq!(summary.disposition, RecoveryDisposition::Uncertain);
        assert!(summary.requires_operator_review());
        assert!(!summary.can_resume_without_repeating_effects());
        assert_eq!(summary.resume_facts.len(), 1);
        assert_eq!(
            summary.resume_facts[0].kind,
            "provider_response_uncommitted"
        );
        assert_eq!(summary.resume_facts[0].request_id.as_deref(), Some("r1"));

        let destination = root.path().join("native");
        crate::stage_legacy_session(journal.events_path(), &destination).unwrap();
        let native = NativeJournal::open(destination.join("events.jsonl")).unwrap();
        let mut native_events = native.events().to_vec();
        for event in &mut native_events {
            event.legacy = None;
        }
        assert_eq!(recover_native_events(&native_events).unwrap(), summary);

        journal
            .emit(
                "assistant",
                serde_json::json!({"request_id":"r1","turn_id":"t","text":"matching commit"}),
            )
            .unwrap();
        let committed = recover_journal(&mut journal).unwrap();
        assert_eq!(committed.disposition, RecoveryDisposition::Resumable);
        assert!(committed.resume_facts.is_empty());
    }

    #[test]
    fn legacy_user_only_turn_is_resumable_and_not_idle() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "legacy-recovery").unwrap();
        journal
            .emit("user", serde_json::json!({"text":"unfinished"}))
            .unwrap();
        assert_eq!(
            recover_journal(&mut journal).unwrap().disposition,
            RecoveryDisposition::Resumable
        );
        journal
            .emit("turn_end", serde_json::json!({"reason":"done"}))
            .unwrap();
        journal
            .emit("user", serde_json::json!({"text":"new unfinished"}))
            .unwrap();
        assert_eq!(
            recover_journal(&mut journal).unwrap().disposition,
            RecoveryDisposition::Resumable
        );
    }

    #[test]
    fn unrecognized_effect_result_status_never_proves_completion() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "unknown-receipt").unwrap();
        journal
            .emit("user", serde_json::json!({"text":"work"}))
            .unwrap();
        journal
            .emit("action", serde_json::json!({"call_id":"c","tool":"exec"}))
            .unwrap();
        journal
            .emit(
                "tool_result",
                serde_json::json!({"call_id":"c","status":"future_status"}),
            )
            .unwrap();
        journal
            .emit("turn_end", serde_json::json!({"reason":"done"}))
            .unwrap();
        let summary = recover_journal(&mut journal).unwrap();
        assert_eq!(summary.disposition, RecoveryDisposition::Uncertain);
        assert!(summary.completed_call_ids.is_empty());
        assert!(summary.requires_operator_review());
    }

    #[test]
    fn converted_native_recovery_matches_source_without_reading_source_or_provenance() {
        let root = tempdir().unwrap();
        let mut source = Journal::new(root.path(), "source").unwrap();
        source
            .emit(
                "user",
                serde_json::json!({"text":"continue after conversion"}),
            )
            .unwrap();
        source
            .emit("provider_request", serde_json::json!({"request_id":"r"}))
            .unwrap();
        source
            .emit("provider_done", serde_json::json!({"request_id":"r"}))
            .unwrap();
        source
            .emit(
                "action",
                serde_json::json!({"call_id":"settled","tool":"read"}),
            )
            .unwrap();
        source
            .emit(
                "tool_result",
                serde_json::json!({"call_id":"settled","status":"succeeded"}),
            )
            .unwrap();
        source
            .emit(
                "action",
                serde_json::json!({"call_id":"in-doubt","tool":"exec"}),
            )
            .unwrap();
        let expected = recover_journal(&mut source).unwrap();
        let destination = root.path().join("native");
        crate::stage_legacy_session(source.events_path(), &destination).unwrap();
        let mut native = NativeJournal::open(destination.join("events.jsonl")).unwrap();
        assert_eq!(recover_native_journal(&mut native).unwrap(), expected);
        let mut events = native.events().to_vec();
        for event in &mut events {
            event.legacy = None;
        }
        std::fs::rename(
            source.events_path(),
            source.session_dir().join("source-backup.jsonl"),
        )
        .unwrap();
        assert_eq!(recover_native_events(&events).unwrap(), expected);
        assert_eq!(expected.disposition, RecoveryDisposition::Uncertain);
    }

    #[test]
    fn steering_claim_without_user_requires_operator_review() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "recovery-steering-claim").unwrap();
        journal
            .emit(
                "queue_added",
                serde_json::json!({"qid":"q1","text":"promote me","state":"queued"}),
            )
            .unwrap();
        journal
            .emit(
                "queue_updated",
                serde_json::json!({"qid":"q1","text":"promote me","state":"injecting","seam":"idle"}),
            )
            .unwrap();
        let summary = recover_journal(&mut journal).unwrap();
        // Idle session: the claim is session-wide, not turn-scoped.
        assert_eq!(summary.disposition, RecoveryDisposition::Idle);
        assert_eq!(summary.steering_facts.len(), 1);
        assert_eq!(
            summary.steering_facts[0].kind,
            crate::steering_ledger::ISSUE_CLAIM_WITHOUT_USER
        );
        assert_eq!(summary.steering_facts[0].qid, "q1");
        assert_eq!(summary.steering_facts[0].n, Some(1));
        assert!(summary.requires_operator_review());
        assert!(!summary.can_resume_without_repeating_effects());

        journal
            .emit(
                "queue_injected",
                serde_json::json!({"qid":"q1","text":"promote me","state":"promoted"}),
            )
            .unwrap();
        let resolved = recover_journal(&mut journal).unwrap();
        assert!(resolved.steering_facts.is_empty());
        assert!(!resolved.requires_operator_review());
    }

    #[test]
    fn delivered_steering_user_without_audit_needs_no_review() {
        let root = tempdir().unwrap();
        let mut journal = Journal::new(root.path(), "recovery-steering-user").unwrap();
        journal
            .emit(
                "queue_added",
                serde_json::json!({"qid":"q1","text":"steer","state":"queued"}),
            )
            .unwrap();
        journal
            .emit("turn_start", serde_json::json!({"turn_id":"t"}))
            .unwrap();
        journal
            .emit(
                "user",
                serde_json::json!({"text":"steer","turn_id":"t","steer":true,"steer_qid":"q1"}),
            )
            .unwrap();
        journal
            .emit(
                "turn_end",
                serde_json::json!({"reason":"done","turn_id":"t"}),
            )
            .unwrap();
        let summary = recover_journal(&mut journal).unwrap();
        assert!(summary.steering_facts.is_empty());
        assert!(!summary.requires_operator_review());
    }

    #[test]
    fn legacy_summary_json_without_steering_facts_still_deserializes() {
        let mut value = serde_json::to_value(recover_events(&[]).unwrap()).unwrap();
        value.as_object_mut().unwrap().remove("steering_facts");
        let summary: RecoverySummary = serde_json::from_value(value).unwrap();
        assert!(summary.steering_facts.is_empty());
    }
}

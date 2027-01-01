use super::model::{ToolCallEnvelope, ToolErrorKind, ToolResult, ToolStatus};
use crate::engine::recovery::RecoveryRecord;
use crate::journal::{Journal, JournalEvent};
use serde_json::json;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io;
use std::sync::{Arc, Mutex};

pub(super) const FILE_NOT_PUBLISHED: &str = "not_published";

#[derive(Clone)]
pub struct ReceiptLedger {
    journal: Arc<Mutex<Journal>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DurableCallState {
    NotSeen,
    Completed(ToolResult),
    InDoubt {
        action_id: String,
        tool: String,
        args_hash: String,
    },
}

/// Derive the stable identity of one attempted external operation.
///
/// Provider retries reuse a call id, so the attempt is deliberately part of the
/// identity. The transport may carry it as `_kepik_attempt`; missing attempts are
/// treated as the first attempt for backwards-compatible envelopes.
pub fn effect_id(call: &ToolCallEnvelope) -> String {
    let attempt = attempt(call);
    let canonical = serde_json::to_vec(&json!({
        "session_id": call.session_id,
        "turn_id": call.turn_start_event,
        "tool_call_id": call.call_id,
        "attempt": attempt,
    }))
    .expect("effect identity is serializable");
    let mut digest = Sha256::new();
    digest.update(canonical);
    format!("effect:sha256:{:x}", digest.finalize())
}

pub fn attempt(call: &ToolCallEnvelope) -> u64 {
    call.extra
        .get("_kepik_attempt")
        .or_else(|| call.extra.get("attempt"))
        .and_then(Value::as_u64)
        .filter(|attempt| *attempt > 0)
        .unwrap_or(1)
}

/// Whether this tool's effect is a reversible artifact mutation.
///
/// Only `write`/`edit` carry an exact-content precondition and an inverse
/// plan, so the replay/undo settlement rule is defined for them alone. An
/// `exec` effect is still tracked as an unresolved effect by the generic
/// action/result path in `engine::recovery`, which reports the stronger
/// `effect_in_flight` fact; widening this predicate would only add a weaker
/// duplicate fact for the same call.
///
/// Public because the daemon's `recover` boundary must apply the SAME set when
/// it refuses an acknowledgement that leaves an in-doubt mutation undecided.
pub fn is_workspace_mutation(tool: &str) -> bool {
    matches!(tool, "write" | "edit")
}

/// The operator's per-call decision for an in-doubt `write`/`edit`
/// (`docs/PHASE-B2-SETTLEMENT.md`). This is an attestation, never an
/// observation: nothing here claims the runtime saw the effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettlementDecision {
    /// The operator inspected the workspace and attests the mutation applied.
    Applied,
    /// The operator inspected the workspace and attests it did not apply; a
    /// retry is safe.
    NotApplied,
    /// The operator could not determine the outcome. This deliberately does
    /// NOT settle the effect in the recovery view; it replaces the synthesized
    /// warning with one durable, attributed "still unknown" row.
    Unknown,
}

impl SettlementDecision {
    /// The three accepted wire spellings. Any other value is a usage error the
    /// caller must refuse, never a default.
    pub fn from_wire(text: &str) -> Option<Self> {
        match text {
            "applied" => Some(Self::Applied),
            "not_applied" => Some(Self::NotApplied),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::NotApplied => "not_applied",
            Self::Unknown => "unknown",
        }
    }
}

/// The terminal `tool_result` row an operator attestation appends for an
/// in-doubt `write`/`edit`, linked to its original `action` row.
///
/// Pure: the caller journals the returned payload. `None` when the action row
/// cannot anchor a settlement (no sequence, call id, or workspace-mutation
/// tool), so the caller must refuse instead of fabricating a link. The row
/// copies the action's identity fields (`args_hash`, `effect_id`, `attempt`,
/// `turn_id`) when present so `settled_mutation` can verify the sequence, and
/// carries `settled_by: "operator"` so no reader can mistake it for an
/// observed outcome.
pub fn settlement_row(action: &JournalEvent, decision: SettlementDecision) -> Option<Value> {
    let call_id = action
        .get("call_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())?;
    let tool = receipt_tool(action).filter(|tool| is_workspace_mutation(tool))?;
    let action_id = format!("ev:{}", action.n()?);
    let (status, executed, error_kind, text) = match decision {
        SettlementDecision::Applied => (
            "succeeded",
            true,
            None,
            "operator attested by inspection that this write/edit was applied; \
             the runtime did not observe the outcome",
        ),
        SettlementDecision::NotApplied => (
            "rejected",
            false,
            None,
            "operator attested by inspection that this write/edit was not applied; \
             a retry is safe",
        ),
        SettlementDecision::Unknown => (
            "uncertain",
            false,
            Some("uncertain"),
            "operator could not determine whether this write/edit was applied; \
             verify the workspace state before retrying",
        ),
    };
    let mut row = serde_json::Map::new();
    row.insert(
        "protocol".into(),
        action
            .get("protocol")
            .cloned()
            .unwrap_or_else(|| json!("kepik.receipt.v1")),
    );
    row.insert("call_id".into(), json!(call_id));
    row.insert("tool".into(), json!(tool));
    row.insert("action_id".into(), json!(action_id));
    if let Some(turn_id) = action.get("turn_id").filter(|value| !value.is_null()) {
        row.insert("turn_id".into(), turn_id.clone());
    }
    for key in ["args_hash", "effect_id", "attempt"] {
        if let Some(value) = action.get(key).filter(|value| !value.is_null()) {
            row.insert(key.into(), value.clone());
        }
    }
    row.insert("status".into(), json!(status));
    row.insert("executed".into(), json!(executed));
    row.insert(
        "error_kind".into(),
        error_kind.map_or(Value::Null, |kind| json!(kind)),
    );
    row.insert("text".into(), json!(text));
    row.insert("settled_by".into(), json!("operator"));
    row.insert("settlement".into(), json!(decision.as_str()));
    row.insert(
        "meta".into(),
        json!({"settled_by": "operator", "settlement": decision.as_str()}),
    );
    Some(Value::Object(row))
}

pub(crate) fn receipt_tool(event: &impl RecoveryRecord) -> Option<&str> {
    ["tool", "name"]
        .into_iter()
        .filter_map(|key| event.get(key).and_then(Value::as_str))
        // Do not let a conflicting alias hide mutation evidence.
        .max_by_key(|tool| is_workspace_mutation(tool))
}

fn receipt_field<'a>(event: &'a impl RecoveryRecord, key: &str) -> Option<&'a Value> {
    event.get(key).filter(|value| !value.is_null())
}

fn field_agrees(event: &impl RecoveryRecord, key: &str, expected: &Value) -> bool {
    receipt_field(event, key).is_none_or(|value| value == expected)
        && event
            .get("meta")
            .and_then(|meta| meta.get(key))
            .filter(|value| !value.is_null())
            .is_none_or(|value| value == expected)
}

/// The shared settlement rule for write/edit. Row order AND durable sequence
/// must agree. The start repeats the action identity; the terminal must link
/// that exact action (its redundant identity fields must agree when present).
/// Explicit non-effects can settle without a start, but never imply success.
pub(crate) fn settled_mutation<'a, E: RecoveryRecord>(
    rows: &[&'a E],
    call_id: &str,
    tool: &str,
    expected: Option<(&str, &str, u64)>, // args hash, effect ID, attempt
    turn_id: Option<&str>,
) -> Option<&'a E> {
    linked_mutation_result(rows, call_id, tool, expected, turn_id, false)
}

/// A foreground command may have exited normally without establishing its
/// filesystem postcondition. Verify the complete receipt chain, retaining
/// the original uncertain verdict about the files. Never infer an exit
/// from the status string, text, or the end of the enclosing turn alone.
pub(crate) fn exited_exec<E: RecoveryRecord>(
    rows: &[&E],
    call_id: &str,
    turn_id: Option<&str>,
) -> bool {
    let [action, _, result] = rows else {
        return false;
    };
    if linked_mutation_result(rows, call_id, "exec", None, turn_id, true).is_none() {
        return false;
    }
    let Some(meta) = result.get("meta") else {
        return false;
    };
    let Some(code) = meta.get("exit_code").and_then(Value::as_i64) else {
        return false;
    };
    i32::try_from(code).is_ok()
        && result.get("exit_code") == meta.get("exit_code")
        && result.get("executed") == Some(&Value::Bool(true))
        && result.get("effect_id") == action.get("effect_id")
        && result.get("attempt") == action.get("attempt")
        && meta["postcondition"] == "unknown"
        && ["timed_out", "cancelled"]
            .iter()
            .all(|key| meta[*key] == false && result.get(key) == Some(&Value::Bool(false)))
        && meta
            .get("supervision_failed")
            .is_none_or(|value| value == false)
        && meta.get("cancelled_after_action").is_none()
        && meta.get("path_evidence").is_some_and(Value::is_array)
}

// A durable, explicitly uncertain result can be replayed verbatim to its
// original caller without settling the effect in the engine's recovery view.
fn linked_mutation_result<'a, E: RecoveryRecord>(
    rows: &[&'a E],
    call_id: &str,
    tool: &str,
    expected: Option<(&str, &str, u64)>,
    turn_id: Option<&str>,
    preserve_uncertainty: bool,
) -> Option<&'a E> {
    let (action, start, result) = match rows {
        [result] => (None, None, *result),
        [action, result] => (Some(*action), None, *result),
        [action, start, result] => (Some(*action), Some(*start), *result),
        _ => return None,
    };
    if call_id.is_empty()
        || result.kind() != Some("tool_result")
        || !rows.windows(2).all(|pair| pair[0].n() < pair[1].n())
        || !rows.iter().all(|row| {
            row.n().is_some()
                && row.get("call_id").and_then(Value::as_str) == Some(call_id)
                && receipt_tool(*row) == Some(tool)
                && ["tool", "name"].into_iter().all(|key| {
                    receipt_field(*row, key).is_none_or(|value| value.as_str() == Some(tool))
                })
                && turn_id.is_none_or(|id| field_agrees(*row, "turn_id", &json!(id)))
        })
    {
        return None;
    }
    let executed = result.get("executed")?.as_bool()?;
    let status = result.get("status")?.as_str()?;
    let error_kind = result.get("error_kind").and_then(Value::as_str);
    let explicit_uncertainty = status == "uncertain" && error_kind == Some("uncertain");
    if error_kind == Some("uncertain") && !(preserve_uncertainty && explicit_uncertainty) {
        return None;
    }
    let no_effect = matches!(
        status,
        "denied" | "rejected" | "not_started" | "aborted" | "not_executed" | "dry_run"
    );
    let action_id = action
        .and_then(|row| row.n())
        .map(|n| json!(format!("ev:{n}")));
    if let Some(action) = action {
        if action.kind() != Some("action")
            || !field_agrees(action, "executed", &json!(false))
            || !field_agrees(result, "action_id", action_id.as_ref()?)
        {
            return None;
        }
    } else if receipt_field(result, "action_id").is_some()
        || result
            .get("meta")
            .and_then(|meta| meta.get("action_id"))
            .is_some_and(|id| !id.is_null())
    {
        return None;
    }

    for (key, explicit) in [
        ("args_hash", expected.map(|(hash, _, _)| json!(hash))),
        ("effect_id", expected.map(|(_, id, _)| json!(id))),
        ("attempt", expected.map(|(_, _, attempt)| json!(attempt))),
    ] {
        let recorded = action.and_then(|row| receipt_field(row, key));
        if key == "args_hash"
            && action.is_some()
            && explicit.is_some()
            && recorded != explicit.as_ref()
        {
            return None;
        }
        let identity = explicit.as_ref().or(recorded);
        if let Some(value) = identity {
            if !rows.iter().all(|row| field_agrees(*row, key, value)) {
                return None;
            }
        }
        if let Some(start) = start {
            let recorded = recorded?;
            let valid = if key == "attempt" {
                recorded.as_u64().is_some_and(|value| value > 0)
            } else {
                recorded.as_str().is_some_and(|value| !value.is_empty())
            };
            if !valid || receipt_field(start, key) != Some(recorded) {
                return None;
            }
        }
    }

    if let Some(start) = start {
        if start.kind() != Some("effect_started")
            || start.get("executed").and_then(Value::as_bool) != Some(true)
            || start.get("action_id") != action_id.as_ref()
            || !field_agrees(start, "action_id", action_id.as_ref()?)
            || result.get("action_id") != action_id.as_ref()
        {
            return None;
        }
        // Argument validation inside the executor may reject after the fence
        // without mutating. Approval denials/timeouts, in contrast, precede it.
        // A filesystem failure can occur after publication (e.g. directory
        // sync fails); a generic `failed` receipt cannot prove non-mutation.
        let publication = result
            .get("meta")
            .and_then(|meta| meta.get("file_publication"));
        let settled = match (executed, status, publication) {
            (true, "succeeded", None) | (false, "rejected", None) => true,
            (true, "uncertain", None) => preserve_uncertainty && explicit_uncertainty,
            (false, "failed", Some(witness)) => {
                witness.as_str() == Some(FILE_NOT_PUBLISHED) && error_kind == Some("constraint")
            }
            _ => false,
        };
        settled.then_some(result)
    } else if !executed && no_effect {
        match action {
            Some(action)
                if expected.is_some()
                    || action.get("protocol").and_then(Value::as_str)
                        == Some("kepik.receipt.v1")
                    || receipt_field(action, "effect_id").is_some() =>
            {
                (result.get("action_id") == action_id.as_ref()).then_some(result)
            }
            None if expected.is_some() => {
                let hash = expected?.0;
                let result_hash = receipt_field(result, "args_hash")
                    .or_else(|| result.get("meta").and_then(|meta| meta.get("args_hash")));
                (result_hash.and_then(Value::as_str) == Some(hash)).then_some(result)
            }
            _ => Some(result),
        }
    } else {
        None
    }
}

fn journal_result(event: &JournalEvent, call: &ToolCallEnvelope) -> ToolResult {
    ToolResult {
        protocol: event
            .get("protocol")
            .and_then(Value::as_str)
            .unwrap_or("kepik.tool-result.v1")
            .into(),
        call_id: call.call_id.clone(),
        name: event
            .get("tool")
            .and_then(Value::as_str)
            .unwrap_or(&call.tool)
            .into(),
        status: event
            .get("status")
            .cloned()
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or(ToolStatus::Uncertain),
        executed: event
            .get("executed")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        text: event
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .into(),
        receipt_id: event.n().map(|n| format!("ev:{n}")),
        error_kind: event
            .get("error_kind")
            .cloned()
            .and_then(|value| serde_json::from_value(value).ok()),
        meta: event.get("meta").cloned().unwrap_or(Value::Null),
    }
}

impl ReceiptLedger {
    pub fn new(journal: Arc<Mutex<Journal>>) -> Self {
        Self { journal }
    }

    pub fn recover_call(&self, call: &ToolCallEnvelope) -> io::Result<DurableCallState> {
        let fingerprint = call.fingerprint();
        let expected_effect_id = effect_id(call);
        let mut journal = self.journal.lock().expect("journal lock poisoned");
        journal.refresh_for_receipt()?;
        let events = journal.events();
        if is_workspace_mutation(&call.tool) {
            let call_rows = |event: &&JournalEvent| {
                event.get("call_id").and_then(Value::as_str) == Some(call.call_id.as_str())
                    || event.get("effect_id").and_then(Value::as_str)
                        == Some(expected_effect_id.as_str())
                    || event
                        .get("meta")
                        .and_then(|meta| meta.get("effect_id"))
                        .and_then(Value::as_str)
                        == Some(expected_effect_id.as_str())
            };
            let action_id = events
                .iter()
                .filter(call_rows)
                .find(|row| row.kind() == Some("action"))
                .and_then(|row| row.n())
                .map(|n| format!("ev:{n}"));
            let rows: Vec<_> = events
                .iter()
                .filter(|row| {
                    matches!(
                        row.kind(),
                        Some("action" | "effect_started" | "tool_result")
                    ) && (call_rows(row)
                        || action_id.as_deref().is_some_and(|id| {
                            row.get("action_id").and_then(Value::as_str) == Some(id)
                        }))
                })
                .collect();
            // Only the candidate receipt needs to outlive the borrowed prefix.
            // The recovery log takes the same mutex to resolve its directory.
            let unseen = rows.is_empty();
            let completed = linked_mutation_result(
                &rows,
                &call.call_id,
                &call.tool,
                Some((&fingerprint, &expected_effect_id, attempt(call))),
                None,
                true,
            )
            .map(|event| journal_result(event, call));
            drop(journal);
            let spool_evidence = self.recovery_records()?.iter().any(|record| {
                record.get("call_id").and_then(Value::as_str) == Some(call.call_id.as_str())
                    || record.get("effect_id").and_then(Value::as_str)
                        == Some(expected_effect_id.as_str())
            });
            // The emergency spool is evidence against retrying, not a
            // sequenced terminal receipt or proof of a mutation's outcome.
            if !spool_evidence {
                if unseen {
                    return Ok(DurableCallState::NotSeen);
                }
                if let Some(result) = completed {
                    return Ok(DurableCallState::Completed(result));
                }
            }
            return Ok(DurableCallState::InDoubt {
                action_id: action_id.unwrap_or_else(|| "ev:unknown".into()),
                tool: call.tool.clone(),
                args_hash: fingerprint,
            });
        }
        let mut action: Option<(String, String)> = None;
        let mut completed = None;
        let mut started = false;
        for event in events {
            let Some(call_id) = event.get("call_id").and_then(serde_json::Value::as_str) else {
                continue;
            };
            if call_id != call.call_id {
                continue;
            }
            match event.kind() {
                Some("effect_started") => {
                    if event.get("effect_id").and_then(Value::as_str)
                        != Some(expected_effect_id.as_str())
                        || started
                    {
                        return Ok(DurableCallState::InDoubt {
                            action_id: action
                                .as_ref()
                                .map(|(id, _)| id.clone())
                                .unwrap_or_else(|| "ev:unknown".into()),
                            tool: call.tool.clone(),
                            args_hash: fingerprint.clone(),
                        });
                    }
                    started = true;
                }
                Some("action") => {
                    let args_hash = event
                        .get("args_hash")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default();
                    let tool = event
                        .get("tool")
                        .or_else(|| event.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("unknown");
                    if args_hash != fingerprint || tool != call.tool || action.is_some() {
                        return Ok(DurableCallState::InDoubt {
                            action_id: event
                                .n()
                                .map(|n| format!("ev:{n}"))
                                .unwrap_or_else(|| "ev:unknown".into()),
                            tool: event
                                .get("tool")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or("unknown")
                                .into(),
                            args_hash: args_hash.into(),
                        });
                    }
                    let action_id = event
                        .n()
                        .map(|n| format!("ev:{n}"))
                        .unwrap_or_else(|| "ev:unknown".into());
                    action = Some((action_id, args_hash.into()));
                    // A result before the action cannot settle this action.
                    completed = None;
                }
                Some("tool_result") => {
                    let tool = event
                        .get("tool")
                        .or_else(|| event.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("unknown");
                    let linked_action = event.get("action_id").and_then(Value::as_str);
                    let result_hash = event
                        .get("args_hash")
                        .or_else(|| event.get("meta").and_then(|meta| meta.get("args_hash")))
                        .and_then(Value::as_str);
                    let executed = event
                        .get("executed")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let event_effect_id = event.get("effect_id").and_then(Value::as_str);
                    let identity_matches = tool == call.tool
                        && event_effect_id.is_none_or(|value| value == expected_effect_id.as_str())
                        && match &action {
                            Some((action_id, _)) => linked_action == Some(action_id.as_str()),
                            None => !executed && result_hash == Some(fingerprint.as_str()),
                        };
                    if !identity_matches || completed.is_some() {
                        return Ok(DurableCallState::InDoubt {
                            action_id: action
                                .as_ref()
                                .map(|(id, _)| id.clone())
                                .unwrap_or_else(|| format!("ev:{}", event.n().unwrap_or_default())),
                            tool: tool.into(),
                            args_hash: result_hash.unwrap_or_default().into(),
                        });
                    }
                    completed = Some(journal_result(event, call));
                }
                _ => {}
            }
        }
        drop(journal);
        if let Some(result) = completed {
            return Ok(DurableCallState::Completed(result));
        }
        // Preserve the historical spool fallback for tools outside the
        // write/edit settlement contract.
        if let Some(result) = self.recovery_result(call)? {
            return Ok(DurableCallState::Completed(result));
        }
        if let Some((action_id, args_hash)) = action {
            return Ok(DurableCallState::InDoubt {
                action_id,
                tool: call.tool.clone(),
                args_hash,
            });
        }
        // An effect-start boundary without a terminal receipt is the strongest
        // uncertainty signal; it must never read as "not seen" and be retried.
        if started {
            return Ok(DurableCallState::InDoubt {
                action_id: format!("{expected_effect_id}:started"),
                tool: call.tool.clone(),
                args_hash: fingerprint,
            });
        }
        Ok(DurableCallState::NotSeen)
    }

    pub fn action(&self, call: &ToolCallEnvelope, policy: &str) -> io::Result<String> {
        let event = self.journal.lock().expect("journal lock poisoned").emit(
            "action",
            json!({
                "protocol": "kepik.receipt.v1",
                "call_id": call.call_id,
                "tool": call.tool,
                "args_hash": call.fingerprint(),
                "effect_id": effect_id(call),
                "attempt": attempt(call),
                "arguments": call.arguments.clone(),
                "policy": policy,
                "outcome": "attempted",
                "executed": false,
            }),
        )?;
        Ok(format!("ev:{}", event.n().unwrap_or_default()))
    }

    /// Durable boundary immediately before any external work. Callers must not
    /// spawn, rename, or dispatch after an action and before this row.
    pub fn effect_started(&self, call: &ToolCallEnvelope, action_id: &str) -> io::Result<String> {
        let event = self.journal.lock().expect("journal lock poisoned").emit(
            "effect_started",
            json!({
                "protocol": "kepik.receipt.v1",
                "call_id": call.call_id,
                "tool": call.tool,
                "args_hash": call.fingerprint(),
                "effect_id": effect_id(call),
                "attempt": attempt(call),
                "action_id": action_id,
                "outcome": "started",
                "executed": true,
            }),
        )?;
        Ok(format!("ev:{}", event.n().unwrap_or_default()))
    }

    pub fn result(&self, result: &ToolResult, action_id: &str) -> io::Result<String> {
        self.write_result(result, Some(action_id))
    }

    /// Terminal receipt for an attempted call that produced no external
    /// effect: refused, denied, cancelled-before-start, sibling-aborted,
    /// approval-orphaned. Writes the action row first, then the result, so the
    /// durable record always carries an explicit non-effect outcome.
    pub fn non_effect_receipt(
        &self,
        call: &ToolCallEnvelope,
        result: &ToolResult,
        outcome: &str,
    ) -> io::Result<String> {
        let action_id = self.action(call, outcome)?;
        self.write_result(result, Some(&action_id))
    }

    /// Legacy actionless result row. The runtime never uses this for attempted
    /// calls; it is retained for receipt-settlement fixtures that prove an
    /// executed result without an action cannot settle a call.
    pub fn result_without_action(&self, result: &ToolResult) -> io::Result<String> {
        self.write_result(result, None)
    }

    fn write_result(&self, result: &ToolResult, action_id: Option<&str>) -> io::Result<String> {
        // F.3: emit text/meta VERBATIM. The serving policy already ran on the
        // result (host or engine); the journal boundary is the ONLY durable
        // scrub (tool_result.text spans-only exemption; meta full). Pre-scrubbing
        // here would defeat the file-truth exemption and double-apply policy.
        let event = self.journal.lock().expect("journal lock poisoned").emit(
            "tool_result",
            json!({
                "protocol": result.protocol,
                "call_id": result.call_id,
                "tool": result.name,
                "status": result.status,
                "executed": result.executed,
                "text": result.text.clone(),
                "error_kind": result.error_kind,
                "meta": result.meta.clone(),
                "action_id": action_id,
                "effect_id": result
                    .meta
                    .get("effect_id")
                    .and_then(Value::as_str),
                "attempt": result.meta.get("attempt").and_then(Value::as_u64),
                "exit_code": result.meta.get("exit_code").cloned().unwrap_or(Value::Null),
                "timed_out": result.meta.get("timed_out").and_then(Value::as_bool).unwrap_or(false),
                "cancelled": result.meta.get("cancelled").and_then(Value::as_bool).unwrap_or(false),
                "output_truncated": result.meta.get("output_truncated").and_then(Value::as_bool).unwrap_or(false),
            }),
        )?;
        Ok(format!("ev:{}", event.n().unwrap_or_default()))
    }

    /// Durably record a terminal receipt after the normal write path failed.
    ///
    /// The journal is the primary receipt. When it cannot be written, this
    /// local recovery row prevents treating the call as "never seen". For
    /// write/edit it never substitutes for a sequenced terminal receipt.
    pub fn emergency_recovery(
        &self,
        call: &ToolCallEnvelope,
        result: &ToolResult,
        action_id: Option<&str>,
        failure: &io::Error,
    ) -> io::Result<String> {
        let session_dir = {
            let journal = self.journal.lock().expect("journal lock poisoned");
            journal.session_dir().to_path_buf()
        };
        let mut fields = serde_json::Map::new();
        fields.insert("call_id".into(), Value::String(call.call_id.clone()));
        fields.insert("tool".into(), Value::String(call.tool.clone()));
        fields.insert("args_hash".into(), Value::String(call.fingerprint()));
        fields.insert("effect_id".into(), Value::String(effect_id(call)));
        fields.insert("attempt".into(), Value::from(attempt(call)));
        fields.insert(
            "action_id".into(),
            action_id.map_or(Value::Null, |id| Value::String(id.into())),
        );
        fields.insert(
            "status".into(),
            serde_json::to_value(result.status).map_err(io::Error::other)?,
        );
        fields.insert("executed".into(), Value::Bool(result.executed));
        fields.insert("outcome".into(), Value::String("uncertain".into()));
        fields.insert("journal_error".into(), Value::String(failure.to_string()));
        crate::storage::redaction::redact_event_fields("tool_result_recovery", &mut fields);
        let encoded = serde_json::to_vec(&Value::Object(fields)).map_err(io::Error::other)?;
        let path = session_dir.join("tool-receipt-recovery.jsonl");
        let mut record = encoded;
        record.push(b'\n');
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        use std::io::Write as _;
        file.write_all(&record)?;
        file.sync_all()?;
        Ok(path.to_string_lossy().into_owned())
    }

    fn recovery_result(&self, call: &ToolCallEnvelope) -> io::Result<Option<ToolResult>> {
        let fingerprint = call.fingerprint();
        let expected_effect_id = effect_id(call);
        for record in self.recovery_records()? {
            if record.get("call_id").and_then(Value::as_str) != Some(call.call_id.as_str())
                || record.get("args_hash").and_then(Value::as_str) != Some(fingerprint.as_str())
                || record.get("effect_id").and_then(Value::as_str)
                    != Some(expected_effect_id.as_str())
            {
                continue;
            }
            let status = record
                .get("status")
                .cloned()
                .and_then(|value| serde_json::from_value::<ToolStatus>(value).ok())
                .unwrap_or(ToolStatus::Uncertain);
            return Ok(Some(ToolResult {
                protocol: "kepik.tool-result.v1".into(),
                call_id: call.call_id.clone(),
                name: call.tool.clone(),
                status,
                executed: record
                    .get("executed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                text: "terminal receipt was recovered from the local recovery log; the journal row is missing".into(),
                receipt_id: record.get("action_id").and_then(Value::as_str).map(str::to_owned),
                error_kind: Some(ToolErrorKind::Uncertain),
                meta: json!({
                    "recovery_required": true,
                    "receipt_recovery": true,
                    "effect_id": effect_id(call),
                }),
            }));
        }
        Ok(None)
    }

    pub fn recovery_records(&self) -> io::Result<Vec<Value>> {
        let path = {
            let journal = self.journal.lock().expect("journal lock poisoned");
            journal.session_dir().join("tool-receipt-recovery.jsonl")
        };
        if !path.exists() {
            return Ok(Vec::new());
        }
        let text = std::fs::read_to_string(&path)?;
        Ok(text
            .lines()
            .filter_map(|line| serde_json::from_str(line.trim()).ok())
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::model::{ToolErrorKind, ToolStatus};
    use tempfile::tempdir;

    fn envelope(call_id: &str, tool: &str, arguments: Value) -> ToolCallEnvelope {
        ToolCallEnvelope {
            protocol: "kepik.tool.v1".into(),
            call_id: call_id.into(),
            session_id: "session".into(),
            tool: tool.into(),
            arguments,
            turn_start_event: None,
            deadline_ms: None,
            parent_call_id: None,
            extra: serde_json::Map::new(),
        }
    }

    fn ledger() -> (ReceiptLedger, Arc<Mutex<Journal>>, tempfile::TempDir) {
        let dir = tempdir().unwrap();
        let journal = Arc::new(Mutex::new(Journal::new(dir.path(), "session").unwrap()));
        (ReceiptLedger::new(journal.clone()), journal, dir)
    }

    #[test]
    fn receipt_recovery_keeps_legacy_status_and_duplicate_evidence() {
        let (ledger, _journal, dir) = ledger();
        let call = envelope("read-1", "read", json!({"path":"a.txt"}));
        let action = ledger.action(&call, "allow").unwrap();
        assert!(matches!(
            ledger.recover_call(&call).unwrap(),
            DurableCallState::InDoubt { .. }
        ));
        let mut writer = Journal::open_existing(dir.path(), "session").unwrap();
        let legacy = json!({
            "call_id":call.call_id, "name":"read", "action_id":action,
            "executed":true, "status":{"invalid":true}, "text":"partial"
        });
        writer.emit("tool_result", legacy.clone()).unwrap();
        assert!(matches!(
            ledger.recover_call(&call).unwrap(),
            DurableCallState::Completed(result)
                if result.status == ToolStatus::Uncertain && result.text == "partial"
        ));
        writer.emit("tool_result", legacy).unwrap();
        assert!(matches!(
            ledger.recover_call(&call).unwrap(),
            DurableCallState::InDoubt { .. }
        ));
    }

    #[test]
    fn mutation_recovery_checks_spool_even_after_a_complete_receipt() {
        let (ledger, _journal, _dir) = ledger();
        let call = envelope("edit-1", "edit", json!({"path":"a.txt"}));
        let action = ledger.action(&call, "allow").unwrap();
        ledger.effect_started(&call, &action).unwrap();
        let result = ToolResult::new(&call, ToolStatus::Succeeded, true, "edited".into());
        ledger.result(&result, &action).unwrap();
        assert!(matches!(
            ledger.recover_call(&call).unwrap(),
            DurableCallState::Completed(result) if result.status == ToolStatus::Succeeded
        ));
        ledger
            .emergency_recovery(&call, &result, Some(&action), &io::Error::other("missing"))
            .unwrap();
        assert!(matches!(
            ledger.recover_call(&call).unwrap(),
            DurableCallState::InDoubt { action_id, .. } if action_id == action
        ));
    }

    #[test]
    fn effect_started_without_terminal_result_is_in_doubt() {
        let (ledger, journal, _dir) = ledger();
        let call = envelope("call-effect", "write", json!({"path": "a.txt"}));
        let action_id = ledger.action(&call, "allow").unwrap();
        ledger.effect_started(&call, &action_id).unwrap();
        assert!(matches!(
            ledger.recover_call(&call).unwrap(),
            DurableCallState::InDoubt { .. }
        ));
        assert!(journal
            .lock()
            .unwrap()
            .read_all()
            .unwrap()
            .iter()
            .any(|event| event.kind() == Some("effect_started")));
    }

    #[test]
    fn mutation_replay_requires_one_ordered_matching_start_and_terminal() {
        for (case, tool) in [
            ("valid", "write"),
            ("valid", "edit"),
            ("missing start", "write"),
            ("early start", "edit"),
            ("late start", "write"),
            ("wrong start link", "write"),
            ("wrong action attempt", "edit"),
            ("wrong terminal hash", "edit"),
            ("duplicate terminal", "write"),
            ("uncertain terminal", "write"),
            ("mutation failed", "edit"),
            ("verified pre-publication failure", "write"),
            ("unmarked pre-publication failure", "edit"),
            ("contradictory publication witness", "edit"),
            ("success without execution", "edit"),
        ] {
            let (ledger, _journal, _dir) = ledger();
            let call = envelope("call-mutation", tool, json!({"path": "a.txt"}));
            if case == "early start" {
                ledger.effect_started(&call, "ev:1").unwrap();
            }
            let mut action_call = call.clone();
            if case == "wrong action attempt" {
                action_call.extra.insert("attempt".into(), json!(2));
            }
            let action_id = ledger.action(&action_call, "allow_after_approval").unwrap();
            match case {
                "early start" | "missing start" | "late start" => {}
                "wrong start link" => {
                    ledger.effect_started(&call, "ev:999").unwrap();
                }
                _ => {
                    ledger.effect_started(&call, &action_id).unwrap();
                }
            }
            let status = match case {
                "uncertain terminal" => ToolStatus::Uncertain,
                "mutation failed"
                | "verified pre-publication failure"
                | "unmarked pre-publication failure" => ToolStatus::Failed,
                _ => ToolStatus::Succeeded,
            };
            let mut result = ToolResult::new(
                &call,
                status,
                !matches!(
                    case,
                    "success without execution"
                        | "verified pre-publication failure"
                        | "unmarked pre-publication failure"
                ),
                "synthetic outcome".into(),
            );
            result.meta = json!({"effect_id": effect_id(&call), "attempt": attempt(&call)});
            if matches!(
                case,
                "verified pre-publication failure" | "contradictory publication witness"
            ) {
                result.meta["file_publication"] = json!(FILE_NOT_PUBLISHED);
                result.error_kind = Some(ToolErrorKind::Constraint);
            }
            if case == "wrong terminal hash" {
                result.meta["args_hash"] = json!("sha256:other");
            }
            ledger.result(&result, &action_id).unwrap();
            if case == "late start" {
                ledger.effect_started(&call, &action_id).unwrap();
            }
            if case == "duplicate terminal" {
                ledger.result(&result, &action_id).unwrap();
            }
            let recovered = ledger.recover_call(&call).unwrap();
            if case == "valid" {
                assert!(matches!(
                    recovered,
                    DurableCallState::Completed(result)
                        if result.status == ToolStatus::Succeeded && result.executed
                ));
            } else if case == "verified pre-publication failure" {
                assert!(matches!(
                    recovered,
                    DurableCallState::Completed(result)
                        if result.status == ToolStatus::Failed && !result.executed
                ));
            } else {
                assert!(
                    matches!(recovered, DurableCallState::InDoubt { .. }),
                    "{case}"
                );
            }
        }
    }

    #[test]
    fn mutation_approval_timeout_replays_as_a_denial_not_an_execution() {
        let (ledger, _journal, _dir) = ledger();
        let call = envelope("call-timeout", "write", json!({"path": "a.txt"}));
        let text = "denied by timeout: the approval deadline expired; no effect was executed";
        let mut result = ToolResult::new(&call, ToolStatus::Denied, false, text.into());
        result.meta = json!({
            "args_hash": call.fingerprint(),
            "effect_id": effect_id(&call),
            "attempt": attempt(&call),
            "outcome": "approval_timeout",
        });
        ledger
            .non_effect_receipt(&call, &result, "approval_timeout")
            .unwrap();
        assert!(matches!(
            ledger.recover_call(&call).unwrap(),
            DurableCallState::Completed(result)
                if result.status == ToolStatus::Denied && !result.executed
                    && result.text == text && result.meta["outcome"] == "approval_timeout"
        ));
    }

    #[test]
    fn attempt_is_part_of_the_effect_identity() {
        let first = envelope("call-attempt", "write", json!({"path": "a.txt"}));
        let mut second = first.clone();
        second
            .extra
            .insert("_kepik_attempt".into(), Value::from(2u64));
        assert_eq!(attempt(&first), 1);
        assert_eq!(attempt(&second), 2);
        assert_ne!(effect_id(&first), effect_id(&second));
        // The provider retried the same call with the same arguments; the
        // attempt distinguishes two effects without changing the fingerprint.
        assert_eq!(first.fingerprint(), second.fingerprint());
    }

    #[test]
    fn non_effect_receipt_writes_action_before_result() {
        let (ledger, journal, _dir) = ledger();
        let call = envelope("call-refused", "exec", json!({"cmd": "false"}));
        let result = ToolResult::rejected(&call, ToolErrorKind::Permission, "refused");
        ledger
            .non_effect_receipt(&call, &result, "refused")
            .unwrap();
        let events = journal.lock().unwrap().read_all().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind(), Some("action"));
        assert_eq!(events[0].get("outcome"), Some(&json!("attempted")));
        assert_eq!(events[1].kind(), Some("tool_result"));
        assert_eq!(events[1].get("executed"), Some(&json!(false)));
        assert_eq!(
            events[1].get("action_id").and_then(Value::as_str),
            events[0].n().map(|n| format!("ev:{n}")).as_deref()
        );
        assert!(matches!(
            ledger.recover_call(&call).unwrap(),
            DurableCallState::Completed(result) if result.status == ToolStatus::Rejected
        ));
    }

    #[test]
    fn emergency_recovery_row_is_matched_by_call_hash_and_effect_identity() {
        let (ledger, _journal, _dir) = ledger();
        let call = envelope("call-recovery", "write", json!({"path": "a.txt"}));
        let action_id = ledger.action(&call, "allow").unwrap();
        ledger.effect_started(&call, &action_id).unwrap();
        // The spool cannot prove when (or whether) the mutation completed.
        let result = ToolResult::new(&call, ToolStatus::Succeeded, true, "wrote a.txt".into());
        let failure = io::Error::other("journal unavailable");
        ledger
            .emergency_recovery(&call, &result, Some(&action_id), &failure)
            .unwrap();
        let records = ledger.recovery_records().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0].get("effect_id").and_then(Value::as_str),
            Some(effect_id(&call).as_str())
        );
        assert!(matches!(
            ledger.recover_call(&call).unwrap(),
            DurableCallState::InDoubt { .. }
        ));
        let mut different_attempt = call.clone();
        different_attempt
            .extra
            .insert("_kepik_attempt".into(), Value::from(2u64));
        let mut changed = call.clone();
        changed.arguments = json!({"path": "b.txt"});
        // A different effect identity cannot borrow this terminal receipt.
        for other in [different_attempt, changed] {
            assert!(!matches!(
                ledger.recover_call(&other).unwrap(),
                DurableCallState::Completed(_)
            ));
        }
    }

    #[test]
    fn mutation_spool_without_journal_rows_never_confirms_or_retries() {
        let (ledger, _journal, _dir) = ledger();
        let call = envelope("call-spool", "edit", json!({"path": "a.txt"}));
        assert_eq!(
            ledger.recover_call(&call).unwrap(),
            DurableCallState::NotSeen
        );
        let result = ToolResult::new(&call, ToolStatus::Succeeded, true, "synthetic".into());
        ledger
            .emergency_recovery(&call, &result, Some("ev:7"), &io::Error::other("missing"))
            .unwrap();
        assert!(matches!(
            ledger.recover_call(&call).unwrap(),
            DurableCallState::InDoubt { .. }
        ));
    }

    #[test]
    fn a_recovery_row_alone_settles_a_missing_journal_terminal() {
        let dir = tempdir().unwrap();
        let journal = Arc::new(Mutex::new(Journal::new(dir.path(), "session").unwrap()));
        let session_dir = journal.lock().unwrap().session_dir().to_path_buf();
        let call = envelope("call-spool", "read", json!({"path": "a.txt"}));
        let record = json!({
            "call_id": call.call_id,
            "tool": call.tool,
            "args_hash": call.fingerprint(),
            "effect_id": effect_id(&call),
            "attempt": 1,
            "action_id": "ev:7",
            "status": "succeeded",
            "executed": true,
            "outcome": "uncertain",
        });
        std::fs::create_dir_all(&session_dir).unwrap();
        std::fs::write(
            session_dir.join("tool-receipt-recovery.jsonl"),
            format!("{}\n", serde_json::to_string(&record).unwrap()),
        )
        .unwrap();
        let ledger = ReceiptLedger::new(journal);
        match ledger.recover_call(&call).unwrap() {
            DurableCallState::Completed(result) => {
                assert_eq!(result.status, ToolStatus::Succeeded);
                assert_eq!(result.meta["receipt_recovery"], true);
            }
            other => panic!("expected recovered terminal, got {other:?}"),
        }
    }

    #[test]
    fn action_precedes_exactly_one_result() {
        let dir = tempdir().unwrap();
        let journal = Arc::new(Mutex::new(Journal::new(dir.path(), "session").unwrap()));
        let ledger = ReceiptLedger::new(journal.clone());
        let call = ToolCallEnvelope {
            protocol: "kepik.tool.v1".into(),
            call_id: "call-1".into(),
            session_id: "session".into(),
            tool: "read".into(),
            arguments: json!({"path": "a.txt"}),
            turn_start_event: None,
            deadline_ms: None,
            parent_call_id: None,
            extra: serde_json::Map::new(),
        };
        let action_id = ledger.action(&call, "allow").unwrap();
        let mut result = ToolResult::new(&call, ToolStatus::Succeeded, true, "ok".into());
        result.error_kind = Some(ToolErrorKind::Unknown);
        let result_id = ledger.result(&result, &action_id).unwrap();
        assert_ne!(action_id, result_id);
        let events = journal.lock().unwrap().read_all().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind(), Some("action"));
        assert_eq!(events[1].kind(), Some("tool_result"));
        assert_eq!(
            events[1].get("action_id").unwrap().as_str(),
            Some(action_id.as_str())
        );
        assert!(matches!(
            ledger.recover_call(&call).unwrap(),
            DurableCallState::Completed(_)
        ));
    }

    #[test]
    fn receipts_scrub_argument_values_but_keep_tool_result_file_truth() {
        // F.3 (oracle): the journal boundary owns redaction. Action arguments
        // get the full values-not-keys scrub (oracle marker, key KEPT); a
        // tool_result's text keeps file/output truth (pattern secrets survive
        // with the knob off). Short tokens below the oracle minimums are kept
        // verbatim — there is no key-name policy anywhere in the oracle.
        let dir = tempdir().unwrap();
        let journal = Arc::new(Mutex::new(Journal::new(dir.path(), "session").unwrap()));
        let ledger = ReceiptLedger::new(journal.clone());
        let call = ToolCallEnvelope {
            protocol: "kepik.tool.v1".into(),
            call_id: "call-secret".into(),
            session_id: "session".into(),
            tool: "read".into(),
            arguments: json!({
                "path": "a.txt",
                "api_key": "sk-abcdefghijklmnop1234",
                "short": "sk-very-secret"
            }),
            turn_start_event: None,
            deadline_ms: None,
            parent_call_id: None,
            extra: serde_json::Map::new(),
        };
        let action_id = ledger.action(&call, "allow").unwrap();
        let result = ToolResult::new(
            &call,
            ToolStatus::Succeeded,
            true,
            "Bearer abcdefghijklmnopqrstuvwx sk-abcdefghijklmnop1234".into(),
        );
        ledger.result(&result, &action_id).unwrap();
        let events = journal.lock().unwrap().read_all().unwrap();
        let arguments = events[0].get("arguments").unwrap();
        assert_eq!(arguments["api_key"], "[redacted-by-kepik]");
        assert_eq!(arguments["short"], "sk-very-secret");
        assert_eq!(arguments["path"], "a.txt");
        // The file-truth exemption is knob-dependent; tolerate a concurrent
        // knob-on test (the knob-on path is pinned by the serving battery).
        if !crate::storage::redaction::tool_text_redaction_enabled() {
            let text = events[1].get("text").unwrap().as_str().unwrap();
            assert!(text.contains("Bearer abcdefghijklmnopqrstuvwx"));
            assert!(text.contains("sk-abcdefghijklmnop1234"));
        }
    }

    #[test]
    fn operator_settlement_links_the_action_and_ends_the_dangling_call() {
        use crate::engine::resume::dangling_actions;

        for (decision, settles, status, executed) in [
            (SettlementDecision::Applied, true, "succeeded", true),
            (SettlementDecision::NotApplied, true, "rejected", false),
            (SettlementDecision::Unknown, false, "uncertain", false),
        ] {
            let (ledger, journal, _dir) = ledger();
            let call = envelope("call-settled", "write", json!({"path": "a.txt"}));
            let action_id = ledger.action(&call, "allow_after_approval").unwrap();
            ledger.effect_started(&call, &action_id).unwrap();
            let events = journal.lock().unwrap().read_all().unwrap();
            let action = events
                .iter()
                .find(|event| event.kind() == Some("action"))
                .expect("action row");
            let row = settlement_row(action, decision).expect("anchored settlement row");
            assert_eq!(row["settled_by"], json!("operator"), "{decision:?}");
            assert_eq!(row["action_id"], json!(action_id), "{decision:?}");
            assert_eq!(row["status"], json!(status), "{decision:?}");
            assert_eq!(row["executed"], json!(executed), "{decision:?}");
            assert_eq!(
                row["turn_id"],
                action.get("turn_id").cloned().unwrap_or(Value::Null),
                "the row copies the dangling action's turn"
            );
            journal.lock().unwrap().emit("tool_result", row).unwrap();

            let events = journal.lock().unwrap().read_all().unwrap();
            assert!(
                dangling_actions(&events).is_empty(),
                "{decision:?}: a later durable terminal must close the dangling call"
            );
            let rows: Vec<&JournalEvent> = events
                .iter()
                .filter(|event| {
                    event.get("call_id").and_then(Value::as_str) == Some("call-settled")
                })
                .collect();
            let settled = settled_mutation(&rows, "call-settled", "write", None, None);
            assert_eq!(settled.is_some(), settles, "{decision:?}");
            if decision == SettlementDecision::Unknown {
                // An operator's "still unknown" is a durable decision, not a
                // settlement: the effect stays in doubt for recovery.
                assert!(matches!(
                    ledger.recover_call(&call).unwrap(),
                    DurableCallState::InDoubt { .. }
                ));
            }
        }
    }

    #[test]
    fn settlement_row_requires_an_anchored_workspace_mutation_action() {
        let exec = JournalEvent {
            fields: json!({
                "n": 7, "kind": "action", "call_id": "c", "tool": "exec",
                "protocol": "kepik.receipt.v1", "executed": false,
            })
            .as_object()
            .unwrap()
            .clone(),
        };
        assert!(settlement_row(&exec, SettlementDecision::Applied).is_none());
        let unsequenced = JournalEvent {
            fields: json!({"kind": "action", "call_id": "c", "tool": "write"})
                .as_object()
                .unwrap()
                .clone(),
        };
        assert!(
            settlement_row(&unsequenced, SettlementDecision::Applied).is_none(),
            "without a sequence number the row cannot link its action"
        );
        for (wire, decision) in [
            ("applied", SettlementDecision::Applied),
            ("not_applied", SettlementDecision::NotApplied),
            ("unknown", SettlementDecision::Unknown),
        ] {
            assert_eq!(SettlementDecision::from_wire(wire), Some(decision));
            assert_eq!(decision.as_str(), wire);
        }
        assert_eq!(SettlementDecision::from_wire("maybe"), None);
    }

    #[test]
    fn result_with_wrong_action_link_cannot_settle_an_effect() {
        let root = tempdir().unwrap();
        let journal = Arc::new(Mutex::new(Journal::new(root.path(), "session").unwrap()));
        let ledger = ReceiptLedger::new(journal.clone());
        let call = ToolCallEnvelope::from_provider(
            &crate::provider::ToolCall {
                id: "c".into(),
                name: "read".into(),
                arguments: json!({"path":"a"}),
                provider_index: 0,
                args_repaired: false,
                error: None,
                provider_id: None,
            },
            "session",
        );
        ledger.action(&call, "allow").unwrap();
        let result = ToolResult::new(&call, ToolStatus::Succeeded, true, "ok".into());
        ledger.result(&result, "ev:999").unwrap();
        assert!(matches!(
            ledger.recover_call(&call).unwrap(),
            DurableCallState::InDoubt { .. }
        ));
        assert_eq!(journal.lock().unwrap().read_all().unwrap().len(), 2);
    }
}

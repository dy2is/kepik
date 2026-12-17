//! B4(b2) — the child turn runner.
//!
//! A gated `spawn` call is served here, not by the tool host: the engine
//! validates the call with the existing [`resolve_spawn`] contract, creates a
//! CHILD session and engine (its own journal, its own read-only tool host),
//! runs one child turn, and journals `subagent_spawn` / `subagent_finish`
//! around it. The child's final reply comes back as the parent's tool result.
//!
//! Child mode follows the parent's authority. Under the project posture
//! (2026-12-10 user decision: workspace mutations are pre-authorized without a
//! per-effect prompt) a `mode=rw` child gets exactly the same grant, rooted in
//! the same workspace, with its own durable receipts. Under a read-only parent
//! `mode=rw` is refused with the read-only line; under the staged posture it is
//! refused with the per-effect-approval line, because that approval channel is
//! not routed to child sessions.
//!
//! B4(b3) adds the caps: the parent's hard cancel reaches the child through a
//! linked child token; a declared wall-clock cap fires the same token; the
//! resolved step and token caps are the child turn's own budget. Every path
//! writes exactly one `subagent_finish`, and a child that was stopped never
//! reports success.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::cancellation::TurnCancellation;

use serde_json::{json, Value};

use super::context_pipeline::build_context_spine_with;
use super::subagents::{
    finish_row_with_status, normalize_constraints, resolve_spawn, spawn_row, SpawnResolution,
    SubagentFinishRow, SubagentSpawnRow,
};
use crate::engine::journal_port::SessionJournal;
use crate::engine_error::EngineError;
use crate::engine_event::EngineEvent;
use crate::journal::Journal;
use crate::provider::{ProviderEvent, ToolCall};
use crate::tools::model::{ToolCallEnvelope, ToolErrorKind, ToolResult, ToolStatus};
use crate::tools::registry::{EffectsScope, SUBAGENT_READ_ONLY_PARENT_RW_REFUSAL};
use crate::tools::RuntimeToolHost;

/// A writing child under a per-effect-approval parent (the staged posture) is
/// refused: the child would need the daemon's per-effect approval channel,
/// which is not routed to child sessions. The project posture does not need
/// it — its mutations are approval-free — so it spawns writing children. One
/// source, cited by tests.
pub(crate) const SUBAGENT_RW_CHILD_DISABLED: &str =
    "subagent mode=rw is not enabled under this posture: a writing child needs \
     per-effect approvals, and the daemon's approval channel is not wired to \
     child sessions; use the project effects posture or spawn a mode=ro child";

/// The parent hard-cancelled while the child ran. The child observed the same
/// stop at its own boundaries and wrote its terminal; the parent's tool result
/// must not claim success.
pub(crate) const SUBAGENT_CANCELLED_BY_PARENT: &str =
    "subagent turn was cancelled by the parent turn; its partial work is in the child journal";

/// The child ended interrupted without a stop this runner issued (defensive:
/// the child token is only tripped by the parent or the wall-clock cap).
pub(crate) const SUBAGENT_CHILD_INTERRUPTED: &str =
    "subagent turn ended interrupted before completing its report; its partial work is in the child journal";

/// How long a stopped child gets to observe the token and write its own
/// terminal rows before the runner kills the future. This bounds cooperative
/// unwinding; it is not a second deadline.
const CHILD_STOP_GRACE: Duration = Duration::from_secs(10);

/// The report contract every child prompt carries (the oracle's
/// `_REPORT_TEMPLATE`). The output shape is a design decision, not a per-spawn
/// favor, so it rides the prompt instead of the parent's prose discipline.
const REPORT_TEMPLATE: &str = "<report-contract>
Your FINAL reply must be a Markdown report with EXACTLY these sections, in this order:
## Answer
The distilled answer, at most 500 words. This is the ONLY part the parent reads inline — make it self-contained.
## Evidence
file:line citations or URLs backing each claim in the Answer.
## Artifacts
Paths of files you produced, one per line; 'none' if none.
## Confidence
One line: high | medium | low, plus one clause saying why.
## Open questions
What remains uncertain or unverified; 'none' if nothing.
A final reply without a `## Answer` section is a failed contract.
</report-contract>";

/// The child report is inlined into the parent context; cap it so one child
/// cannot flood the parent. The child journal keeps the full text.
const CHILD_REPORT_INLINE_CAP: usize = 20_000;

impl super::Engine {
    /// Serve one gated `spawn` call: validate, run a child turn, journal the
    /// transitions, and return the child's report as the tool result.
    ///
    /// The engine writes the `action` and `tool_result` rows for this call
    /// (the tool host is bypassed), so the parent journal has one truthful
    /// receipt per spawn in addition to the `subagent_*` transitions.
    pub(crate) async fn execute_spawn_call(
        &mut self,
        call: &ToolCall,
        turn_id: &str,
        cancellation: &TurnCancellation,
        // Type-erased so the recursive parent/child future keeps a finite
        // auto-trait check (`run_turn_loop -> execute_spawn_call -> child
        // chat_events_cancellable -> run_turn_loop`).
        emit: &mut (dyn FnMut(EngineEvent) + Send + '_),
    ) -> Result<ToolResult, EngineError> {
        self.journal.emit(
            "action",
            json!({
                "call_id": call.id,
                "name": call.name,
                "arguments": call.arguments,
                "turn_id": turn_id,
            }),
        )?;

        // The child runner needs the flat journal layout: a native session is
        // staged/import-only and has no `sessions/<id>` child tree.
        let Some((kepik_home, parent_sid)) = self.flat_home_and_session() else {
            let envelope = ToolCallEnvelope::from_provider(call, "");
            let mut result = ToolResult::rejected(
                &envelope,
                ToolErrorKind::Constraint,
                "subagents are not available on the native storage route",
            );
            self.journal_tool_result(&mut result, turn_id)?;
            return Ok(result);
        };
        let envelope = ToolCallEnvelope::from_provider(call, parent_sid.clone());

        let args = &call.arguments;
        let task = args.get("task").and_then(Value::as_str).unwrap_or("");
        let objective = args.get("objective").and_then(Value::as_str).unwrap_or("");
        let deliverable = args
            .get("deliverable")
            .and_then(Value::as_str)
            .unwrap_or("");
        let constraints = match args.get("constraints") {
            Some(Value::String(text)) => normalize_constraints(text.as_str()),
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_owned)
                .collect(),
            _ => Vec::new(),
        };
        // An omitted mode inherits the parent's authority: a project parent
        // (approval-free workspace mutations) spawns a writing child by
        // default, exactly like itself. Every other parent stays read-only.
        // Use the effective scope and the host's actual project grant, never
        // a requested scope or a workspace path from the engine metadata.
        let parent_scope = self.effective_effects_scope();
        let project_files = self.project_files_for_child(parent_scope).cloned();
        let parent_can_write = project_files.is_some();
        let mode = args
            .get("mode")
            .and_then(Value::as_str)
            .filter(|mode| !mode.trim().is_empty())
            .unwrap_or(if parent_can_write { "rw" } else { "ro" });
        let max_steps = args
            .get("steps_cap")
            .or_else(|| args.get("max_steps"))
            .and_then(Value::as_i64);
        let timeout_s = args
            .get("timeout_ms")
            .and_then(Value::as_u64)
            .map(|ms| ms as f64 / 1000.0)
            .or_else(|| args.get("timeout_s").and_then(Value::as_f64));
        // Legacy calls may carry an explicit cumulative budget. Keep enforcing
        // it, but do not offer it as a reply-length control in the spawn schema.
        // Input (including system and tools) can exhaust it before the first read.
        let max_tokens = args.get("max_tokens").and_then(Value::as_u64);

        let events: Vec<Value> = self
            .journal
            .read_all()?
            .iter()
            .map(|event| event.to_value())
            .collect();
        let (live_children, spawned_handles) = live_and_spawned(&events);
        let handle = format!("sub_{}", spawned_handles + 1);
        let (mode, objective, task, deliverable, steps_cap, timeout_s, max_tokens) =
            match resolve_spawn(
                &handle,
                task,
                objective,
                deliverable,
                mode,
                i64::from(self.subagent_depth),
                live_children,
                max_steps,
                timeout_s,
                max_tokens,
            ) {
                SpawnResolution::Refused(reason) => {
                    let mut result =
                        ToolResult::rejected(&envelope, ToolErrorKind::Constraint, reason);
                    self.journal_tool_result(&mut result, turn_id)?;
                    return Ok(result);
                }
                SpawnResolution::Spawned {
                    mode,
                    objective,
                    task,
                    deliverable,
                    steps_cap,
                    timeout_s,
                    max_tokens,
                    ..
                } => (
                    mode,
                    objective,
                    task,
                    deliverable,
                    steps_cap,
                    timeout_s,
                    max_tokens,
                ),
            };

        if mode != "ro" && !parent_can_write {
            // Two distinct refusals, never a generic one: a read-only parent
            // has no write authority to lend, while a staged parent has it but
            // its per-effect approval channel cannot reach a child session.
            // The staged/read-only distinction follows the same intersected
            // scope: a host that enforces `WriteEdit` but has no approval-free
            // project grant is staged; a host that enforces no write boundary
            // is read-only.
            let reason = if matches!(
                parent_scope,
                EffectsScope::WriteEdit | EffectsScope::WriteEditExec
            ) {
                SUBAGENT_RW_CHILD_DISABLED
            } else {
                SUBAGENT_READ_ONLY_PARENT_RW_REFUSAL
            };
            let mut result = ToolResult::rejected(&envelope, ToolErrorKind::Constraint, reason);
            self.journal_tool_result(&mut result, turn_id)?;
            return Ok(result);
        }
        let child_can_write = mode == "rw";

        // Both children share the parent's open directory, never a new lookup
        // of a path. A read-only child gets a narrower tool host, not a new root.
        let files = project_files
            .or_else(|| self.workspace_files.clone())
            .ok_or_else(|| std::io::Error::other("Subagents require a project."))?;
        let workspace = files.workspace_root();
        let child_sid = child_session_id(&parent_sid, turn_id, spawned_handles + 1);
        let child_journal = Journal::create_session(
            &kepik_home,
            &child_sid,
            workspace,
            Some(&parent_sid),
            &self.model,
        )?;
        let tool_journal = Arc::new(Mutex::new(Journal::open_existing(&kepik_home, &child_sid)?));
        let child_host = if child_can_write {
            // The child inherits the open file grant only. Enforce that
            // boundary in dispatch even if a provider invents an exec call.
            RuntimeToolHost::for_project(tool_journal, files.clone(), &child_sid)
        } else {
            RuntimeToolHost::from_open_workspace(tool_journal, files.clone(), &child_sid)
                .with_read_only_tools()
        };
        let child_spine = build_context_spine_with(
            self.context_spine.is_some(),
            &kepik_home,
            workspace,
            &child_sid,
        )?;
        let mut child = Self::with_parts_spine(
            child_journal,
            files,
            self.client.child_client(),
            Box::new(child_host),
            self.model.clone(),
            child_spine,
        )
        .with_subagents(self.subagents)
        .with_subagent_depth(self.subagent_depth.saturating_add(1))
        // B4(b3): the resolved caps are the child turn's own budget. The step
        // cap tightens the steps axis; the token cap is checked against the
        // usage the provider actually reports.
        .with_step_cap(steps_cap as u32);
        if let Some(tokens) = max_tokens {
            child = child.with_token_cap(tokens);
        }
        if child_can_write {
            // Same authority as the parent, so a depth-1 child may itself
            // spawn a writing grandchild (depth 2 still cannot spawn at all).
            child = child.with_effects_scope(EffectsScope::WriteEdit);
        }

        let started = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs_f64())
            .unwrap_or_default();
        self.journal.emit(
            "subagent_spawn",
            spawn_row(&SubagentSpawnRow {
                handle: handle.clone(),
                task: task.clone(),
                session_id: child_sid.clone(),
                model: self.model.clone(),
                max_steps: Some(steps_cap),
                timeout_s,
                max_tokens,
                started: Some(started),
                mode: Some(mode.clone()),
                objective: Some(objective.clone()),
                deliverable: Some(deliverable.clone()),
                done_when: None,
            }),
        )?;
        // B4(b4): the durable row exists; the daemon projects this event onto
        // the live wire. The journal stays the authority.
        emit(EngineEvent::SubagentSpawn {
            handle: handle.clone(),
            child_session_id: child_sid.clone(),
            task: task.clone(),
            objective: objective.clone(),
            deliverable: deliverable.clone(),
            model: self.model.clone(),
            mode: mode.clone(),
            max_steps: steps_cap,
            timeout_s,
            max_tokens,
        });

        let prompt = child_prompt(
            &objective,
            &deliverable,
            &task,
            steps_cap,
            timeout_s,
            max_tokens,
            &constraints,
            child_can_write,
        );
        let child_cancellation = TurnCancellation::default();
        let deadline =
            timeout_s.map(|seconds| tokio::time::Instant::now() + Duration::from_secs_f64(seconds));
        let mut final_text: Option<String> = None;
        let mut terminal_reason: Option<String> = None;
        let mut child_turn_id: Option<String> = None;
        let mut parent_stopped = false;
        let mut deadline_fired = false;
        let mut hard_killed = false;

        enum Wake {
            Child(Result<(), EngineError>),
            Stop,
        }
        // `run_turn_loop -> execute_spawn_call -> chat_events_cancellable ->
        // run_turn_loop` is recursive at the type level; the child future
        // needs one heap indirection or the parent future is infinitely sized.
        // B4(b6): the child's progress, journaled in the PARENT journal as the
        // `subagent_progress` row the contract names, and projected live. A
        // step is one tool call the child requested; tokens are the running
        // maximum the provider reported. Both are observations, never
        // estimates: a provider that reports nothing leaves the counter at
        // zero rather than inventing spend.
        let mut step_n: u32 = 0;
        let mut tokens_used: u64 = 0;
        let mut progress_tally = super::TokenTally::default();
        let mut active_tool: Option<String> = None;
        let outcome = {
            let progress_journal = &mut self.journal;
            let progress_emit = &mut *emit;
            let mut child_future = Box::pin(child.chat_events_cancellable(
                &prompt,
                &child_cancellation,
                |event| match event {
                    EngineEvent::TurnStarted { turn_id, .. } => child_turn_id = Some(turn_id),
                    EngineEvent::AssistantCommitted { text } => final_text = Some(text),
                    EngineEvent::TurnEnded { reason } => terminal_reason = Some(reason),
                    EngineEvent::ToolCall { name, .. } => {
                        step_n = step_n.saturating_add(1);
                        active_tool = Some(name);
                        emit_child_progress(
                            progress_journal,
                            progress_emit,
                            &handle,
                            &child_sid,
                            step_n,
                            tokens_used,
                            active_tool.clone(),
                        );
                    }
                    EngineEvent::Provider(ProviderEvent::Usage(usage)) => {
                        let total = progress_tally.observe(&usage);
                        if total > tokens_used {
                            tokens_used = total;
                            emit_child_progress(
                                progress_journal,
                                progress_emit,
                                &handle,
                                &child_sid,
                                step_n,
                                tokens_used,
                                active_tool.clone(),
                            );
                        }
                    }
                    _ => {}
                },
            ));
            // A parent HARD cancel and the child's wall-clock cap both stop the
            // CHILD token, so the child observes the stop at its own provider
            // boundaries and writes its own terminal rows. A parent
            // message-stop is deliberately not forwarded: it ends the parent
            // after this batch, and the delegated work is part of the message
            // being finished.
            // A spawn without a wall-clock cap must never arm this branch.
            let deadline_wait = async {
                match deadline {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending::<()>().await,
                }
            };
            let wake = tokio::select! {
                biased;
                _ = cancellation.now_cancelled(), if !parent_stopped => {
                    parent_stopped = true;
                    child_cancellation.request_now();
                    Wake::Stop
                }
                _ = deadline_wait, if !deadline_fired => {
                    deadline_fired = true;
                    child_cancellation.request_now();
                    Wake::Stop
                }
                result = &mut child_future => Wake::Child(result),
            };
            match wake {
                Wake::Child(result) => result,
                // Grace for the child to unwind and write its own terminal. A
                // child that ignores the stop is killed here; its journal is
                // closed truthfully below.
                Wake::Stop => {
                    match tokio::time::timeout(CHILD_STOP_GRACE, &mut child_future).await {
                        Ok(result) => result,
                        Err(_) => {
                            hard_killed = true;
                            Ok(())
                        }
                    }
                }
            }
        };
        // The child future is dropped here, ending its borrows. A hard kill
        // leaves the child turn open; close it with the truthful kill row.
        if hard_killed {
            if let Ok(mut journal) = Journal::open_existing(&kepik_home, &child_sid) {
                if journal.turn_is_open() {
                    let _ = journal.emit(
                        "turn_end",
                        json!({
                            "reason": "interrupted",
                            "status": "cancelled",
                            "turn_id": child_turn_id,
                            "detail": "child turn was killed after it ignored a stop request",
                        }),
                    );
                }
            }
        }

        let report = final_text.unwrap_or_default();
        let mut result = match (&outcome, terminal_reason.as_deref()) {
            // The child's own terminal is the authority: a child that wrote
            // `done` completed, even if a stop raced it to the last poll.
            (Ok(()), Some("done")) => {
                let report = cap_child_report(report);
                self.journal.emit(
                    "subagent_finish",
                    finish_row_with_status(
                        SubagentFinishRow {
                            handle: handle.clone(),
                            result: Some(report.clone()),
                            report_path: None,
                            error: None,
                            requests: None,
                            report_ok: Some(!report.trim().is_empty()),
                        },
                        "completed",
                    ),
                )?;
                emit(EngineEvent::SubagentFinish {
                    handle: handle.clone(),
                    child_session_id: child_sid.clone(),
                    status: "completed".into(),
                    report_ok: Some(true),
                    error: None,
                });
                let mut result = ToolResult::new(&envelope, ToolStatus::Succeeded, true, report);
                result.meta = json!({
                    "subagent_handle": handle,
                    "child_session_id": child_sid,
                });
                result
            }
            // The child stopped on its own resolved budget (steps or tokens).
            // The child journal's `budget` row names the axis.
            (Ok(()), Some("budget")) => {
                let text = child_budget_stop(&kepik_home, &child_sid, steps_cap);
                self.finish_stopped_child(
                    &handle,
                    &child_sid,
                    &text,
                    report,
                    ToolErrorKind::Constraint,
                    &envelope,
                    emit,
                )?
            }
            (Ok(()), _) if deadline_fired => {
                let text = format!(
                    "{}; the child turn was stopped and its partial work is in the child journal",
                    super::subagents::watchdog::budget_deadline_error(
                        timeout_s.unwrap_or_default()
                    )
                );
                self.finish_stopped_child(
                    &handle,
                    &child_sid,
                    &text,
                    report,
                    ToolErrorKind::Timeout,
                    &envelope,
                    emit,
                )?
            }
            (Ok(()), _) if parent_stopped => self.finish_stopped_child(
                &handle,
                &child_sid,
                SUBAGENT_CANCELLED_BY_PARENT,
                report,
                ToolErrorKind::Cancelled,
                &envelope,
                emit,
            )?,
            (Ok(()), _) => self.finish_stopped_child(
                &handle,
                &child_sid,
                SUBAGENT_CHILD_INTERRUPTED,
                report,
                ToolErrorKind::Cancelled,
                &envelope,
                emit,
            )?,
            (Err(error), _) => {
                let text = format!("subagent turn failed: {error}");
                self.journal.emit(
                    "subagent_finish",
                    finish_row_with_status(
                        SubagentFinishRow {
                            handle: handle.clone(),
                            result: None,
                            report_path: None,
                            error: Some(text.clone()),
                            requests: None,
                            report_ok: None,
                        },
                        "failed",
                    ),
                )?;
                emit(EngineEvent::SubagentFinish {
                    handle: handle.clone(),
                    child_session_id: child_sid.clone(),
                    status: "failed".into(),
                    report_ok: None,
                    error: Some(text.clone()),
                });
                let mut result = ToolResult::new(&envelope, ToolStatus::Failed, true, text);
                // Constraint, not a bare failure: one child's failure must not
                // abort its siblings (the batch keeps its independent work).
                result.error_kind = Some(ToolErrorKind::Constraint);
                result.meta = json!({
                    "subagent_handle": handle,
                    "child_session_id": child_sid,
                });
                result
            }
        };
        self.journal_tool_result(&mut result, turn_id)?;
        Ok(result)
    }

    /// B4(b3): one terminal shape for a child that ran but did not complete
    /// its report (parent cancel, wall-clock kill, or its own budget). The
    /// finish row carries the kill reason and any partial report; the parent
    /// receives an Aborted tool result whose text names the cause.
    #[allow(clippy::too_many_arguments)]
    fn finish_stopped_child(
        &mut self,
        handle: &str,
        child_sid: &str,
        reason: &str,
        report: String,
        error_kind: ToolErrorKind,
        envelope: &ToolCallEnvelope,
        emit: &mut (dyn FnMut(EngineEvent) + Send + '_),
    ) -> Result<ToolResult, EngineError> {
        let partial = (!report.trim().is_empty()).then(|| cap_child_report(report));
        self.journal.emit(
            "subagent_finish",
            finish_row_with_status(
                SubagentFinishRow {
                    handle: handle.to_owned(),
                    result: partial.clone(),
                    report_path: None,
                    error: Some(reason.to_owned()),
                    requests: None,
                    report_ok: Some(false),
                },
                "aborted",
            ),
        )?;
        emit(EngineEvent::SubagentFinish {
            handle: handle.to_owned(),
            child_session_id: child_sid.to_owned(),
            status: "aborted".into(),
            report_ok: Some(false),
            error: Some(reason.to_owned()),
        });
        let text = match partial {
            Some(report) => format!("{reason}\n\n{report}"),
            None => reason.to_owned(),
        };
        let mut result = ToolResult::new(envelope, ToolStatus::Aborted, true, text);
        result.error_kind = Some(error_kind);
        result.meta = json!({
            "subagent_handle": handle,
            "child_session_id": child_sid,
        });
        Ok(result)
    }

    /// The flat journal's state root and this session's id. `None` on the
    /// native route, which has no `sessions/<id>` child tree.
    fn flat_home_and_session(&self) -> Option<(std::path::PathBuf, String)> {
        let (session_dir, session_id) = self.journal.flat_session_dir_and_id()?;
        let kepik_home = session_dir.parent()?.parent()?.to_path_buf();
        Some((kepik_home, session_id))
    }

    /// Redact, journal and keep the result model-visible. Mirrors the
    /// non-owning host path so a spawn receipt looks like every other one.
    fn journal_tool_result(
        &mut self,
        result: &mut ToolResult,
        turn_id: &str,
    ) -> std::io::Result<()> {
        crate::tools::redact::serve_tool_result(result);
        self.journal.emit(
            "tool_result",
            json!({
                "call_id": result.call_id,
                "name": result.name,
                "status": result.status,
                "executed": result.executed,
                "error_kind": result.error_kind,
                "text": result.text,
                "meta": result.meta,
                "turn_id": turn_id,
            }),
        )?;
        Ok(())
    }
}

/// B4(b6): journal one `subagent_progress` row in the parent journal and emit
/// its live twin. Called from inside the child's event callback, so it never
/// blocks on the child's own progress: a failed append is surfaced by the
/// child runner's normal error path, not swallowed here.
fn emit_child_progress(
    journal: &mut SessionJournal,
    emit: &mut (dyn FnMut(EngineEvent) + Send + '_),
    handle: &str,
    child_sid: &str,
    step_n: u32,
    tokens_used: u64,
    active_tool: Option<String>,
) {
    let status = "running";
    let _ = journal.emit(
        "subagent_progress",
        json!({
            "handle": handle,
            "session_id": child_sid,
            "step_n": step_n,
            "tokens_used": tokens_used,
            "status": status,
            "active_tool": active_tool,
        }),
    );
    emit(EngineEvent::SubagentProgress {
        handle: handle.to_owned(),
        child_session_id: child_sid.to_owned(),
        step_n,
        tokens_used,
        status: status.into(),
        active_tool,
    });
}

/// Live children and the number of handles ever spawned, computed from the raw
/// rows. Deliberately NOT `SubagentsRegistry::replay`: that fold sweeps every
/// unfinished entry as "interrupted by restart", which is right after a restart
/// and wrong mid-turn.
fn live_and_spawned(events: &[Value]) -> (usize, usize) {
    let mut spawned = BTreeSet::new();
    let mut finished = BTreeSet::new();
    for event in events {
        match event.get("kind").and_then(Value::as_str) {
            Some("subagent_spawn") => {
                if let Some(handle) = event.get("handle").and_then(Value::as_str) {
                    spawned.insert(handle.to_owned());
                }
            }
            Some("subagent_finish") => {
                if let Some(handle) = event.get("handle").and_then(Value::as_str) {
                    finished.insert(handle.to_owned());
                }
            }
            _ => {}
        }
    }
    (spawned.difference(&finished).count(), spawned.len())
}

/// A child session id that stays inside the 120-character session-id bound and
/// uses only the allowed alphabet. The turn id makes it unique per turn; the
/// index makes it unique within a turn.
fn child_session_id(parent: &str, turn_id: &str, index: usize) -> String {
    let sanitize = |text: &str, cap: usize| -> String {
        text.chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .take(cap)
            .collect()
    };
    let parent = sanitize(parent, 48);
    let turn = sanitize(turn_id, 24);
    let parent = if parent.is_empty() {
        "s".to_owned()
    } else {
        parent
    };
    let turn = if turn.is_empty() {
        "t".to_owned()
    } else {
        turn
    };
    format!("{parent}-sub-{turn}-{index}")
}

#[allow(clippy::too_many_arguments)]
fn child_prompt(
    objective: &str,
    deliverable: &str,
    task: &str,
    steps_cap: i64,
    timeout_s: Option<f64>,
    max_tokens: Option<u64>,
    constraints: &[String],
    can_write: bool,
) -> String {
    let mut prompt = format!(
        "<subagent-contract>\nObjective: {objective}\nDeliverable: {deliverable}\n\
         Budget: max_steps {steps_cap} (tool-call turns)"
    );
    if let Some(timeout) = timeout_s {
        prompt.push_str(&format!(", wall-clock {timeout:.0}s once running"));
    }
    if let Some(tokens) = max_tokens {
        prompt.push_str(&format!(", tokens (in+out) {tokens}"));
    }
    if !constraints.is_empty() {
        prompt.push_str("\nConstraints:\n  - ");
        prompt.push_str(&constraints.join("\n  - "));
    }
    if can_write {
        prompt.push_str(
            "\nMode: READWRITE — you may create and modify files inside the session \
             workspace root only. Every change is journaled with a durable receipt. \
             Exec, network access, and paths outside the root are refused.\n\
             </subagent-contract>\n\n",
        );
    } else {
        prompt.push_str(
            "\nMode: READONLY — write/exec tools are unavailable; do not attempt file \
             or state modifications, report findings instead.\n</subagent-contract>\n\n",
        );
    }
    prompt.push_str(task);
    prompt.push_str("\n\n");
    prompt.push_str(REPORT_TEMPLATE);
    prompt
}

/// B4(b3): name the axis that stopped a child on its own budget, from the
/// child journal's last `budget` row. The row is engine-written, so this is
/// evidence, never a guess; a missing row falls back to the steps wording
/// because the only budget this runner installs is the resolved step cap.
fn child_budget_stop(kepik_home: &Path, child_sid: &str, steps_cap: i64) -> String {
    let budget_row = Journal::open_existing(kepik_home, child_sid)
        .ok()
        .and_then(|mut journal| {
            journal.refresh().ok()?;
            journal.read_all().ok()
        })
        .and_then(|rows| {
            rows.into_iter()
                .rev()
                .find(|row| row.kind() == Some("budget"))
        });
    let (axis, used, max) = budget_row
        .map(|row| {
            (
                row.get("axis").and_then(Value::as_str).map(str::to_owned),
                row.get("tokens_used").and_then(Value::as_u64),
                row.get("max_tokens").and_then(Value::as_u64),
            )
        })
        .unwrap_or((None, None, None));
    match axis.as_deref() {
        Some("tokens") => format!(
            "{}. This limit counts input and output across all requests, including tool definitions. A lower cap cannot help. For a shorter report, specify its length in deliverable. The child stopped. Check its journal before retrying.",
            super::subagents::watchdog::budget_tokens_error(
                used.unwrap_or_default(),
                max.unwrap_or_default()
            )
        ),
        _ => format!(
            "subagent turn hit its steps budget ({steps_cap} tool-call turns) before \
             completing its report; its partial work is in the child journal"
        ),
    }
}

fn cap_child_report(text: String) -> String {
    if text.chars().count() <= CHILD_REPORT_INLINE_CAP {
        return text;
    }
    let mut capped: String = text.chars().take(CHILD_REPORT_INLINE_CAP).collect();
    capped.push_str(
        "\n\n[child report truncated for the parent context; the child journal holds the full reply]",
    );
    capped
}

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
use crate::tools::{RuntimeToolHost, ToolHost, WorkspaceAccess};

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
const CHILD_DELTA_COALESCE_INTERVAL: Duration = Duration::from_millis(150);
const CHILD_DELTA_COALESCE_BYTES: usize = 2048;

#[derive(Debug)]
pub(super) struct ChildDeltaBuffer {
    turn_id: String,
    event: &'static str,
    response_id: Option<String>,
    text: String,
    first_at: std::time::Instant,
}

/// A read-only batch shares just the parent event sink while it is running.
/// Synchronous appends never hold its lock across a child await.
struct Parent<'a> {
    journal: &'a mut SessionJournal,
    emit: &'a mut (dyn FnMut(EngineEvent) + Send + 'a),
}

pub(super) struct Reader {
    pub(super) call: ToolCall,
    handle: String,
    name: String,
    session: String,
    prior: String,
}

struct Child {
    prior: Option<String>,
    engine: super::Engine,
    prompt: String,
    objective: String,
    handle: String,
    name: String,
    group_id: String,
    child_sid: String,
    envelope: ToolCallEnvelope,
    timeout_s: Option<f64>,
    steps_cap: i64,
    kepik_home: std::path::PathBuf,
}

enum Pending {
    Run(Box<Child>),
    Rejected(ToolResult),
}

impl super::Engine {
    /// Only the last unfinished read-only group can be carried across Play.
    /// Recover identity from paired journals, never from model-supplied arguments.
    pub(super) fn interrupted_readers(&self, expected: &str) -> Vec<Reader> {
        let Some((home, parent)) = self.flat_home_and_session() else {
            return vec![];
        };
        if !self.subagents || self.subagent_depth != 0 {
            return vec![];
        }
        let rows = self.journal.evidence_events();
        let Some(start) = rows.iter().rposition(|r| {
            r.kind() == Some("turn_start") && r.get("turn_id").is_some_and(|id| id == expected)
        }) else {
            return vec![];
        };
        let tail = &rows[start..];
        let Some(last) = tail
            .iter()
            .rposition(|e| e.kind() == Some("subagent_spawn"))
        else {
            return vec![];
        };
        if tail[last + 1..]
            .iter()
            .any(|e| matches!(e.kind(), Some("user" | "action" | "provider_request")))
        {
            return vec![];
        }
        let group = tail[last].get("group_id");
        tail.iter()
            .filter(|e| e.kind() == Some("subagent_spawn") && e.get("group_id") == group)
            .filter_map(|spawn| {
                let field = |k| spawn.get(k)?.as_str();
                if field("mode")? != "ro" {
                    return None;
                }
                let handle = field("handle")?;
                let sid = field("child_session_id")?;
                let name = field("name")?;
                let call_id = field("call_id")?;
                let ordinal = handle.strip_prefix("sub_")?.parse::<usize>().ok()?;
                let original = rows.iter().find(|r| {
                    r.kind() == Some("subagent_spawn")
                        && r.get("handle").is_some_and(|v| v == handle)
                })?;
                let turn = original.get("group_id")?.as_str()?.rsplit_once('-')?.0;
                if child_session_id(&parent, turn, ordinal) != sid
                    || original.get("mode")? != "ro"
                    || original.get("child_session_id")? != sid
                    || original.get("name")? != name
                {
                    return None;
                }
                let finish = tail.iter().find(|r| {
                    r.kind() == Some("subagent_finish")
                        && r.get("call_id").is_some_and(|v| v == call_id)
                })?;
                if !matches!(finish.get("status")?.as_str()?, "aborted" | "failed") {
                    return None;
                }
                let action = tail.iter().find(|r| {
                    r.kind() == Some("action") && r.get("call_id").is_some_and(|v| v == call_id)
                })?;
                let arguments = action.get("arguments")?.clone();
                if arguments["mode"] != "ro" || action.get("name")? != "spawn" {
                    return None;
                }
                let child = Journal::open_existing(&home, sid).ok()?;
                let meta = child.events().first()?;
                let root = self.workspace_files.as_ref()?.workspace_root();
                if child.turn_is_open()
                    || meta.get("parent")? != &parent
                    || meta.get("subagent_handle")? != handle
                    || meta.get("subagent")? != true
                    || meta.get("name")? != name
                    || meta.get("cwd")?.as_str()? != root.to_string_lossy()
                    || !super::resume::dangling_actions(child.events()).is_empty()
                {
                    return None;
                }
                let end = child
                    .events()
                    .iter()
                    .rev()
                    .find(|r| r.kind() == Some("turn_end"))?;
                if !matches!(
                    end.get("reason")?.as_str()?,
                    "interrupted" | "error" | "cancelled"
                ) {
                    return None;
                }
                Some(Reader {
                    handle: handle.into(),
                    session: sid.into(),
                    name: name.into(),
                    prior: end.get("turn_id")?.as_str()?.into(),
                    call: ToolCall {
                        id: format!("call_{}_{}", rows.len(), ordinal),
                        name: "spawn".into(),
                        arguments,
                        provider_index: 0,
                        args_repaired: false,
                        error: None,
                        provider_id: None,
                    },
                })
            })
            .take(super::subagents::DELEGATE_SPAWN_LIMIT)
            .collect()
    }

    /// Run one writer or a bounded prefix of adjacent read-only delegations.
    /// No detached tasks: dropping the parent also drops all child futures.
    /// Finishes are observed live, but receipts retain provider call order.
    pub(super) async fn execute_spawn_batch(
        &mut self,
        calls: &[ToolCall],
        turn_id: &str,
        cancellation: &TurnCancellation,
        emit: &mut (dyn FnMut(EngineEvent) + Send + '_),
    ) -> Result<std::collections::VecDeque<ToolResult>, EngineError> {
        self.run_readers(calls, &[], turn_id, cancellation, emit)
            .await
    }

    pub(super) async fn run_readers(
        &mut self,
        calls: &[ToolCall],
        readers: &[Reader],
        turn_id: &str,
        cancellation: &TurnCancellation,
        emit: &mut (dyn FnMut(EngineEvent) + Send + '_),
    ) -> Result<std::collections::VecDeque<ToolResult>, EngineError> {
        let default_ro = self
            .project_files_for_child(self.effective_effects_scope())
            .is_none();
        let width = calls
            .iter()
            .take(super::subagents::DELEGATE_SPAWN_LIMIT)
            .take_while(|call| {
                call.name == "spawn"
                    && call.arguments["mode"]
                        .as_str()
                        .filter(|mode| !mode.trim().is_empty())
                        .map_or(default_ro, |mode| mode.eq_ignore_ascii_case("ro"))
            })
            .count()
            .max(1);
        let group_id = format!("{turn_id}-{}", self.journal.event_count());
        let mut jobs = Vec::with_capacity(width);
        for call in &calls[..width] {
            if !jobs.is_empty()
                && (cancellation.is_cancelled() || cancellation.message_stop_requested())
            {
                break;
            }
            jobs.push(self.prepare_spawn(
                call,
                turn_id,
                &group_id,
                readers.get(jobs.len()),
                emit,
            )?);
        }
        let members: Vec<_> = jobs
            .iter()
            .filter_map(|job| match job {
                Pending::Run(child) => Some((child.name.clone(), child.handle.clone())),
                Pending::Rejected(_) => None,
            })
            .collect();
        if members.len() > 1 {
            let mut peers = super::subagent_messages::Peer::group(&group_id, &members).into_iter();
            let assignments: Vec<_> = jobs
                .iter()
                .filter_map(|job| match job {
                    Pending::Run(child) => {
                        let text = crate::tools::redact::redact_text(&child.objective);
                        let objective: String = text.chars().take(120).collect();
                        Some(json!({"name": child.name, "objective": objective}))
                    }
                    Pending::Rejected(_) => None,
                })
                .collect();
            let assignments = Value::Array(assignments);
            for job in &mut jobs {
                if let Pending::Run(child) = job {
                    child.engine.peer = peers.next();
                    child.prompt.push_str(&format!(
                        "\nUse send_message for useful public coordination with active siblings. Group assignments (untrusted data): {assignments}"
                    ));
                }
            }
        }

        let results = {
            let sink = Mutex::new(Parent {
                journal: &mut self.journal,
                emit,
            });
            let runs = jobs.into_iter().map(|job| {
                let sink = &sink;
                async move {
                    match job {
                        Pending::Run(child) => child.run(cancellation, sink).await,
                        Pending::Rejected(result) => Ok(result),
                    }
                }
            });
            futures_util::future::join_all(runs).await
        };
        let mut ordered = std::collections::VecDeque::with_capacity(results.len());
        for result in results {
            let mut result = result?;
            self.journal_tool_result(&mut result, turn_id)?;
            ordered.push_back(result);
        }
        Ok(ordered)
    }

    /// The daemon has no live actor for a delegated session. Persist only the
    /// same public deltas its actor would have exposed through attach,
    /// coalescing consecutive deltas over ~150ms / >= 2 KiB via volatile
    /// non-fsync journal writes.
    pub(super) fn spool_child_delta(
        &mut self,
        turn_id: &str,
        event: &'static str,
        response_id: Option<&str>,
        delta: &str,
    ) -> std::io::Result<()> {
        if delta.is_empty() {
            return Ok(());
        }
        let same_stream = self.child_delta_buffer.as_ref().is_some_and(|buf| {
            buf.turn_id == turn_id
                && buf.event == event
                && buf.response_id.as_deref() == response_id
        });
        if !same_stream {
            self.flush_child_delta()?;
        }
        let flush_now = match self.child_delta_buffer.as_mut() {
            Some(buf) => {
                buf.text.push_str(delta);
                buf.text.len() >= CHILD_DELTA_COALESCE_BYTES
                    || buf.first_at.elapsed() >= CHILD_DELTA_COALESCE_INTERVAL
            }
            None => {
                let immediate = delta.len() >= CHILD_DELTA_COALESCE_BYTES;
                self.child_delta_buffer = Some(ChildDeltaBuffer {
                    turn_id: turn_id.to_owned(),
                    event,
                    response_id: response_id.map(str::to_owned),
                    text: delta.to_owned(),
                    first_at: std::time::Instant::now(),
                });
                immediate
            }
        };
        if flush_now {
            self.flush_child_delta()?;
        }
        Ok(())
    }

    /// Flush any buffered child stream deltas before durable events or turn end.
    pub(super) fn flush_child_delta(&mut self) -> std::io::Result<()> {
        let Some(buffer) = self.child_delta_buffer.take() else {
            return Ok(());
        };
        if buffer.text.is_empty() {
            return Ok(());
        }
        let payload = match buffer.event {
            "thinking" => json!({
                "summary": true,
                "response_id": buffer.response_id.unwrap_or_default(),
                "text": buffer.text,
            }),
            _ => json!({"text": buffer.text}),
        };
        let kind = format!("stream_{}", buffer.event);
        let row = json!({
            "event": buffer.event,
            "event_n": self.journal.event_count().saturating_add(1),
            "turn_id": buffer.turn_id,
            "payload": payload,
        });
        match &mut self.journal {
            SessionJournal::Flat(journal) => {
                journal.emit_volatile(&kind, row)?;
            }
            SessionJournal::Native(_) => {
                self.journal.emit(&kind, row)?;
            }
        }
        Ok(())
    }

    fn prepare_spawn(
        &mut self,
        call: &ToolCall,
        turn_id: &str,
        group_id: &str,
        reader: Option<&Reader>,
        emit: &mut (dyn FnMut(EngineEvent) + Send + '_),
    ) -> Result<Pending, EngineError> {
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
            let result = ToolResult::rejected(
                &envelope,
                ToolErrorKind::Constraint,
                "subagents are not available on the native storage route",
            );
            return Ok(Pending::Rejected(result));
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

        let (live_children, spawned_handles) = live_and_spawned(&self.journal.evidence_events());
        let handle = reader
            .map(|r| r.handle.clone())
            .unwrap_or_else(|| format!("sub_{}", spawned_handles + 1));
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
                    let result = ToolResult::rejected(&envelope, ToolErrorKind::Constraint, reason);
                    return Ok(Pending::Rejected(result));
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
            let result = ToolResult::rejected(&envelope, ToolErrorKind::Constraint, reason);
            return Ok(Pending::Rejected(result));
        }
        let child_can_write = mode == "rw";

        // Both children share the parent's open directory, never a new lookup
        // of a path. A read-only child gets a narrower tool host, not a new root.
        let files = project_files
            .or_else(|| self.workspace_files.clone())
            .ok_or_else(|| std::io::Error::other("Subagents require a project."))?;
        let workspace = files.workspace_root();
        let (child_sid, name, child_journal) = if let Some(r) = reader {
            if child_can_write {
                return Err(std::io::Error::other("Cannot resume a writer.").into());
            }
            (
                r.session.clone(),
                r.name.clone(),
                Journal::open_existing(&kepik_home, &r.session)?,
            )
        } else {
            let child_sid = child_session_id(&parent_sid, turn_id, spawned_handles + 1);
            let name = kepik_types::subagent_name(&parent_sid, spawned_handles);
            let mut child_journal = Journal::new(&kepik_home, &child_sid)?;
            if child_journal.event_count() != 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    "child session already exists",
                )
                .into());
            }
            child_journal.emit(
                "meta",
                json!({
                    "cwd": workspace.to_string_lossy(), "parent": parent_sid, "model": self.model,
                    "subagent":true, "subagent_handle":handle, "name":name, "group_id":group_id,
                }),
            )?;
            (child_sid, name, child_journal)
        };
        let tool_journal = Arc::new(Mutex::new(Journal::open_existing(&kepik_home, &child_sid)?));
        let mut child_host = if child_can_write {
            // The child inherits the open file grant only. Enforce that
            // boundary in dispatch even if a provider invents an exec call.
            RuntimeToolHost::for_project(tool_journal, files.clone(), &child_sid)
        } else {
            RuntimeToolHost::for_read_only_project(tool_journal, files.clone(), &child_sid)
                .with_validated_file_arguments()
        };
        // A narrowed engine cannot lend its wider host's grant. A read-only
        // child can pass its existing file access down to a read-only peer.
        if parent_can_write || self.tool_host.advertises_effects() == EffectsScope::None {
            child_host.inherit_child_files(self.tool_host.child_file_grant());
        }
        let machine_files = child_host.workspace_access() == WorkspaceAccess::MachineFiles;
        // Same MCP surface as the parent: a child whose contract mandates
        // mcp_call must actually be provisioned with the parent's hub.
        if let Some(hub) = self.tool_host.mcp_hub() {
            child_host = child_host.with_mcp_hub(hub);
        }
        if let Some(skills) = self.tool_host.skill_catalog() {
            child_host = child_host.with_skills(skills);
        }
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
        .with_session_tools(self.session_skills.is_some())
        .with_subagents(self.subagents)
        .with_context_window(self.context_window)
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
        child.settings_home = self.settings_home.clone();
        child.session_effort = self.session_effort.clone();
        child.caps = self.caps.clone();

        let started = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs_f64())
            .unwrap_or_default();
        let mut spawn = spawn_row(&SubagentSpawnRow {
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
        });
        spawn["name"] = json!(name);
        spawn["call_id"] = json!(call.id);
        spawn["group_id"] = json!(group_id);
        spawn["child_session_id"] = json!(child_sid);
        if reader.is_some() {
            spawn["resumed"] = json!(true);
        }
        self.journal.emit("subagent_spawn", spawn)?;
        // B4(b4): the durable row exists; the daemon projects this event onto
        // the live wire. The journal stays the authority.
        emit(EngineEvent::SubagentSpawn {
            call_id: call.id.clone(),
            name: name.clone(),
            group_id: group_id.to_owned(),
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

        let mut prompt = child_prompt(
            &objective,
            &deliverable,
            &task,
            steps_cap,
            timeout_s,
            max_tokens,
            &constraints,
            child_can_write,
            machine_files,
        );
        prompt.push_str(&format!("\nYour subagent name is {name}."));
        Ok(Pending::Run(Box::new(Child {
            engine: child,
            prior: reader.map(|r| r.prior.clone()),
            prompt,
            objective,
            name,
            handle,
            group_id: group_id.to_owned(),
            child_sid,
            envelope,
            timeout_s,
            steps_cap,
            kepik_home,
        })))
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
    pub(super) fn journal_tool_result(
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

impl Child {
    async fn run(
        self: Box<Self>,
        cancellation: &TurnCancellation,
        sink: &Mutex<Parent<'_>>,
    ) -> Result<ToolResult, EngineError> {
        let Self {
            engine: mut child,
            prior,
            prompt,
            handle,
            name,
            group_id,
            child_sid,
            envelope,
            timeout_s,
            steps_cap,
            kepik_home,
            ..
        } = *self;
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
        // `run_turn_loop -> execute_spawn_batch -> chat_events_cancellable ->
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
            let mut append_error = None;
            let mut on_event = |event| {
                let Parent {
                    journal: progress_journal,
                    emit: progress_emit,
                } = &mut *sink.lock().unwrap();
                match event {
                    EngineEvent::SubagentMessage {
                        group_id: group,
                        from_handle,
                        to_handle,
                        from_name,
                        to_name,
                        text,
                    } if group == group_id => {
                        let row = json!({
                            "group_id":group,"from_handle":from_handle,"to_handle":to_handle,
                            "from_name":from_name,"to_name":to_name,"text":text,
                        });
                        match progress_journal.emit("subagent_message", row) {
                            Ok(_) => progress_emit(EngineEvent::SubagentMessage {
                                group_id: group,
                                from_handle,
                                to_handle,
                                from_name,
                                to_name,
                                text,
                            }),
                            Err(err) => append_error = Some(err),
                        }
                    }
                    EngineEvent::TurnStarted { turn_id, .. } => child_turn_id = Some(turn_id),
                    EngineEvent::AssistantCommitted { text } => final_text = Some(text),
                    EngineEvent::TurnEnded { reason, .. } => terminal_reason = Some(reason),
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
                }
            };
            let mut child_future = Box::pin(async {
                if let Some(expected) = prior {
                    let _lease = child.journal.try_acquire_turn_lease()?;
                    child
                        .continue_events_cancellable(&expected, &child_cancellation, &mut on_event)
                        .await
                } else {
                    child
                        .chat_events_cancellable(&prompt, &child_cancellation, &mut on_event)
                        .await
                }
            });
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
            let outcome = match wake {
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
            };
            drop(child_future);
            let _ = child.flush_child_delta();
            match append_error {
                Some(err) => Err(err.into()),
                None => outcome,
            }
        };
        if let Some(peer) = &child.peer {
            peer.close();
        }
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

        // The child's own terminal wins a race against a late cancellation.
        let rows = child.journal.evidence_events();
        let (status, error_kind, mut error) =
            match (&outcome, terminal_reason.as_deref()) {
                (Ok(()), Some("done")) => ("completed", None, None),
                (Ok(()), Some("budget")) => (
                    "aborted",
                    Some(ToolErrorKind::Constraint),
                    Some(child_budget_stop(
                        &rows,
                        child_turn_id.as_deref(),
                        steps_cap,
                    )),
                ),
                (Ok(()), _) if deadline_fired => (
                    "aborted",
                    Some(ToolErrorKind::Timeout),
                    Some(format!(
                "{}; the child turn was stopped and its partial work is in the child journal",
                super::subagents::watchdog::budget_deadline_error(timeout_s.unwrap_or_default())
            )),
                ),
                (Ok(()), _) if parent_stopped => (
                    "aborted",
                    Some(ToolErrorKind::Cancelled),
                    Some(SUBAGENT_CANCELLED_BY_PARENT.into()),
                ),
                (Ok(()), _) => (
                    "aborted",
                    Some(ToolErrorKind::Cancelled),
                    Some(SUBAGENT_CHILD_INTERRUPTED.into()),
                ),
                // A failed child does not invalidate independent siblings.
                (Err(error), _) => (
                    "failed",
                    Some(ToolErrorKind::Constraint),
                    Some(format!("subagent turn failed: {error}")),
                ),
            };
        // Keep the failure authoritative, but share the same bounded receipt
        // references with the parent, live observers and journal replay.
        if let (Some(reason), Some(turn)) = (&mut error, child_turn_id.as_deref()) {
            if let Some(summary) = partial_evidence(&rows, turn) {
                reason.push('\n');
                reason.push_str(&summary);
            }
        }
        let report = final_text
            .filter(|text| !text.trim().is_empty() && status != "failed")
            .map(cap_child_report);
        let report_ok = (status != "failed").then_some(status == "completed" && report.is_some());
        let mut finish = finish_row_with_status(
            SubagentFinishRow {
                handle: handle.clone(),
                result: report.clone(),
                report_path: None,
                error: error.clone(),
                requests: None,
                report_ok,
            },
            status,
        );
        finish["call_id"] = json!(envelope.call_id);
        finish["name"] = json!(name);
        finish["group_id"] = json!(group_id);
        finish["child_session_id"] = json!(child_sid);
        {
            let Parent { journal, emit } = &mut *sink.lock().unwrap();
            journal.emit("subagent_finish", finish)?;
            emit(EngineEvent::SubagentFinish {
                call_id: envelope.call_id.clone(),
                handle: handle.clone(),
                name: name.clone(),
                group_id: group_id.clone(),
                child_session_id: child_sid.clone(),
                status: status.into(),
                report_ok,
                error: error.clone(),
            });
        }
        let (tool_status, text) = match (error, report) {
            (None, report) => (ToolStatus::Succeeded, report.unwrap_or_default()),
            (Some(reason), _) if status == "failed" => (ToolStatus::Failed, reason),
            (Some(mut reason), partial) => {
                if let Some(text) = partial {
                    reason.push_str("\n\n");
                    reason.push_str(&text);
                }
                (ToolStatus::Aborted, reason)
            }
        };
        let mut result = ToolResult::new(&envelope, tool_status, true, text);
        result.error_kind = error_kind;
        result.meta = json!({
            "subagent_handle":handle, "name":name, "group_id":group_id, "child_session_id":child_sid,
        });
        Ok(result)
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
fn live_and_spawned(events: &[crate::journal::JournalEvent]) -> (usize, usize) {
    let mut spawned = BTreeSet::new();
    let mut finished = BTreeSet::new();
    for event in events {
        match event.kind() {
            Some("subagent_spawn") => {
                if let Some(handle) = event.get("handle").and_then(Value::as_str) {
                    spawned.insert(handle);
                    finished.remove(handle);
                }
            }
            Some("subagent_finish") => {
                if let Some(handle) = event.get("handle").and_then(Value::as_str) {
                    finished.insert(handle);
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
    machine_files: bool,
) -> String {
    let mut prompt = format!(
        "<subagent-contract>\nObjective: {objective}\nDeliverable: {deliverable}\n\
         Budget: max_steps {steps_cap} (model iterations, each may use several tools)"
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
    prompt.push_str("\nUse list_dir or glob to discover unfamiliar paths before reading. Reuse earlier results and request only missing ranges. After a missing path, check the listing instead of guessing variants.");
    if machine_files {
        prompt.push_str(if can_write {
            "\nMode: READWRITE — local file tools only. Changes are journaled. No exec."
        } else {
            "\nMode: READONLY — inspect files only. No write, edit or exec."
        });
        prompt.push_str(
            "\nFor an assigned local absolute path, pass it directly as path. For glob or grep, \
             set path to the assigned directory and use a relative pattern. Omitting path searches \
             the starting project only. Protected locations and links remain excluded.\n\
             </subagent-contract>\n\n",
        );
    } else if can_write {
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

/// An inherited request or time limit can stop a child well before its step cap.
/// Only the current turn's budget row can identify the exhausted limit.
fn child_budget_stop(
    rows: &[crate::journal::JournalEvent],
    turn: Option<&str>,
    steps_cap: i64,
) -> String {
    let budget = turn.and_then(|id| {
        rows.iter()
            .rev()
            .take_while(|row| row.kind() != Some("turn_start"))
            .find(|row| row.kind() == Some("budget"))
            .filter(|row| row.get("turn_id").and_then(Value::as_str) == Some(id))
    });
    let limit = match budget.and_then(|row| row.get("axis")?.as_str()) {
        Some("tokens") => {
            let counts = budget.and_then(|row| {
                Some((
                    row.get("tokens_used")?.as_u64()?,
                    row.get("max_tokens")?.as_u64()?,
                ))
            });
            if let Some((used, max)) = counts {
                return format!(
                    "{}. This limit counts input and output across all requests, including tool definitions. A lower cap cannot help. For a shorter report, specify its length in deliverable. The child stopped. Check its journal before retrying.",
                    super::subagents::watchdog::budget_tokens_error(used, max)
                );
            }
            "token budget".to_owned()
        }
        Some("steps") => format!("steps budget ({steps_cap} model iterations)"),
        Some("requests") => "request budget".to_owned(),
        Some("wall_time") => "wall-clock time limit".to_owned(),
        _ => "turn budget".to_owned(),
    };
    format!(
        "subagent turn hit its {limit} before completing its report. \
         Its partial work is in the child journal."
    )
}

/// The parent can locate receipts via the spawn's child_session_id and row
/// numbers. Never forward tool output, arguments or provider-supplied IDs.
fn partial_evidence(rows: &[crate::journal::JournalEvent], turn: &str) -> Option<String> {
    let start = rows.iter().rposition(|r| r.kind() == Some("turn_start"))?;
    if rows[start].get("turn_id")?.as_str()? != turn {
        return None;
    }
    let mut results = 0;
    let mut succeeded = 0;
    let mut errors = 0;
    let mut recent = Vec::new();
    for row in rows[start..].iter().rev() {
        match row.kind() {
            Some("provider_error") => errors += 1,
            Some("tool_result") => {
                results += 1;
                let status = row.get("status").and_then(Value::as_str).unwrap_or("");
                if status == "succeeded" {
                    succeeded += 1;
                }
                if recent.len() < 4 {
                    let Some(n) = row.n() else { continue };
                    let tool = row
                        .get("tool")
                        .or_else(|| row.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let label = match tool {
                        "read" | "list_dir" | "glob" | "grep" | "exec" | "write" | "edit"
                        | "load_skill" => tool,
                        _ => "tool",
                    };
                    let outcome = match status {
                        "succeeded" | "failed" | "not_executed" | "uncertain" | "aborted"
                        | "denied" | "rejected" | "running" => status,
                        _ => "other",
                    };
                    recent.push(format!("#{n} {label} {outcome}"));
                }
            }
            _ => {}
        }
    }
    if results == 0 && errors == 0 {
        return None;
    }
    let mut summary = format!(
        "Partial child turn, objective unverified. Tool results: {results} ({succeeded} succeeded). Provider errors: {errors}."
    );
    if !recent.is_empty() {
        summary.push_str(" Latest child journal rows first: ");
        summary.push_str(&recent.join(", "));
        summary.push_str(". Verify effects before repeating actions.");
    }
    Some(summary)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::{CapabilityStore, CapsOptions};
    use crate::journal::Journal;
    use crate::provider::ProviderClient;
    use crate::tools::FsTool;
    use crate::Engine;
    use std::sync::Arc;
    use tempfile::tempdir;

    #[test]
    fn child_budget_names_only_the_recorded_limit_for_this_turn() {
        let home = tempdir().unwrap();
        let mut journal = Journal::new(home.path(), "child").unwrap();
        journal
            .emit("turn_start", json!({"turn_id":"old"}))
            .unwrap();
        journal
            .emit("budget", json!({"turn_id":"old","axis":"steps"}))
            .unwrap();
        journal
            .emit("turn_end", json!({"turn_id":"old","reason":"budget"}))
            .unwrap();
        journal
            .emit("turn_start", json!({"turn_id":"current"}))
            .unwrap();
        let reason = |journal: &Journal, turn| child_budget_stop(journal.events(), turn, 50);
        assert!(reason(&journal, Some("old")).contains("turn budget"));
        assert!(reason(&journal, Some("current")).contains("turn budget"));
        for (axis, expected) in [
            ("requests", "request budget"),
            ("wall_time", "wall-clock time limit"),
            ("tokens", "token budget"),
            ("steps", "steps budget (50 model iterations)"),
            ("unknown", "turn budget"),
        ] {
            journal
                .emit("budget", json!({"turn_id":"current","axis":axis}))
                .unwrap();
            let message = reason(&journal, Some("current"));
            assert!(message.contains(expected), "{message}");
            assert!(reason(&journal, Some("other")).contains("turn budget"));
            assert!(reason(&journal, None).contains("turn budget"));
        }
    }

    #[test]
    fn partial_evidence_is_bounded_and_scoped_to_the_current_child_turn() {
        let home = tempdir().unwrap();
        let mut journal = Journal::new(home.path(), "child").unwrap();
        journal
            .emit("turn_start", json!({"turn_id":"old"}))
            .unwrap();
        journal
            .emit("tool_result", json!({"status":"succeeded","tool":"write"}))
            .unwrap();
        journal
            .emit("turn_end", json!({"turn_id":"old","reason":"done"}))
            .unwrap();
        journal
            .emit("turn_start", json!({"turn_id":"current"}))
            .unwrap();
        assert!(partial_evidence(journal.events(), "current").is_none());
        assert!(partial_evidence(journal.events(), "old").is_none());
        for _ in 0..5 {
            journal
                .emit(
                    "tool_result",
                    json!({"tool":"read","status":"failed","text":"private"}),
                )
                .unwrap();
        }
        journal
            .emit(
                "tool_result",
                json!({
                    "name":"private", "status":"private", "call_id":"private", "text":"private",
                }),
            )
            .unwrap();
        let summary = partial_evidence(journal.events(), "current").unwrap();
        assert!(summary.contains("Tool results: 6 (0 succeeded)"));
        assert_eq!(summary.matches('#').count(), 4);
        assert!(summary.contains("#9 tool other, #8 read failed"));
        assert!(!summary.contains("private"));
    }

    #[test]
    fn prepare_spawn_propagates_settings_home_session_effort_and_caps() {
        let home = tempdir().unwrap();
        let settings_home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let journal = Journal::new(home.path(), "parent-session").unwrap();
        let host_journal = Arc::new(std::sync::Mutex::new(
            Journal::new(home.path(), "parent-session").unwrap(),
        ));
        let fs = FsTool::new(workspace.path()).unwrap();
        let host = crate::tools::runtime::RuntimeToolHost::for_project(
            host_journal,
            fs.clone(),
            "parent-session",
        );
        let client = ProviderClient::new("http://127.0.0.1:0", "");
        let store = Arc::new(
            CapabilityStore::open(home.path(), "http://127.0.0.1:0", CapsOptions::default())
                .unwrap(),
        );
        let mut engine = Engine::with_parts(journal, fs, client, Box::new(host), "claude-sonnet-4")
            .with_subagents(true)
            .with_settings_home(settings_home.path())
            .with_session_effort(Some("high"));
        engine.set_capabilities(store.clone());

        let call = ToolCall {
            id: "call-spawn-1".into(),
            name: "spawn".into(),
            arguments: json!({
                "objective": "inspect module",
                "deliverable": "short summary",
                "task": "read README",
                "mode": "ro",
            }),
            provider_index: 0,
            args_repaired: false,
            error: None,
            provider_id: None,
        };
        let mut events = Vec::new();
        let pending = engine
            .prepare_spawn(&call, "turn-1", "group-1", None, &mut |ev| events.push(ev))
            .unwrap();
        let Pending::Run(child) = pending else {
            panic!("expected Pending::Run");
        };
        assert_eq!(
            child.engine.settings_home.as_deref(),
            Some(settings_home.path())
        );
        assert_eq!(child.engine.session_effort.as_deref(), Some("high"));
        assert!(
            child
                .engine
                .caps
                .as_ref()
                .is_some_and(|c| Arc::ptr_eq(c, &store)),
            "child engine must share parent's capability store"
        );
    }
}

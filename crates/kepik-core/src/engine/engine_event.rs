use crate::engine::recovery::RecoveryRecord;
use crate::provider::ProviderEvent;
use crate::tools::ToolResult;
use kepik_types::ContextUsage;
use serde_json::Value;

/// Turn-phase vocabulary for the observation layer (H1, engine hardening).
///
/// Twelve variants, derived never authoritative: no control-flow decision may
/// read a phase value — the loop keeps reading the journal, cancellation
/// flags, budget, and steering port exactly as before. Phases are pure
/// observations over durable rows, emitted only at witness points with a
/// [`PhaseObservation::journal_n`] equal to the dense durable-row count at
/// emission time.
///
/// Vocabulary deviations from the M7 plan text (U-E: bound for building,
/// ratified as gate-record/known-difference entries at gate time):
/// - no `Gate` variant (gates occur inside `Execute`/dispatch, witnessed by
///   `approve_request`/`approve_response` when one fires);
/// - `Receipt` is a per-sibling sub-phase of `Execute` carried by
///   [`PhaseObservation::receipt_count`], not a variant;
/// - `ReviewDeepThink` is reserved and never emitted until its gate;
/// - `Idle` is the construction/reopen projection state ([`project_phase`]
///   returns it when no start-of-turn row has been journaled); live turns
///   never emit it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnPhase {
    Idle,
    Starting,
    Boundary,
    Preparing,
    Streaming,
    Finalizing,
    ToolBatch,
    Execute,
    ReviewDeepThink,
    Closing,
    Complete,
    Failed,
}

impl TurnPhase {
    /// Every variant, for exhaustiveness checks at consumer boundaries.
    pub const ALL: [TurnPhase; 12] = [
        TurnPhase::Idle,
        TurnPhase::Starting,
        TurnPhase::Boundary,
        TurnPhase::Preparing,
        TurnPhase::Streaming,
        TurnPhase::Finalizing,
        TurnPhase::ToolBatch,
        TurnPhase::Execute,
        TurnPhase::ReviewDeepThink,
        TurnPhase::Closing,
        TurnPhase::Complete,
        TurnPhase::Failed,
    ];

    /// Stable snake_case vocabulary shared with wire consumers and gate
    /// records. `engine_event.rs` is the single source.
    pub fn as_str(self) -> &'static str {
        match self {
            TurnPhase::Idle => "idle",
            TurnPhase::Starting => "starting",
            TurnPhase::Boundary => "boundary",
            TurnPhase::Preparing => "preparing",
            TurnPhase::Streaming => "streaming",
            TurnPhase::Finalizing => "finalizing",
            TurnPhase::ToolBatch => "tool_batch",
            TurnPhase::Execute => "execute",
            TurnPhase::ReviewDeepThink => "review_deep_think",
            TurnPhase::Closing => "closing",
            TurnPhase::Complete => "complete",
            TurnPhase::Failed => "failed",
        }
    }
}

/// One phase observation over the durable journal (H1).
///
/// `journal_n` is the journal's dense row count at emission time, so
/// `kinds[0..journal_n]` contains the phase's witness row(s). `receipt_count`
/// is the running number of durable `tool_result` rows in the open turn: it
/// advances with each receipt (the `Execute` sibling sub-phase) and is zero
/// before the first receipt ("zero otherwise").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhaseObservation {
    pub phase: TurnPhase,
    pub journal_n: u64,
    pub receipt_count: u64,
}

/// F6a4 — which durable witness a [`EngineEvent::ProviderContext`] frame
/// follows. The wire keeps the journal vocabulary, so a client correlates a
/// frame with the row that made it true.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderContextStage {
    /// The durable `provider_request` row exists: this attempt started, so any
    /// observation of an earlier attempt is no longer current.
    Request,
    /// The durable `provider_done` row exists: this attempt's observation is
    /// complete.
    Done,
}

impl ProviderContextStage {
    /// Stable vocabulary shared with the journal kinds and the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderContextStage::Request => "provider_request",
            ProviderContextStage::Done => "provider_done",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum EngineEvent {
    TurnStarted {
        turn_id: String,
        /// Durable row-count boundary immediately after the `turn_start` row
        /// that the engine appends next. Live frames carry this context-only
        /// fence without advancing the client's transcript replay cursor.
        context_boundary_n: u64,
    },
    Phase(PhaseObservation),
    /// Live provider backoff for the current request, never transcript content.
    ProviderRetry {
        retry_n: u64,
        class: &'static str,
        status: Option<u16>,
        attempt: u32,
        delay_ms: u64,
    },
    UserAccepted {
        text: String,
        /// Durable journal row accepted for this prompt. The daemon exposes
        /// this on the live frame so clients can correlate the chat ack with
        /// replay without pairing by prompt text.
        event_n: u64,
    },
    Provider(ProviderEvent),
    /// Reasoning as the service sends it. `summary` tells its own public
    /// summary from the raw text of the model.
    ReasoningDelta {
        request_id: String,
        text: String,
        summary: bool,
        /// Since the first reasoning of this request.
        elapsed_ms: u64,
    },
    /// F6a4 — the request-scoped context observation of the CURRENT attempt,
    /// witness-durable-then-emit like [`EngineEvent::Phase`]: the durable row
    /// named by `stage` is written first. Purely observational: no control-flow
    /// decision reads it.
    ProviderContext {
        stage: ProviderContextStage,
        request_id: String,
        turn_id: String,
        /// Dense durable order of the request row this observation belongs to.
        /// This is an internal freshness watermark, not the TUI transcript
        /// replay cursor; live context frames must never advance that cursor.
        context_n: u64,
        /// Durable user row whose images could not all fit on first dispatch.
        /// Only a request can report this, never its completion or a retry.
        omitted_input_media_n: Option<u64>,
        /// Exact leading image count when the retained suffix is known.
        input_image_omission: Option<kepik_types::InputImageOmission>,
        /// The model this attempt dispatched.
        model: String,
        /// The window the boundary froze for this request at dispatch. `None`
        /// means unknown for this request — never an estimate, never a limit
        /// borrowed from another endpoint, credential, model, or route.
        context_window: Option<u64>,
        /// The reported input of THIS attempt. `None` on the start frame and on
        /// a completion whose provider reported no input at all.
        context_usage: Option<ContextUsage>,
    },
    ToolCall {
        call_id: String,
        name: String,
        arguments: Value,
    },
    ToolResult(ToolResult),
    /// A complete, already journaled session checklist and its public notes.
    PlanUpdated(Value),
    SteeringInjected {
        event_n: Option<u64>,
        qid: String,
        text: String,
        seam: String,
    },
    AssistantDelta {
        text: String,
    },
    AssistantCommitted {
        text: String,
    },
    /// P4 — an ENGINE-emitted announcement (anti-ceremony law: never a model
    /// tool call). The durable kind `"note"` row `{"text": ...}` is written
    /// first; this event is its witness-durable-then-emit twin, mirroring
    /// [`EngineEvent::Phase`]. Note rows are phase-neutral: the H1 reducer's
    /// default arm leaves phase and receipt_count untouched. Distinct from the
    /// model-called `note` TOOL shape (`{items}`), which has no Rust surface.
    Note {
        text: String,
    },
    /// DeepThink vNext telemetry, emitted only after its `dt_*` row is durable.
    /// This is not assistant text and must not advance a transcript cursor.
    DeepThink(DeepThinkEvent),
    /// B4(b4): an engine-owned child was spawned and its `subagent_spawn` row
    /// is durable. The daemon projects this onto the live wire; the journal
    /// row remains the authority.
    SubagentSpawn {
        handle: String,
        call_id: String,
        name: String,
        group_id: String,
        child_session_id: String,
        task: String,
        objective: String,
        deliverable: String,
        /// The model the child turn runs. The durable row records it, so the
        /// live frame must too: a client that reconnects would otherwise see a
        /// different set of facts from the one it saw live.
        model: String,
        mode: String,
        max_steps: i64,
        timeout_s: Option<f64>,
        max_tokens: Option<u64>,
    },
    /// B4(b6): an engine-owned child advanced a step or reported usage. The
    /// `subagent_progress` row is durable in the parent journal, so the live
    /// counters and the replayed ones agree; the child's own journal stays the
    /// authority for its internals.
    SubagentProgress {
        handle: String,
        child_session_id: String,
        step_n: u32,
        tokens_used: u64,
        status: String,
        active_tool: Option<String>,
    },
    /// B4(b4): an engine-owned child reached its one terminal `subagent_finish`
    /// row. `status` is the tool-facing outcome (`completed` | `failed` |
    /// `aborted`), never a success claim for a stopped child.
    SubagentFinish {
        handle: String,
        call_id: String,
        name: String,
        group_id: String,
        child_session_id: String,
        status: String,
        report_ok: Option<bool>,
        error: Option<String>,
    },
    /// Reports the engine collected before the final answer, without a
    /// `wait_agent` call. Their text stays in the journal row.
    SubagentReports {
        ids: Vec<String>,
        names: Vec<String>,
    },
    /// A bounded public note queued between two live siblings.
    SubagentMessage {
        group_id: String,
        from_handle: String,
        to_handle: String,
        from_name: String,
        to_name: String,
        text: String,
    },
    Error {
        message: String,
        provider_code: Option<String>,
        http_status: Option<u16>,
        stage: crate::engine_error::ErrorStage,
        classification: crate::engine_error::ErrorClassification,
        /// Same durable identity when the terminal is seen again on attach.
        journal_n: Option<u64>,
    },
    TurnEnded {
        reason: String,
        /// Same limit as the durable turn_end row. Absent for other terminals.
        axis: Option<&'static str>,
    },
}

/// One ordered DeepThink vNext observation. The schema is `kepik.deepthink.v1`
/// and the payload is the durable `dt_*` row itself, so a cold replay of the
/// journal reproduces exactly what the live stream saw.
#[derive(Debug, Clone, PartialEq)]
pub struct DeepThinkEvent {
    /// The five-phase controller phase label (`frame`, `research`, `imagine`,
    /// `falsify`, `synthesize`) or `reroute`.
    pub phase: String,
    /// The `dt_*` row kind (`dt_phase`, `dt_route`, `dt_candidate`, ...).
    pub kind: String,
    /// Run identity (`dt_<digest>`); stable across a resume of the same run.
    pub run: String,
    /// Wire schema version, pinned so a consumer can refuse a future shape.
    pub schema: &'static str,
    /// Payload object exactly as journaled.
    pub payload: Value,
}

/// The pinned DeepThink event schema. Bump only with a migration note.
pub const DEEPTHINK_EVENT_SCHEMA: &str = "kepik.deepthink.v1";

impl DeepThinkEvent {
    /// Build from a journaled `dt_*` payload. The phase falls back to the
    /// payload's own `phase` field, and to `synthesize`, only for malformed
    /// rows that escaped the controller.
    pub fn from_payload(payload: Value) -> Self {
        let phase = payload
            .get("phase")
            .and_then(Value::as_str)
            .unwrap_or("synthesize")
            .to_owned();
        let kind = payload
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("dt_phase")
            .to_owned();
        let run = payload
            .get("run")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        Self {
            phase,
            kind,
            run,
            schema: DEEPTHINK_EVENT_SCHEMA,
            payload,
        }
    }
}

/// Pure observation reducer over journal suffixes (H1): any crash suffix
/// yields the state it entered, re-derived from the same durable witnesses
/// the live emissions use. Mirrors [`RecoveryRecord`] row access.
///
/// RAM-only sub-states are not durably reconstructible: `Boundary` and
/// `Preparing` share the `Starting` prefix (the seam evaluation and the
/// pre-request decision journal nothing of their own), and the `Execute`
/// entry is durable only once the first action/receipt settles. The reducer
/// therefore returns the earliest witness-guaranteed state at each durable
/// prefix — exactly the first frame a live turn emits at that count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhaseProjection {
    phase: TurnPhase,
    journal_n: u64,
    receipt_count: u64,
}

impl Default for PhaseProjection {
    fn default() -> Self {
        Self::idle()
    }
}

impl PhaseProjection {
    /// The entered phase at this durable prefix.
    pub fn phase(&self) -> TurnPhase {
        self.phase
    }

    /// Dense durable-row count this projection was reduced over.
    pub fn journal_n(&self) -> u64 {
        self.journal_n
    }

    /// Durable `tool_result` rows in the open turn.
    pub fn receipt_count(&self) -> u64 {
        self.receipt_count
    }

    /// The state a just-constructed/reopened engine observes when no
    /// start-of-turn row has been journaled yet.
    pub(crate) fn idle() -> Self {
        Self {
            phase: TurnPhase::Idle,
            journal_n: 0,
            receipt_count: 0,
        }
    }

    /// A projection equivalent to one live emission, for boundary-agreement
    /// checks (`project_phase` must reconstruct every observed frame).
    #[cfg(test)]
    pub(crate) fn from_observation(observation: PhaseObservation) -> Self {
        Self {
            phase: observation.phase,
            journal_n: observation.journal_n,
            receipt_count: observation.receipt_count,
        }
    }

    /// Fold one durable row into the projection.
    pub(crate) fn observe<E: RecoveryRecord>(&mut self, event: &E) {
        match event.kind() {
            Some("turn_start") => {
                self.phase = TurnPhase::Starting;
                self.receipt_count = 0;
            }
            Some("user") => {
                // Steering deliveries carry `steer: true` and change no
                // phase; every other user row is the turn prompt.
                if event.get("steer").and_then(Value::as_bool) != Some(true) {
                    self.phase = TurnPhase::Starting;
                }
            }
            Some("provider_request") => self.phase = TurnPhase::Streaming,
            Some("provider_done") => self.phase = TurnPhase::Finalizing,
            Some("assistant") => {
                let has_tool_calls = event
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .is_some_and(|calls| !calls.is_empty());
                self.phase = if has_tool_calls {
                    TurnPhase::ToolBatch
                } else {
                    // A text-only assistant (final, steer-boundary, or
                    // terminal partial) leaves the terminal decided until a
                    // later `provider_request` proves continuation.
                    TurnPhase::Closing
                };
            }
            Some("action") => self.phase = TurnPhase::Execute,
            Some("tool_result") => {
                self.phase = TurnPhase::Execute;
                self.receipt_count = self.receipt_count.saturating_add(1);
            }
            Some("error") | Some("budget") => self.phase = TurnPhase::Closing,
            Some("turn_end") => {
                self.phase = if event.get("reason").and_then(Value::as_str) == Some("done") {
                    TurnPhase::Complete
                } else {
                    TurnPhase::Failed
                };
            }
            // approve_request/approve_response, provider_error/cancelled,
            // retry, steer, note, meta, … are phase-neutral durable facts.
            _ => {}
        }
        self.journal_n = self.journal_n.saturating_add(1);
    }
}

/// Reduce a journal suffix (the first `events.len()` durable rows) into the
/// phase the turn entered at that boundary. Empty/no-turn journals project
/// `Idle` — the construction/reopen observation.
pub(crate) fn project_phase<E: RecoveryRecord>(events: &[E]) -> PhaseProjection {
    let mut projection = PhaseProjection::default();
    for event in events {
        projection.observe(event);
    }
    projection
}

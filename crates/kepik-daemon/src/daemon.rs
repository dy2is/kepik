//! Loopback daemon protocol substrate.
//!
//! This crate owns the client-facing boundary. The terminal client never gets
//! a provider, engine, or journal handle; it receives snapshots and ordered
//! frames through this service. The foreground engine actor will be attached to
//! the same session registry in the next runtime slice.

use futures_util::{SinkExt, StreamExt};
use kepik_core::diagnostics::report::{build as build_report, ReportInput, ReportOutcome};
use kepik_core::engine::deepthink::{
    route_depth, AuditVerdict, Candidate, ColdRoomFalsifier, ColdRoomRequest, DeepThinkCaller,
    DepthRegime, DepthSignals, EvidenceExcerpt, EvidenceQuote,
};
use kepik_core::engine::{observed_journal_usage, planned_main_request_effort};
use kepik_core::provider::{ChatMessage, ProviderClient, ProviderEvent, ToolCall};
use kepik_core::recovery::unverified_mutation_result_sequences;
use kepik_core::tools::approval::ApprovalContext;
use kepik_core::tools::registry::{builtin_descriptors_for_access, EffectsScope, ToolGates};
use kepik_core::tools::scratch_cas::{ScratchLimits, SessionScratch};
use kepik_core::tools::WorkspaceAccess;
use kepik_core::tools::{PolicyContext, ToolErrorKind, ToolHost};
use kepik_core::{
    recover_events, ApprovalBroker, ApprovalDecision, Engine, EngineEvent, FsTool, Journal, McpHub,
    QuestionBroker, QuestionRequest, QuestionResolution, QuestionResolved, RuntimeToolHost,
    ToolCallEnvelope, ToolResult, ToolStatus, TurnCancellation,
};
use kepik_types::{
    DaemonVersion, EvidenceKind, GateKind, PendingGate, RpcRequest, RpcResponse, ServerFrame,
    SessionSnapshot, SessionSummary, SubagentProgressEvent, SubagentReportEnvelope,
    SubagentSpawnEvent, WireEvent,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_tungstenite::{
    accept_async_with_config,
    tungstenite::{protocol::WebSocketConfig, Bytes, Message},
    WebSocketStream,
};

use crate::actor::{
    ActiveTurn, ActorSnapshot, DrainOutcome, QueueItem, ReplayBatch, RunningFlagGuard,
    SessionActor, SessionActorCommand, SessionActorHandle,
};
use crate::catalog::ModelCatalog;
use crate::config::{
    configured_default_model_from, is_real_model_id, known_models_from_sessions,
    requested_model_or_default, require_real_model, DaemonConfig, EffectsPosture,
};
use crate::connection::{
    enqueue_socket_message, enqueue_socket_message_with_timeout, ConnectionMembership,
    CONNECTION_OUTBOX_CAPACITY, CONNECTION_WRITE_TIMEOUT,
};
use crate::diagnostics;
use crate::objective::{
    objective_reconciliations_from_events, ActiveObjective, ObjectiveReconciliationRecord,
};
use crate::wire::{
    attach_result, current_context_projection, durable_live_tail, event_to_wire, invalid,
    journal_replay, parse_subagent_steer_payload, session_id_from, summary_from_journal,
    unix_seconds, ComposerMetadata, StreamSpooler,
};

pub(crate) const MAX_WEBSOCKET_MESSAGE_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const HISTORY_PAGE_LIMIT: u64 = 200;
const PING_INTERVAL: std::time::Duration = std::time::Duration::from_secs(20);
/// Deadline for the best-effort `resync_required` marker delivered to a
/// lagging client before its socket is closed for replay recovery. A client
/// slow enough to lag the broadcast likely has a full outbox, so this is far
/// below the regular write timeout.
const RESYNC_MARKER_DEADLINE: std::time::Duration = std::time::Duration::from_millis(250);
/// Maximum concurrent off-loop `models` requests per connection. Further
/// requests are refused instead of queueing unbounded provider fetches.
pub(crate) const MAX_INFLIGHT_MODEL_REQUESTS: usize = 2;
// One metadata scan and one phrase lookup can overlap without occupying
// the connection's catalog and account management slots.
const MAX_INFLIGHT_LIBRARY_REQUESTS: usize = 2;
/// Budget for closing connected sockets after the actor drain. The turn
/// deadline may already have elapsed when the drain ends, so socket closure
/// gets its own window.
pub(crate) const CONNECTION_CLOSE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
/// Error code for a mutating RPC sent on a socket not attached to its session.
pub(crate) const NOT_ATTACHED_CODE: &str = "not_attached";
/// RPCs that mutate a session. Over a socket they require that socket to be
/// attached to the target session.
pub(crate) const SESSION_MUTATING_METHODS: &[&str] = &[
    "chat",
    "override_refusal",
    "fork_at_turn",
    "edit_turn",
    "queue",
    "queue_edit",
    "queue_cancel",
    "interrupt",
    "approve",
    "answer",
    "model",
    "reasoning",
    "permissions",
    "set_session_permissions",
    "recover",
    "subagent_spawn",
    "subagent_steer",
    "subagent_progress",
    "subagent_report",
];
/// Monotonic component of one-shot override submission ids minted by the
/// daemon and deduplicated inside the session actor.
static OVERRIDE_SUBMISSION_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
const SWARM_RPC_METHODS: &[&str] = &[
    "subagent_spawn",
    "subagent_steer",
    "subagent_progress",
    "subagent_report",
];
pub(crate) const READ_ONLY_SLICE_CODE: &str = "read_only_slice";

mod admin_session;
mod attachments_rpc;
mod permissions;
mod providers_rpc;
mod reasoning;
mod settings;
mod subagent_thread;

/// One synchronous start. The journal and the exact operation validated
/// against it move together into the worker setup, never across an await.
pub(crate) struct TurnAdmission<'a> {
    session_id: &'a str,
    continuation: Option<String>,
    promoting_qid: Option<&'a str>,
    journal: Journal,
    meta: Map<String, Value>,
    pub(crate) ended_at_usage_limit: bool,
}

#[derive(Clone)]
pub struct Daemon {
    // Only the private, one-client Windows transport sets this field.
    admin_session: Option<String>,
    settings: Arc<settings::Settings>,
    pub(crate) config: DaemonConfig,
    pub(crate) sessions: Arc<RwLock<BTreeMap<String, SessionSummary>>>,
    session_actors: Arc<Mutex<BTreeMap<String, SessionActorHandle>>>,
    next_actor_generation: Arc<Mutex<u64>>,
    #[cfg(test)]
    actor_creation_barrier: Option<Arc<std::sync::Barrier>>,
    /// Test fixture hook after each accepted replay batch.
    #[cfg(test)]
    after_replay_snapshot: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Inert guard control for refusal after a socket has captured replay data.
    #[cfg(test)]
    replay_dispatch_refused: Arc<AtomicBool>,
    #[cfg(test)]
    native_responses_fixture: Option<Arc<native_route_fixture_tests::NativeResponsesFixture>>,
    /// Test-only failpoint: the next queue row of this kind fails to append.
    #[cfg(test)]
    pub(crate) queue_fault: Arc<Mutex<Option<String>>>,
    #[cfg(test)]
    steering_claim_barrier: Arc<Mutex<Option<SteeringClaimBarrier>>>,
    pub(crate) event_tx: broadcast::Sender<WireEvent>,
    session_event_txs: Arc<Mutex<BTreeMap<String, broadcast::Sender<WireEvent>>>>,
    running_streams: crate::wire::RunningStreams,
    session_summary_cache: Arc<Mutex<BTreeMap<String, CachedSessionSummary>>>,
    #[cfg(test)]
    actor_idle_timeouts: Option<(std::time::Duration, std::time::Duration)>,
    pub(crate) event_seq: Arc<Mutex<BTreeMap<String, u64>>>,
    pending_gates: Arc<Mutex<BTreeMap<String, PendingGate>>>,
    /// Bound approval metadata (context + digest) for pending approvals issued
    /// by a bound `ApprovalBroker`, so `apply_gate_decision` responds via
    /// `respond_bound` with freshly revalidated executor context.
    bound_approvals: Arc<Mutex<BTreeMap<String, BoundApprovalBinding>>>,
    approval_brokers: Arc<Mutex<BTreeMap<String, ApprovalBroker>>>,
    /// One clarification broker per session. It owns the question budget, the
    /// unattended rule, the 90 s deadline, and the `ask_*`/`clarification`/
    /// `assumption` rows. Asks never route through the approval broker.
    question_brokers: Arc<Mutex<BTreeMap<String, QuestionBroker>>>,
    session_allowlist: Arc<Mutex<BTreeMap<String, BTreeSet<String>>>>,
    connections: Arc<ConnectionMembership>,
    model_catalog: Arc<ModelCatalog>,
    mcp_hub: Arc<Mutex<McpHubCache>>,
    /// Session IDs currently locked in a DeepThink thinking / exploration phase
    /// (`EffectsScope::None` enforced).
    deepthink_thinking_locks: Arc<Mutex<BTreeMap<String, bool>>>,
    /// Trusted read-only DeepThink adapters (caller + cold-room falsifier),
    /// installed only by the explicit w33 opt-in. Default `None` keeps every
    /// deepthink-enabled turn on the existing daemon telemetry shim.
    deepthink_adapters: Arc<Mutex<Option<DeepThinkAdapterPair>>>,
    draining: Arc<AtomicBool>,
    /// Latched shutdown signal for the socket loops. A `watch` receiver sees
    /// the state even when it starts polling after the signal was sent.
    shutdown_connections: Arc<tokio::sync::watch::Sender<bool>>,
    /// Latched request for a graceful daemon shutdown. The `shutdown` RPC sets
    /// it; the serve loop breaks its accept select and reuses the normal drain
    /// path. Distinct from `shutdown_connections`, which tears down sockets
    /// only after the actor drain.
    shutdown_requested: Arc<tokio::sync::watch::Sender<bool>>,
    active_connections: Arc<tokio::sync::Notify>,
}

/// Live evidence capture for the existing read-only provider loop. This does
/// not claim to run the core candidate/falsifier controller.
struct LiveDeepThink {
    scratch: SessionScratch,
    journal: Journal,
    depth: DepthRegime,
    complexity: u8,
    configured_depth: u8,
    remaining: usize,
    digests: std::collections::BTreeSet<String>,
    started: std::time::Instant,
    phase: &'static str,
}

impl LiveDeepThink {
    fn emit(
        &mut self,
        daemon: &Daemon,
        session: &str,
        turn: &str,
        kind: &str,
        mut payload: Value,
    ) -> io::Result<()> {
        payload["run"] = json!(self.scratch.run_id());
        payload["turn_id"] = json!(turn);
        let row = self.journal.emit(kind, payload)?;
        if let Some(wire) = event_to_wire(
            session,
            EngineEvent::DeepThink(kepik_core::engine_event::DeepThinkEvent::from_payload(
                row.to_value(),
            )),
            &daemon.event_seq,
            Some(turn),
        ) {
            daemon.publish_live(wire);
        }
        Ok(())
    }

    fn observe(
        &mut self,
        daemon: &Daemon,
        session: &str,
        turn: &str,
        event: &EngineEvent,
    ) -> io::Result<()> {
        match event {
            EngineEvent::UserAccepted { .. } => {
                let depth = json!(self.depth);
                self.emit(daemon, session, turn, "dt_route", json!({
                    "phase": "frame", "depth": depth, "action": "route", "domain": "general",
                    "reason": "configured_minimum_and_input_size", "complexity": self.complexity,
                    "configured_depth": self.configured_depth,
                }))?;
                self.emit(daemon, session, turn, "dt_phase", json!({"phase": "frame", "depth": depth, "effects_scope": "none"}))?;
                self.emit(daemon, session, turn, "dt_budget", json!({
                    "phase": "frame", "quota_note": format!("Up to {} distinct workspace read excerpts.", self.remaining),
                    "scratch_excerpts_allowed": self.remaining,
                }))?;
                self.emit(daemon, session, turn, "dt_phase", json!({"phase": "research", "depth": depth, "effects_scope": "none"}))?;
                self.phase = "research";
                Ok(())
            }
            EngineEvent::ToolResult(result)
                if result.name == "read" && result.executed && result.status == ToolStatus::Succeeded
                    && self.remaining > 0 && !result.text.trim().is_empty() =>
            {
                // Keep only a bounded prefix of the already-sanitized tool result.
                let mut end = result.text.len().min(4096);
                while !result.text.is_char_boundary(end) {
                    end -= 1;
                }
                let text = &result.text[..end];
                let digest = kepik_core::tools::scratch_cas::sha256_hex(text.as_bytes());
                if self.digests.contains(&digest) {
                    return Ok(());
                }
                let blob = self.scratch.put_blob(text.as_bytes()).map_err(io::Error::other)?;
                self.emit(daemon, session, turn, "dt_scratch", json!({
                    "phase": "research", "path": blob.rel_path, "digest": blob.sha256,
                    "bytes": blob.size_bytes, "provenance_tag": blob.provenance_tag,
                    "call_id": result.call_id, "truncated": text.len() < result.text.len(),
                }))?;
                self.digests.insert(digest);
                self.remaining -= 1;
                Ok(())
            }
            EngineEvent::AssistantCommitted { .. } => {
                self.emit(daemon, session, turn, "dt_phase", json!({
                    "phase": "synthesize", "depth": self.depth, "effects_scope": "none",
                }))?;
                self.phase = "synthesize";
                Ok(())
            }
            EngineEvent::TurnEnded { reason, .. } => self.emit(daemon, session, turn, "dt_budget", json!({
                "phase": self.phase, "seconds_elapsed": self.started.elapsed().as_secs(),
                "scratch_excerpts_saved": self.digests.len(), "scratch_excerpts_remaining": self.remaining,
                "reason": reason,
            })),
            _ => Ok(()),
        }
    }
}

// ===========================================================================
// Trusted read-only DeepThink adapters (w33)
//
// `Engine::with_deepthink` replaces the provider/tool loop with the core
// read-only five-phase controller. The controller is driven by exactly two
// trusted adapters, installed here and only behind the explicit opt-in: a
// caller that gathers bounded workspace evidence and proposes candidate
// claims from one fresh provider request, and a cold-room falsifier that runs
// one fresh, zero-history audit request per claim. Neither adapter receives
// the engine, the tool host, or an effects scope — data in, data out.
// ===========================================================================

/// The pair the core controller consumes. Tests may install scripted adapters;
/// production installs the workspace/provider adapters built below.
type DeepThinkAdapterPair = (Arc<dyn DeepThinkCaller>, Arc<dyn ColdRoomFalsifier>);

/// Longest evidence excerpt handed to the provider or stored as scratch. The
/// controller refuses anything longer, so bound at the source.
const DEEPTHINK_EXCERPT_MAX_BYTES: usize = 4096;
/// Lines requested from each selected workspace file per research pass.
const DEEPTHINK_RESEARCH_LINES: usize = 200;
/// Maximum candidate claims parsed from one imagine reply.
const DEEPTHINK_CANDIDATES_MAX: usize = 8;
/// Maximum provider reply bytes accumulated by one controller request.
///
/// The bound is checked BEFORE each delta is appended, so a runaway reply is
/// refused rather than truncated into a plausible-looking answer.
const DEEPTHINK_PROVIDER_REPLY_MAX_BYTES: usize = 64 * 1024;
/// The fixed refusal returned when a provider reply exceeds the accumulation
/// bound. It is a constant, not a formatted message, so the reason is stable
/// across turns and models.
const DEEPTHINK_PROVIDER_REPLY_LIMIT_ERROR: &str =
    "the provider reply exceeded the DeepThink reply limit";
const DEEPTHINK_PROVIDER_REQUEST_ERROR: &str = "the DeepThink provider request failed";
const DEEPTHINK_EVIDENCE_READ_ERROR: &str = "a selected DeepThink evidence file could not be read";

const DEEPTHINK_IMAGINE_INSTRUCTIONS: &str = "You are the imagine step of a read-only reasoning pipeline. Using only the evidence excerpts, propose the strongest candidate claims worth verifying. Reply with one candidate per line in exactly this shape, one per line: `- <claim> :: <falsification criterion>`";

const DEEPTHINK_AUDIT_INSTRUCTIONS: &str = "You are a cold-room auditor. Decide from the evidence excerpts alone whether the claim is supported or refuted. Reply with exactly two lines:\nVERDICT: supported|refuted|inconclusive\nQUOTE: <a verbatim substring of one evidence excerpt that decides the claim>";

/// Deterministic per-query complexity from the prompt size. This is the same
/// bounded heuristic the daemon's live telemetry shim routes with.
fn prompt_complexity(len: usize) -> u8 {
    match len {
        0..=511 => 0,
        512..=2047 => 1,
        2048..=8191 => 2,
        _ => 3,
    }
}

/// Configured effort tier (`D0`–`D3`) as a routing floor.
fn effort_floor(effort: &str) -> u8 {
    match effort {
        "D1" => 1,
        "D2" => 2,
        "D3" => 3,
        _ => 0,
    }
}

/// One fresh, read-only provider completion. No history, no tools: the
/// controller's adapters never carry conversation state between requests.
///
/// The accumulated text is bounded: the check runs BEFORE each delta is
/// appended, so an oversized reply is refused with a fixed error instead of
/// being silently truncated into a plausible-looking answer.
async fn provider_complete(
    client: &ProviderClient,
    model: &str,
    prompt: String,
) -> Result<String, String> {
    let messages = vec![ChatMessage {
        role: "user".into(),
        content: prompt,
        ..Default::default()
    }];
    let mut stream = client
        .stream_chat(model.to_owned(), messages)
        .await
        .map_err(|_| DEEPTHINK_PROVIDER_REQUEST_ERROR.to_owned())?;
    let mut text = String::new();
    while let Some(event) = stream.next().await {
        match event.map_err(|_| DEEPTHINK_PROVIDER_REQUEST_ERROR.to_owned())? {
            ProviderEvent::Text(delta) => {
                if text.len().saturating_add(delta.len()) > DEEPTHINK_PROVIDER_REPLY_MAX_BYTES {
                    return Err(DEEPTHINK_PROVIDER_REPLY_LIMIT_ERROR.to_owned());
                }
                text.push_str(&delta);
            }
            ProviderEvent::Error(_) => return Err(DEEPTHINK_PROVIDER_REQUEST_ERROR.to_owned()),
            ProviderEvent::Done => break,
            _ => {}
        }
    }
    Ok(text)
}

/// Truncate at a UTF-8 boundary, never past the controller's excerpt ceiling.
fn bound_excerpt(text: &str) -> &str {
    let mut end = text.len().min(DEEPTHINK_EXCERPT_MAX_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Replace the absolute workspace path in a confined read's header with the
/// operator-selected relative name.
///
/// Strip the exact displayed path, not a delimiter that could occur in the
/// path itself. Discard unexpected output rather than forwarding a local path.
fn relativize_read_header(text: &str, root: &Path, relative_name: &str) -> io::Result<String> {
    let relative: PathBuf = Path::new(relative_name)
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect();
    let absolute = root.join(relative);
    let suffix = text
        .strip_prefix(absolute.to_string_lossy().as_ref())
        .filter(|suffix| suffix.starts_with("  ("))
        .ok_or_else(|| invalid(DEEPTHINK_EVIDENCE_READ_ERROR))?;
    Ok(format!("{relative_name}{suffix}"))
}

/// Read-only research/imagine caller over the operator-selected evidence.
///
/// The caller reads only the files the operator selected, with no glob or
/// fallback. Reads use the workspace capability opened at configuration
/// (`FsTool`), not the session's path. Redaction runs after the header rewrite
/// and before the excerpt byte cap, hashing, scratch storage, and provider input.
struct SelectedEvidenceDeepThinkCaller {
    reader: Arc<FsTool>,
    /// The operator's explicit, bounded, workspace-relative file selection.
    evidence_files: Vec<String>,
    effort_floor: u8,
    client: ProviderClient,
    model: String,
}

impl SelectedEvidenceDeepThinkCaller {
    fn new(
        reader: Arc<FsTool>,
        evidence_files: Vec<String>,
        effort: &str,
        base_url: &str,
        api_key: &str,
        model: &str,
    ) -> Self {
        Self {
            reader,
            evidence_files,
            effort_floor: effort_floor(effort),
            client: ProviderClient::new(base_url, api_key),
            model: model.to_owned(),
        }
    }
}

impl DeepThinkCaller for SelectedEvidenceDeepThinkCaller {
    fn depth_signals(&self, query: &str) -> DepthSignals {
        DepthSignals {
            stakes: 0,
            complexity: self.effort_floor.max(prompt_complexity(query.len())),
        }
    }

    fn research<'a>(&'a self, _query: &'a str, round: u8) -> DeepThinkFuture<'a, Vec<String>> {
        Box::pin(async move {
            if round > 0 {
                return Ok(Vec::new());
            }
            if self.evidence_files.is_empty() {
                // No selection means no evidence. There is no scan and no
                // fallback, so the run ends without evidence rather than
                // reading files the operator did not name.
                return Ok(Vec::new());
            }
            let mut excerpts = Vec::new();
            for name in self.evidence_files.clone() {
                // FsTool retains its confined, regular-file-only descriptor
                // checks. Its bounded synchronous read runs off the async
                // executor, so the controller can cancel/deadline this await.
                let reader = Arc::clone(&self.reader);
                let selected = name.clone();
                let result = tokio::task::spawn_blocking(move || {
                    let text = reader.read_file(&selected, DEEPTHINK_RESEARCH_LINES)?;
                    let relative =
                        relativize_read_header(&text, reader.workspace_root(), &selected)?;
                    let call = ToolCallEnvelope::from_provider(
                        &ToolCall {
                            id: "deepthink-research".into(),
                            name: "read".into(),
                            arguments: json!({"path": selected}),
                            provider_index: 0,
                            args_repaired: false,
                            error: None,
                            provider_id: None,
                        },
                        "deepthink-research",
                    );
                    let mut result = ToolResult::new(&call, ToolStatus::Succeeded, true, relative);
                    // Redact BEFORE truncation, hashing, scratch, or provider
                    // input, including secret spans crossing the byte limit.
                    kepik_core::tools::redact::serve_tool_result(&mut result);
                    Ok::<_, io::Error>(bound_excerpt(&result.text).to_owned())
                })
                .await
                .map_err(|_| DEEPTHINK_EVIDENCE_READ_ERROR.to_owned())?;
                let excerpt = result.map_err(|_| DEEPTHINK_EVIDENCE_READ_ERROR.to_owned())?;
                if !excerpt.trim().is_empty() {
                    excerpts.push(excerpt);
                }
            }
            Ok(excerpts)
        })
    }

    fn imagine<'a>(
        &'a self,
        query: &'a str,
        evidence: &'a [EvidenceExcerpt],
    ) -> DeepThinkFuture<'a, Vec<Candidate>> {
        Box::pin(async move {
            if evidence.is_empty() {
                return Ok(Vec::new());
            }
            let mut prompt =
                format!("{DEEPTHINK_IMAGINE_INSTRUCTIONS}\n\nQuery: {query}\n\nEvidence:\n");
            for excerpt in evidence {
                prompt.push_str(&format!("[sha256:{}] {}\n", excerpt.sha256, excerpt.text));
            }
            let reply = provider_complete(&self.client, &self.model, prompt).await?;
            Ok(parse_candidates(&reply))
        })
    }
}

/// Parse an imagine reply: one candidate per `- <claim> :: <criterion>` line.
/// Anything else is skipped — an unparsable reply proposes nothing, and the
/// run ends `unverified` rather than inventing claims.
fn parse_candidates(reply: &str) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    for line in reply.lines().map(str::trim) {
        if candidates.len() >= DEEPTHINK_CANDIDATES_MAX {
            break;
        }
        let Some(body) = line.strip_prefix("- ") else {
            continue;
        };
        let Some((claim, criterion)) = body.split_once(" :: ") else {
            continue;
        };
        let (claim, criterion) = (claim.trim(), criterion.trim());
        if claim.is_empty() || criterion.is_empty() {
            continue;
        }
        candidates.push(Candidate {
            id: format!("c{}", candidates.len() + 1),
            claim: claim.to_owned(),
            falsification_criterion: criterion.to_owned(),
            depends_on: Vec::new(),
        });
    }
    candidates
}

/// Fresh-request cold-room falsifier.
///
/// Every audit is a new, zero-history provider request carrying only the
/// packet (claim + verbatim evidence). The reply names a verdict and quotes
/// the deciding evidence verbatim; the adapter binds the quote to the digest
/// of the excerpt it came from, and the core packet re-validates that quote
/// against the digest — an invented quote becomes a durable
/// `disputed_quote_mismatch`, never a pass.
struct ProviderColdRoomFalsifier {
    client: ProviderClient,
    model: String,
}

impl ProviderColdRoomFalsifier {
    fn new(base_url: &str, api_key: &str, model: &str) -> Self {
        Self {
            client: ProviderClient::new(base_url, api_key),
            model: model.to_owned(),
        }
    }
}

impl ColdRoomFalsifier for ProviderColdRoomFalsifier {
    fn audit<'a>(&'a self, request: ColdRoomRequest<'a>) -> DeepThinkFuture<'a, AuditVerdict> {
        Box::pin(async move {
            let packet = request.packet().map_err(|error| error.to_string())?;
            let mut prompt = format!(
                "{DEEPTHINK_AUDIT_INSTRUCTIONS}\n\nClaim: {}\n\nFalsification criterion (adapter context, not evidence): {}\n\nEvidence:\n",
                packet.claim(),
                request.falsification_criterion,
            );
            for excerpt in packet.evidence() {
                prompt.push_str(&format!("[sha256:{}] {}\n", excerpt.sha256, excerpt.text));
            }
            let reply = provider_complete(&self.client, &self.model, prompt).await?;
            Ok(parse_audit(&reply, packet.evidence()))
        })
    }
}

/// Parse an audit reply into its verdict, binding the quoted text to the
/// digest of the evidence excerpt that actually contains it. A support/refute
/// whose quote is not in any excerpt keeps an empty digest so the core packet
/// classifies it as a durable quote mismatch.
fn parse_audit(reply: &str, evidence: &[EvidenceExcerpt]) -> AuditVerdict {
    let mut verdict = None;
    let mut quote = None;
    for line in reply.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("VERDICT:") {
            verdict = Some(rest.trim().to_ascii_lowercase());
        } else if let Some(rest) = line.strip_prefix("QUOTE:") {
            quote = Some(rest.trim().to_owned());
        }
    }
    let quote = quote.unwrap_or_default();
    let bound = |verbatim: String| EvidenceQuote {
        sha256: evidence
            .iter()
            .find(|source| !verbatim.trim().is_empty() && source.text.contains(&verbatim))
            .map(|source| source.sha256.clone())
            .unwrap_or_default(),
        verbatim,
    };
    match verdict.as_deref() {
        Some("supported" | "supports" | "pass" | "verified") => {
            AuditVerdict::Supports(bound(quote))
        }
        Some("refuted" | "refutes" | "fail" | "falsified") => AuditVerdict::Refutes(bound(quote)),
        _ => AuditVerdict::Inconclusive,
    }
}

/// Alias for the core caller-future type, so the adapter signatures stay
/// readable without repeating the fully-qualified `Pin<Box<dyn Future>>`.
type DeepThinkFuture<'a, T> = kepik_core::engine::deepthink::CallerFuture<'a, T>;

struct ThinkingLockGuard<'a> {
    daemon: &'a Daemon,
    session: &'a str,
}

impl Drop for ThinkingLockGuard<'_> {
    fn drop(&mut self) {
        self.daemon.set_deepthink_thinking_lock(self.session, false);
    }
}

struct ApprovalBrokerGuard<'a> {
    daemon: &'a Daemon,
    session: &'a str,
    forwarder: tokio::task::JoinHandle<()>,
}

impl Drop for ApprovalBrokerGuard<'_> {
    fn drop(&mut self) {
        self.daemon
            .approval_brokers
            .lock()
            .expect("approval broker lock poisoned")
            .remove(self.session);
        self.forwarder.abort();
    }
}

struct ConnectionGuard {
    registration: crate::connection::ConnectionRegistration,
    active_connections: Arc<tokio::sync::Notify>,
}

struct CachedSessionSummary {
    stamp: Option<(u64, Option<std::time::SystemTime>)>,
    summary: Option<SessionSummary>,
}

fn events_jsonl_stamp(session_dir: &Path) -> Option<(u64, Option<std::time::SystemTime>)> {
    let meta = std::fs::metadata(session_dir.join("events.jsonl")).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

#[derive(Default)]
struct McpHubCache {
    stamp: Option<(Option<std::time::SystemTime>, u64)>,
    hub: Option<Arc<McpHub>>,
}

fn mcp_json_stamp(kepik_home: &Path) -> Option<(Option<std::time::SystemTime>, u64)> {
    let meta = std::fs::metadata(kepik_home.join("mcp.json")).ok()?;
    Some((meta.modified().ok(), meta.len()))
}

/// Resolve the stdio MCP sandbox from the configured workspace, falling back
/// to a disposable directory when the launch directory cannot host a sandbox.
///
/// A service or scheduled task can start the daemon in a reserved directory
/// (for example `C:\Windows\System32`), and a sandbox rooted there is refused.
/// Stdio MCP must not silently disappear depending on where the daemon was
/// launched once the operator opted in, so the fallback keeps the transport
/// available without widening any boundary: the child is still bound to a
/// sandbox profile, and the fallback directory is disposable.
fn mcp_sandbox_config_for(
    workspace: Option<&Path>,
    kepik_home: &Path,
    network: kepik_core::NetworkMode,
    fallback: &Path,
) -> Option<kepik_core::SandboxConfig> {
    if let Some(workspace) = workspace {
        if let Ok(config) = kepik_core::SandboxConfig::detect(workspace, kepik_home, network) {
            return Some(config);
        }
    }
    std::fs::create_dir_all(fallback).ok()?;
    kepik_core::SandboxConfig::detect(fallback, kepik_home, network).ok()
}

#[derive(Debug, Clone)]
struct BoundApprovalBinding {
    context_digest: String,
    context: ApprovalContext,
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.active_connections.notify_waiters();
    }
}

impl Daemon {
    pub fn new(config: DaemonConfig) -> io::Result<Self> {
        config.validate_chat_scope()?;
        std::fs::create_dir_all(config.kepik_home.join("sessions"))?;
        let mcp_hub = Arc::new(Mutex::new(McpHubCache::default()));
        let (event_tx, _) = broadcast::channel(256);
        Ok(Self {
            admin_session: None,
            settings: Arc::new(settings::Settings::new(
                &config.kepik_home,
                std::env::var("KEPIK_UI_CONTROL").ok(),
            )),
            config,
            sessions: Arc::new(RwLock::new(BTreeMap::new())),
            session_actors: Arc::new(Mutex::new(BTreeMap::new())),
            next_actor_generation: Arc::new(Mutex::new(1)),
            #[cfg(test)]
            actor_creation_barrier: None,
            #[cfg(test)]
            after_replay_snapshot: None,
            #[cfg(test)]
            replay_dispatch_refused: Arc::new(AtomicBool::new(false)),
            #[cfg(test)]
            native_responses_fixture: None,
            #[cfg(test)]
            queue_fault: Arc::new(Mutex::new(None)),
            #[cfg(test)]
            steering_claim_barrier: Arc::new(Mutex::new(None)),
            event_tx,
            session_event_txs: Arc::new(Mutex::new(BTreeMap::new())),
            running_streams: Default::default(),
            session_summary_cache: Arc::new(Mutex::new(BTreeMap::new())),
            #[cfg(test)]
            actor_idle_timeouts: None,
            event_seq: Arc::new(Mutex::new(BTreeMap::new())),
            pending_gates: Arc::new(Mutex::new(BTreeMap::new())),
            bound_approvals: Arc::new(Mutex::new(BTreeMap::new())),
            approval_brokers: Arc::new(Mutex::new(BTreeMap::new())),
            question_brokers: Arc::new(Mutex::new(BTreeMap::new())),
            session_allowlist: Arc::new(Mutex::new(BTreeMap::new())),
            connections: Arc::new(ConnectionMembership::default()),
            // Unit tests never inherit a developer shell's KEPIK_BASE_URL or
            // KEPIK_API_KEY: the test-daemon policy ignores the process
            // environment, and `DaemonConfig::loopback` no longer snapshots
            // it. A test probes a provider only when it configures one.
            #[cfg(test)]
            model_catalog: Arc::new(ModelCatalog::test_daemon()),
            #[cfg(not(test))]
            model_catalog: Arc::new(ModelCatalog::default()),
            mcp_hub,
            deepthink_thinking_locks: Arc::new(Mutex::new(BTreeMap::new())),
            deepthink_adapters: Arc::new(Mutex::new(None)),
            draining: Arc::new(AtomicBool::new(false)),
            shutdown_connections: Arc::new(tokio::sync::watch::channel(false).0),
            shutdown_requested: Arc::new(tokio::sync::watch::channel(false).0),
            active_connections: Arc::new(tokio::sync::Notify::new()),
        })
    }

    pub async fn serve(self) -> io::Result<()> {
        let listener = TcpListener::bind(&self.config.bind).await?;
        self.serve_listener(listener).await
    }

    pub fn mobile_providers_from_env() -> bool {
        settings::mobile_providers_from_env(std::env::var("KEPIK_UI_CONTROL").ok().as_deref())
    }

    pub(crate) fn is_managed_conversation_cwd(&self, cwd: &str) -> bool {
        is_managed_conversation_path(
            &self.config.kepik_home,
            self.config.effects_workspace(),
            cwd,
        )
    }

    /// Warm the `/v1/models` catalog cache asynchronously in the background so
    /// the first turn has the provider's reported `context_window` without
    /// delaying daemon startup or blocking live requests.
    pub fn warm_model_catalog_in_background(&self) {
        let catalog = self.model_catalog.clone();
        let config = self.config.clone();
        tokio::spawn(async move {
            // Only provider entries enter the cache. Local names enrich the
            // discarded reply and would scan every journal before startup.
            let _ = catalog.models_result(&config, Vec::new()).await;
        });
    }

    pub async fn serve_until(
        self,
        shutdown: impl std::future::Future<Output = ()> + Send,
        drain_timeout: std::time::Duration,
    ) -> io::Result<()> {
        let listener = TcpListener::bind(&self.config.bind).await?;
        self.serve_listener_until(listener, shutdown, drain_timeout)
            .await
    }

    pub async fn serve_listener(self, listener: TcpListener) -> io::Result<()> {
        self.serve_listener_until(
            listener,
            std::future::pending(),
            std::time::Duration::from_secs(30),
        )
        .await
    }

    pub async fn serve_listener_until(
        self,
        listener: TcpListener,
        shutdown: impl std::future::Future<Output = ()> + Send,
        drain_timeout: std::time::Duration,
    ) -> io::Result<()> {
        // Observable effects posture on every real serve path (the binary and
        // integration fixtures share this single emit point).
        diagnostics::stderr(format_args!(
            "kepik-daemon effects posture: {}",
            self.config.effects_posture()
        ));
        let daemon = Arc::new(self);
        tokio::pin!(shutdown);
        // The `shutdown` RPC latches this watch; both paths share the drain
        // below so a controlled stop is identical to an external signal.
        let mut shutdown_requested = daemon.shutdown_requested.subscribe();
        loop {
            tokio::select! {
                biased;
                _ = &mut shutdown => break,
                _ = shutdown_requested.changed() => break,
                accepted = listener.accept() => {
                    let (stream, peer) = accepted?;
                    if !peer.ip().is_loopback() {
                        drop(stream);
                        continue;
                    }
                    let daemon = daemon.clone();
                    tokio::spawn(async move {
                        if let Err(error) = daemon.connection(stream).await {
                            diagnostics::stderr(format_args!("kepik-daemon connection closed: {error}"));
                        }
                    });
                }
            }
        }
        drop(listener);
        daemon.drain(drain_timeout).await
    }

    pub fn config(&self) -> &DaemonConfig {
        &self.config
    }

    async fn drain(&self, timeout: std::time::Duration) -> io::Result<()> {
        self.draining.store(true, Ordering::Release);
        let deadline = tokio::time::Instant::now() + timeout;
        let actor_hard_deadline = deadline + std::time::Duration::from_millis(250);
        let mut forced = 0_usize;
        let mut failed_passes = 0_usize;
        // An actor created while the drain was running would otherwise be
        // missed: it would keep a turn alive past the shutdown. The draining
        // flag refuses new actor creation, so re-reading the registry until it
        // stays empty proves the set is stable.
        loop {
            let actors = self
                .session_actors
                .lock()
                .expect("session actor lock poisoned")
                .values()
                .cloned()
                .collect::<Vec<_>>();
            if actors.is_empty() {
                break;
            }
            let mut drains = tokio::task::JoinSet::new();
            for actor in actors {
                drains.spawn(async move {
                    let (response, receive) = oneshot::channel();
                    tokio::time::timeout_at(actor_hard_deadline, async {
                        actor
                            .tx
                            .send(SessionActorCommand::Drain { deadline, response })
                            .await
                            .map_err(|_| {
                                io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped")
                            })?;
                        receive.await.map_err(|_| {
                            io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped")
                        })
                    })
                    .await
                    .map_err(|_| {
                        io::Error::new(io::ErrorKind::TimedOut, "session actor drain timed out")
                    })?
                });
            }
            let mut pass_failed = false;
            while let Some(result) = drains.join_next().await {
                match result {
                    Ok(Ok(DrainOutcome::Idle | DrainOutcome::Completed)) => {}
                    Ok(Ok(DrainOutcome::Forced)) => forced += 1,
                    Ok(Err(_)) | Err(_) => {
                        forced += 1;
                        pass_failed = true;
                    }
                }
            }
            if forced > 0 && tokio::time::Instant::now() >= deadline {
                break;
            }
            if pass_failed {
                failed_passes += 1;
                if failed_passes >= 2 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        }

        // Socket loops stop accepting requests only after actors have drained.
        // Their writer then flushes every frame already queued for that client.
        // A watch channel latches the state: a socket that was not waiting at
        // this instant still observes the shutdown on its next poll. This wait
        // gets its own budget: the turn deadline may already have elapsed, and
        // closing sockets still has to happen (and be observed).
        let _ = self.shutdown_connections.send(true);
        let close_deadline = tokio::time::Instant::now() + CONNECTION_CLOSE_DEADLINE;
        while self.connections.total_registered() != 0 {
            let notified = self.active_connections.notified();
            if self.connections.total_registered() == 0 {
                break;
            }
            if tokio::time::timeout_at(close_deadline, notified)
                .await
                .is_err()
            {
                break;
            }
        }

        // Shut down any cached MCP hub (and its stdio child processes) after
        // actors and connections have finished so no lingering children survive.
        let cached_hub = {
            let mut cache = self.mcp_hub.lock().expect("mcp hub cache lock poisoned");
            cache.stamp = None;
            cache.hub.take()
        };
        if let Some(hub) = cached_hub {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(3), hub.shutdown()).await;
        }

        if forced != 0 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{forced} session turn(s) did not drain cleanly"),
            ));
        }
        Ok(())
    }

    pub(crate) fn is_draining(&self) -> bool {
        self.draining.load(Ordering::Acquire)
    }

    fn refuse_if_draining(&self, request: &RpcRequest) -> Option<RpcResponse> {
        (self.is_draining()
            && (matches!(
                request.method.as_str(),
                "new" | "providers" | "upload_attachment"
            ) || SESSION_MUTATING_METHODS.contains(&request.method.as_str())))
        .then(|| {
            RpcResponse::failure(
                request,
                "daemon_draining",
                "daemon shutdown is in progress; no new session work is accepted",
            )
        })
    }

    /// Read-only connection membership for lifecycle/watchdog policy. Durable
    /// session truth remains in the journal; this is live socket state only.
    pub(crate) fn attached_clients(&self, session_id: &str) -> usize {
        self.connections.count(session_id)
    }

    // Queue cleanup only for an existing actor. Recheck membership in the
    // mailbox so a reconnect ahead of this command does not lose its leases.
    async fn release_subagents_if_orphaned(&self, session_id: &str, reason: &'static str) {
        #[cfg(test)]
        if self.account_preview().is_some() {
            return;
        }
        if self.is_draining() || self.attached_clients(session_id) != 0 {
            return;
        }
        let actor = self
            .session_actors
            .lock()
            .expect("session actor lock poisoned")
            .get(session_id)
            .cloned();
        if let Some(actor) = actor {
            let (response, receive) = oneshot::channel();
            if actor
                .tx
                .send(SessionActorCommand::SubagentReleaseIfOrphaned { reason, response })
                .await
                .is_ok()
            {
                let _ = receive.await;
            }
        }
    }

    /// Refuse Sub-Agents vNext RPCs on a daemon running the read-only slice.
    ///
    /// Spawning a child issues a [`kepik_types::TerritoryLease`] — a capability
    /// grant — and the read-only slice advertises `read` only with effects
    /// disabled. Refusing at ingress keeps the slice's guarantee intact and
    /// leaves zero durable rows.
    fn refuse_if_read_only_slice(&self, request: &RpcRequest) -> Option<RpcResponse> {
        (self.config.read_only_slice && SWARM_RPC_METHODS.contains(&request.method.as_str())).then(|| {
            RpcResponse::failure(
                request,
                READ_ONLY_SLICE_CODE,
                "sub-agent swarming grants territory leases and is unavailable in the read-only slice",
            )
        })
    }

    pub async fn handle_request(&self, request: RpcRequest) -> RpcResponse {
        self.handle_request_from_socket(request, None, None, &mut None)
            .await
    }

    #[cfg(test)]
    fn account_preview(&self) -> Option<&native_route_fixture_tests::AccountPreview> {
        self.native_responses_fixture.as_deref()?.preview.as_ref()
    }

    #[cfg(test)]
    fn refuse_preview_rpc(&self, request: &RpcRequest) -> Option<RpcResponse> {
        let preview = self.account_preview()?;
        if self.config.read_only_slice
            || self.config.effects != EffectsPosture::Off
            || self.config.deepthink_enabled()
            || !matches!(
                request.method.as_str(),
                "models"
                    | "new"
                    | "sessions"
                    | "attach"
                    | "detach"
                    | "state"
                    | "history"
                    | "context"
                    | "replay"
                    | "chat"
            )
        {
            return Some(RpcResponse::failure(
                request,
                "preview_unavailable",
                "RPC is unavailable in the plain-chat account preview",
            ));
        }
        // On the socket, refuse before consulting mutation attachment. Replay
        // has its own journal check because the socket prepares it separately.
        if request.method == "chat"
            && !session_id_from(&request.params, "chat").is_ok_and(|id| preview.created_here(id))
        {
            return Some(RpcResponse::failure(
                request,
                "chat",
                native_route_fixture_tests::SESSION_REFUSED,
            ));
        }
        None
    }

    // An accepted replay batch is data, not authority to serve it.
    async fn handle_request_from_socket(
        &self,
        request: RpcRequest,
        connection_id: Option<u64>,
        accepted_replay: Option<&ReplayBatch>,
        thread_root: &mut Option<Journal>,
    ) -> RpcResponse {
        #[cfg(test)]
        if let Some(response) = self.refuse_preview_rpc(&request) {
            return response;
        }
        if let Some(response) = self.refuse_if_draining(&request) {
            return response;
        }
        #[cfg(test)]
        if request.method == "replay" && self.replay_dispatch_refused.load(Ordering::Relaxed) {
            return RpcResponse::failure(
                &request,
                "fixture_replay_refused",
                "synthetic replay refusal",
            );
        }
        if self.config.folderless
            && (SWARM_RPC_METHODS.contains(&request.method.as_str())
                || request.method == "subagent_thread")
        {
            return RpcResponse::failure(&request, "no_project", "Subagents require a project.");
        }
        if SWARM_RPC_METHODS.contains(&request.method.as_str()) {
            let attached = session_id_from(&request.params, &request.method)
                .ok()
                .is_some_and(|session| {
                    connection_id.is_some_and(|id| self.connections.attached_to(id, session))
                });
            if !attached {
                return RpcResponse::failure(
                    &request,
                    NOT_ATTACHED_CODE,
                    "sub-agent RPC requires this connection to be attached to the target session",
                );
            }
            if let Some(response) = self.refuse_if_read_only_slice(&request) {
                return response;
            }
            return self.handle_swarm_request(&request).await;
        }
        match request.method.as_str() {
            "subagent_thread" => {
                let Some(root) = connection_id.and_then(|id| self.connections.attached_session(id))
                else {
                    return RpcResponse::failure(
                        &request,
                        NOT_ATTACHED_CODE,
                        "Attach to the parent conversation first.",
                    );
                };
                match self.subagent_thread(&root, &request.params, thread_root) {
                    Ok(result) => RpcResponse::ok(&request, result),
                    Err(error) => {
                        RpcResponse::failure(&request, "subagent_thread", error.to_string())
                    }
                }
            }
            "settings" => match self.settings_request(&request.params).await {
                Ok(result) => RpcResponse::ok(&request, result),
                Err(error) => RpcResponse::failure(&request, "settings", error.to_string()),
            },
            "providers" => match self.providers_request(&request.params).await {
                Ok(result) => RpcResponse::ok(&request, result),
                Err(error) => RpcResponse::failure(&request, "providers", error.to_string()),
            },
            "upload_attachment" => match self.upload_attachment(&request.params) {
                Ok(result) => RpcResponse::ok(&request, result),
                Err(error) => {
                    RpcResponse::failure(&request, "upload_attachment", error.to_string())
                }
            },
            "attachment_preview" => match self.attachment_preview(&request.params) {
                Ok(result) => RpcResponse::ok(&request, result),
                Err(error) => {
                    RpcResponse::failure(&request, "attachment_preview", error.to_string())
                }
            },
            "ping" => RpcResponse::ok(&request, json!({"ok": true})),
            "theme" => RpcResponse::ok(&request, self.theme()),
            "version" => match serde_json::to_value(self.version()) {
                Ok(version) => RpcResponse::ok(&request, version),
                Err(error) => RpcResponse::failure(&request, "version", error.to_string()),
            },
            "sessions" => {
                let cwd = request.params.get("cwd").and_then(Value::as_str);
                let sessions = self
                    .sessions()
                    .into_iter()
                    .filter(|session| cwd.is_none_or(|cwd| session_cwd_matches(&session.cwd, cwd)))
                    .map(|session| {
                        let is_managed = !self.config.folderless
                            && self.is_managed_conversation_cwd(&session.cwd);
                        let mut value = json!(session);
                        value["managed_space"] = json!(is_managed);
                        value
                    })
                    .collect::<Vec<_>>();
                RpcResponse::ok(&request, json!({"sessions": sessions}))
            }
            "models" => {
                if let Some(session) = request.params.get("session_id").and_then(Value::as_str) {
                    if let Ok(journal) = self.open_client_journal(session) {
                        let meta = journal.meta();
                        if meta.contains_key("connection") {
                            return RpcResponse::ok(
                                &request,
                                json!({"models":[{"id":meta["model"]}],"source":"session_metadata","network_probed":false,"detail":"Use /connect to select a different connection or model."}),
                            );
                        }
                    }
                }
                #[cfg(test)]
                if let Some(fixture) = self.native_responses_fixture.as_deref() {
                    return match fixture.models_result().await {
                        Ok(result) => RpcResponse::ok(&request, result),
                        Err(error) => RpcResponse::failure(
                            &request,
                            "native_fixture_catalog",
                            crate::catalog::catalog_failure_detail(&error),
                        ),
                    };
                }
                let mut result = if request.params["prefer_provider"] == true {
                    let configured = std::env::var("KEPIK_MODEL").ok();
                    let preferred = self.preferred_model_from_settings(configured.as_deref());
                    self.model_catalog
                        .picker_models(
                            &self.config,
                            preferred,
                            request.params["manual_reload"] == true,
                            || self.known_models(),
                        )
                        .await
                } else {
                    self.model_catalog
                        .models_result(&self.config, self.known_models())
                        .await
                };
                self.project_default_models(&mut result);
                RpcResponse::ok(&request, result)
            }
            "new" => match self.new_session(&request.params) {
                Ok(session) => {
                    let is_managed =
                        !self.config.folderless && self.is_managed_conversation_cwd(&session.cwd);
                    let mut result = json!({
                        "session": session,
                        "attached": true,
                        "model": session.model,
                        "managed_space": is_managed,
                    });
                    result["session"]["folderless"] = json!(self.config.folderless);
                    result["session"]["managed_space"] = json!(is_managed);
                    RpcResponse::ok(&request, result)
                }
                Err(error) => RpcResponse::failure(&request, "new_session", error.to_string()),
            },
            "attach" => match self.attach(&request.params) {
                Ok(value) => RpcResponse::ok(&request, value),
                Err(error) => RpcResponse::failure(&request, "attach", error.to_string()),
            },
            "state" => match self.state(&request.params) {
                Ok(value) => RpcResponse::ok(&request, value),
                Err(error) => RpcResponse::failure(&request, "state", error.to_string()),
            },
            "history" => match self.history(&request.params) {
                Ok(value) => RpcResponse::ok(&request, value),
                Err(error) => RpcResponse::failure(&request, "history", error.to_string()),
            },
            "report" => match self.report(&request.params) {
                Ok(value) => RpcResponse::ok(&request, value),
                Err(error) => RpcResponse::failure(&request, "report", error.to_string()),
            },
            "context" => match self.context(&request.params) {
                Ok(value) => RpcResponse::ok(&request, value),
                Err(error) => RpcResponse::failure(&request, "context", error.to_string()),
            },
            "check_update" => RpcResponse::ok(
                &request,
                json!({
                    "checked": false,
                    "update_available": false,
                    "reason": "update transport is not implemented in this staged runtime",
                }),
            ),
            // A controlled stop: latch the internal shutdown, answer the
            // caller, then let the serve loop drain actors and close sockets.
            // The response is flushed by this connection's writer before the
            // post-drain socket teardown.
            "shutdown" => {
                let _ = self.shutdown_requested.send(true);
                RpcResponse::ok(&request, json!({"accepted": true}))
            }
            "restart" | "update" => RpcResponse::failure(
                &request,
                "lifecycle_unavailable",
                format!(
                    "daemon {} is unavailable until controlled lifecycle and recovery gates pass",
                    request.method
                ),
            ),
            "fork" | "fork_at_turn" => match self
                .fork_session(&request.params, request.method == "fork_at_turn")
                .await
            {
                Ok(value) => RpcResponse::ok(&request, value),
                Err((code, message)) => RpcResponse::failure(&request, code, message),
            },
            "edit_turn" => match self.edit_turn(&request.params).await {
                Ok(value) => RpcResponse::ok(&request, value),
                Err((code, message)) => RpcResponse::failure(&request, code, message),
            },
            "undo" => match self.undo_session(&request.params).await {
                Ok(value) => RpcResponse::ok(&request, value),
                Err((code, message)) => RpcResponse::failure(&request, code, message),
            },
            "rewind" => match self.rewind_session(&request.params).await {
                Ok(value) => RpcResponse::ok(&request, value),
                Err((code, message)) => RpcResponse::failure(&request, code, message),
            },
            "tools" => match self.tools_report(&request.params) {
                Ok(value) => RpcResponse::ok(&request, value),
                Err(error) => RpcResponse::failure(&request, "tools", error.to_string()),
            },
            "agent" => match self.agent_profile(&request.params) {
                Ok(value) => RpcResponse::ok(&request, value),
                Err(error) => RpcResponse::failure(&request, "agent", error.to_string()),
            },
            "cu_status" | "cu_kill" => RpcResponse::failure(
                &request,
                "computer_use_unavailable",
                "computer-use lifecycle is not implemented in this staged runtime",
            ),
            "replay" => match accepted_replay {
                Some(batch) => Self::replay_response(&request, batch),
                None => match self.replay_batch(&request.params) {
                    Ok(batch) => Self::replay_response(&request, &batch),
                    Err(error) => RpcResponse::failure(&request, "replay", error.to_string()),
                },
            },
            // A paired client changing startup options and permissions together
            // must verify the new launch before replacing a stale saved default.
            "capabilities" if request.params["scope"] == "launch" => RpcResponse::ok(
                &request,
                self.capability_report_with_permissions(
                    self.effects_capabilities(),
                    self.config.workspace_access(),
                    self.config.sandbox_exec_net(),
                ),
            ),
            "capabilities" => RpcResponse::ok(&request, self.capabilities_report()),
            "approve" => match self.respond_gate(&request.params, GateKind::Approval).await {
                Ok(value) => RpcResponse::ok(&request, value),
                Err(error) => RpcResponse::failure(&request, "approve", error.to_string()),
            },
            "answer" => match self.respond_gate(&request.params, GateKind::Ask).await {
                Ok(value) => RpcResponse::ok(&request, value),
                Err(error) => RpcResponse::failure(&request, "answer", error.to_string()),
            },
            "chat" => match self.start_chat(&request.params).await {
                Ok(value) => RpcResponse::ok(&request, value),
                Err(error) => RpcResponse::failure(&request, "chat", error.to_string()),
            },
            "override_refusal" => match self.override_refusal(&request.params).await {
                Ok(value) => RpcResponse::ok(&request, value),
                Err(error) => RpcResponse::failure(&request, "override_refusal", error.to_string()),
            },
            "queue" => match self.queue(&request.params).await {
                Ok(value) => RpcResponse::ok(&request, value),
                Err(error) => RpcResponse::failure(&request, "queue", error.to_string()),
            },
            "queue_edit" => match self.queue_edit(&request.params).await {
                Ok(value) => RpcResponse::ok(&request, value),
                Err(error) => RpcResponse::failure(&request, "queue_edit", error.to_string()),
            },
            "queue_cancel" => match self.queue_cancel(&request.params).await {
                Ok(value) => RpcResponse::ok(&request, value),
                Err(error) => RpcResponse::failure(&request, "queue_cancel", error.to_string()),
            },
            "reasoning" => match self.reasoning_request(&request.params).await {
                Ok(value) => RpcResponse::ok(&request, value),
                Err(error) => RpcResponse::failure(&request, "reasoning", error.to_string()),
            },
            "permissions" | "set_session_permissions" => {
                match self.permissions_request(&request.params).await {
                    Ok(value) => RpcResponse::ok(&request, value),
                    Err(error) => {
                        RpcResponse::failure(&request, &request.method, error.to_string())
                    }
                }
            }
            "model" => match self.set_model(&request.params).await {
                Ok(value) => RpcResponse::ok(&request, value),
                Err(error) => RpcResponse::failure(&request, "model", error.to_string()),
            },
            "interrupt" => match self.interrupt(&request.params).await {
                Ok(value) => RpcResponse::ok(&request, value),
                Err(error) => RpcResponse::failure(&request, "interrupt", error.to_string()),
            },
            "recover" => match self.recover(&request.params).await {
                Ok(value) => RpcResponse::ok(&request, value),
                Err(error) => RpcResponse::failure(&request, "recover", error.to_string()),
            },
            "detach" => RpcResponse::ok(&request, json!({"detached": true})),
            _ => RpcResponse::failure(
                &request,
                "unsupported_method",
                format!("daemon method '{}' is not implemented", request.method),
            ),
        }
    }

    fn version(&self) -> DaemonVersion {
        DaemonVersion {
            protocol: kepik_types::PROTOCOL.into(),
            schema_version: kepik_types::SCHEMA_VERSION,
            running_version: self.config.version.clone(),
            repo_version: self.config.repo_version.clone(),
            // Durable queue claims are journaled by the session actor before
            // the engine sees an item. Existing clients may also advertise
            // the legacy `steer.v1`; `queue.v0` is the current truthful name.
            features: vec![kepik_types::QUEUE_FEATURE.into()],
            stale: false,
            running: true,
            busy_detail: None,
        }
    }

    /// Read-only desktop theme projection for paired clients.
    ///
    /// The desktop owns the accent choice (`crates/kepik-desktop/src/preferences.rs`
    /// `prefs_path` / `Accent`). This returns only display fields: the accent
    /// name, the dark flag and the color style. A missing or malformed file is
    /// not an error; `source` says which case the client got, and the app falls
    /// back to its own default. No secret is read or returned.
    fn theme(&self) -> Value {
        let text = desktop_prefs_path().and_then(|path| std::fs::read_to_string(path).ok());
        theme_from_prefs(text.as_deref())
    }

    fn configured_default_model(&self) -> String {
        if let Some(model) = self
            .config
            .first_party_route()
            .and_then(|route| route.model())
        {
            return model.into();
        }
        let configured = std::env::var("KEPIK_MODEL").ok();
        self.default_model_from_settings(configured.as_deref())
    }

    fn default_model_from_settings(&self, environment: Option<&str>) -> String {
        self.preferred_model_from_settings(environment)
            .unwrap_or_else(|| configured_default_model_from(None))
    }

    fn preferred_model_from_settings(&self, environment: Option<&str>) -> Option<String> {
        // Same model preference order as the maintained settings reader:
        // daemon-owned settings > environment > documented built-in model.
        // An unusable or unavailable file cannot become a provider ID.
        let settings = std::fs::read(self.config.kepik_home.join("settings.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        settings
            .as_ref()
            .and_then(|s| s.get("KEPIK_MODEL"))
            .and_then(Value::as_str)
            .filter(|model| is_real_model_id(model))
            .or_else(|| environment.filter(|model| is_real_model_id(model)))
            .map(str::to_owned)
    }

    fn known_models(&self) -> Vec<String> {
        known_models_from_sessions(self.sessions(), self.configured_default_model())
    }

    /// The single verified capability set for the configured posture. Both the
    /// scoped tool host and the `capabilities` report read this value, so
    /// advertisement and construction cannot drift apart.
    pub(crate) fn effects_capabilities(&self) -> EffectsCapabilities {
        EffectsCapabilities::for_access(
            self.config.effects,
            self.config.workspace_access(),
            self.config.sandbox_exec_net(),
        )
    }

    pub(crate) fn composer_metadata<'a>(
        &self,
        model: &'a str,
        model_revision: Option<u64>,
    ) -> Option<ComposerMetadata<'a>> {
        let model_revision = model_revision?;
        if !is_real_model_id(model) {
            return None;
        }
        let posture = self.effects_capabilities().posture();
        if posture == EffectsPosture::On {
            return None; // Refused at startup.
        }
        let controller_routes_chat = self.deepthink_controller_routes_chat(|| {
            self.deepthink_adapters
                .lock()
                .expect("deepthink adapters lock poisoned")
                .is_some()
        });
        Some(ComposerMetadata {
            model,
            model_revision,
            effects_posture: posture.as_str(),
            // The controller does not use the main-chat reasoning plan.
            planned_effort: if controller_routes_chat {
                None
            } else {
                planned_main_request_effort(model)
            },
        })
    }

    fn deepthink_controller_routes_chat(&self, custom_adapters: impl FnOnce() -> bool) -> bool {
        self.config.deepthink_enabled()
            && (self.config.deepthink_controller_enabled() || custom_adapters())
    }

    /// Configured post-synthesis [`EffectsScope`] derived from startup posture.
    pub(crate) fn configured_effects_scope(&self) -> EffectsScope {
        self.effects_capabilities().scope()
    }

    /// Update the live DeepThink thinking lock for `session_id`.
    ///
    /// While `locked == true` (phases `Frame`, `Research`, `Imagine`,
    /// `Falsify`), the daemon enforces `EffectsScope::None` (read-only +
    /// `SessionScratch` only) even when staged workspace mutations are
    /// configured for post-synthesis execution.
    pub(crate) fn set_deepthink_thinking_lock(&self, session_id: &str, locked: bool) {
        let mut locks = self
            .deepthink_thinking_locks
            .lock()
            .expect("deepthink thinking lock poisoned");
        if locked {
            locks.insert(session_id.to_owned(), true);
        } else {
            locks.remove(session_id);
        }
    }

    /// True if `session_id` is currently locked inside a DeepThink thinking
    /// phase (`EffectsScope::None` enforced).
    pub fn is_deepthink_thinking_locked(&self, session_id: &str) -> bool {
        self.deepthink_thinking_locks
            .lock()
            .expect("deepthink thinking lock poisoned")
            .get(session_id)
            .copied()
            .unwrap_or(false)
    }

    /// Install the trusted read-only DeepThink adapters (the research/imagine
    /// caller and the fresh-request cold-room falsifier).
    ///
    /// This replaces the adapters the daemon builds for itself (the workspace
    /// research/imagine caller and the provider cold-room falsifier) for every
    /// subsequent DeepThink-enabled turn with a configured scratch root. It
    /// exists for trusted embedding and scripted tests; the installed pair gets
    /// no engine, tool host, or effects scope. Without an installed pair, the
    /// production controller requires its own opt-in and evidence binding.
    pub fn install_deepthink_adapters(
        &self,
        caller: Arc<dyn DeepThinkCaller>,
        falsifier: Arc<dyn ColdRoomFalsifier>,
    ) {
        *self
            .deepthink_adapters
            .lock()
            .expect("deepthink adapters lock poisoned") = Some((caller, falsifier));
    }

    /// Transition a session's DeepThink vNext phase through its `SessionActor`,
    /// persisting `dt_phase`, updating the live thinking lock, and publishing
    /// on the ordered event stream.
    pub async fn deepthink_set_phase(
        &self,
        session_id: &str,
        run_id: &str,
        phase: &str,
    ) -> io::Result<Value> {
        let parsed = crate::wire::DeepThinkPhase::parse(phase).ok_or_else(|| {
            invalid(format!(
                "unknown DeepThink phase {phase:?}; expected frame, research, imagine, falsify, or synthesize"
            ))
        })?;
        let payload = crate::wire::DtPhasePayload {
            run: run_id.to_owned(),
            phase: parsed,
            depth: Some(self.config.deepthink_effort().to_owned()),
            probes_allowed: None,
            seconds_allowed: None,
            quota_note: None,
            effects_scope: None,
            extra: BTreeMap::new(),
        };
        for _ in 0..2 {
            let actor = self.ensure_session_actor(session_id)?;
            let (response_tx, response_rx) = oneshot::channel();
            if actor
                .tx
                .send(SessionActorCommand::DeepThinkPhaseTransition {
                    payload: payload.clone(),
                    response: response_tx,
                })
                .await
                .is_err()
            {
                self.remove_actor_if_generation(session_id, actor.generation);
                continue;
            }
            return response_rx
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped"))?;
        }
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "session actor unavailable",
        ))
    }

    /// Emit a DeepThink vNext telemetry event (`dt_route`, `dt_phase`,
    /// `dt_candidate`, `dt_probe`, `dt_critique`, `dt_score`, `dt_scratch`,
    /// `dt_nullspace`, `dt_budget`) through the session's actor so it is
    /// journaled and broadcast on the ordered live stream.
    pub async fn emit_deepthink_event(
        &self,
        session_id: &str,
        kind: &str,
        payload: Value,
    ) -> io::Result<Value> {
        let probe_wire = WireEvent::live(session_id, 0, kind, payload);
        let typed = crate::wire::wire_to_deepthink_event(&probe_wire)?
            .ok_or_else(|| invalid(format!("unknown DeepThink telemetry event kind {kind:?}")))?;
        for _ in 0..2 {
            let actor = self.ensure_session_actor(session_id)?;
            let (response_tx, response_rx) = oneshot::channel();
            if actor
                .tx
                .send(SessionActorCommand::DeepThinkEmit {
                    event: Box::new(typed.clone()),
                    response: response_tx,
                })
                .await
                .is_err()
            {
                self.remove_actor_if_generation(session_id, actor.generation);
                continue;
            }
            return response_rx
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped"))?;
        }
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "session actor unavailable",
        ))
    }

    /// Subscribe to the live ordered wire event stream (for integration tests
    /// and in-process observers).
    pub fn subscribe_events(&self) -> broadcast::Receiver<WireEvent> {
        self.event_tx.subscribe()
    }

    fn subscribe_session_events(&self, session_id: &str) -> broadcast::Receiver<WireEvent> {
        let mut txs = self
            .session_event_txs
            .lock()
            .expect("session event txs lock poisoned");
        let sender = txs
            .entry(session_id.to_owned())
            .or_insert_with(|| broadcast::channel(256).0);
        sender.subscribe()
    }

    fn cleanup_session_event_tx(&self, session_id: &str) {
        let mut txs = self
            .session_event_txs
            .lock()
            .expect("session event txs lock poisoned");
        if txs
            .get(session_id)
            .is_some_and(|sender| sender.receiver_count() == 0)
        {
            txs.remove(session_id);
        }
    }

    pub(crate) fn current_mcp_hub(&self) -> Option<Arc<McpHub>> {
        if self.is_draining() || self.config.folderless || self.config.paired_read_only() {
            return None;
        }
        let current_stamp = mcp_json_stamp(&self.config.kepik_home);
        let mut cache = self.mcp_hub.lock().expect("mcp hub cache lock poisoned");
        if self.is_draining() {
            return None;
        }
        if cache.stamp != current_stamp {
            let next_hub = current_stamp.as_ref().and_then(|_| {
                // `mcp_disabled` is the daemon's stdio quarantine. HTTP
                // servers load regardless; stdio entries are only eligible
                // when the policy allows a sandboxed child.
                let sandbox = if self.config.mcp_disabled() {
                    None
                } else {
                    self.mcp_sandbox_config()
                };
                McpHub::reload_from_kepik_home(
                    cache.hub.as_ref(),
                    &self.config.kepik_home,
                    sandbox.as_ref(),
                )
            });
            cache.hub = next_hub;
            cache.stamp = current_stamp;
        }
        cache.hub.clone()
    }

    /// The sandbox a lazily spawned stdio MCP server would run in. The
    /// workspace is the opened project (or the daemon's launch directory for
    /// project-less daemons); the network ceiling is the operator's resolved
    /// `KEPIK_EXEC_NET`. Returns `None` when no sandbox can be detected.
    fn mcp_sandbox_config(&self) -> Option<kepik_core::SandboxConfig> {
        let configured = self
            .config
            .skills_workspace_root()
            .map(Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok());
        let fallback = std::env::temp_dir().join("kepik-mcp-workspace");
        mcp_sandbox_config_for(
            configured.as_deref(),
            &self.config.kepik_home,
            self.config.sandbox_exec_net(),
            &fallback,
        )
    }

    /// Observable capability report. Public only so integration fixtures can
    /// assert what the daemon advertises without opening a socket; it performs
    /// no effect and reveals no secret.
    pub fn capabilities_report(&self) -> Value {
        self.capabilities_report_for_meta(&Map::new())
    }

    fn capabilities_report_for_meta(&self, meta: &Map<String, Value>) -> Value {
        let perms = self.resolve_turn_permissions(meta);
        let capabilities =
            EffectsCapabilities::for_access(perms.posture, perms.workspace_access, perms.network);
        self.capability_report_with_permissions(capabilities, perms.workspace_access, perms.network)
    }

    #[cfg(test)]
    fn capability_report_for(&self, capabilities: EffectsCapabilities) -> Value {
        self.capability_report_with_permissions(
            capabilities,
            self.config.workspace_access(),
            self.config.sandbox_exec_net(),
        )
    }

    fn capability_report_with_permissions(
        &self,
        capabilities: EffectsCapabilities,
        access: WorkspaceAccess,
        network: kepik_core::NetworkMode,
    ) -> Value {
        // The DeepThink controller routes EVERY chat turn through a path that
        // never exposes workspace tools (`composer_metadata` already suppresses
        // the main-chat reasoning plan for the same reason). Reporting the
        // configured workspace host here would tell a client it can approve
        // writes that the running path will never ask for, so report the
        // posture the client will actually observe.
        let controller = self.deepthink_controller_routes_chat(|| {
            self.deepthink_adapters
                .lock()
                .expect("deepthink adapters lock poisoned")
                .is_some()
        });
        let (capabilities, access, network) = if controller {
            (
                EffectsCapabilities::for_posture(
                    EffectsPosture::Off,
                    kepik_core::NetworkMode::Isolated,
                ),
                WorkspaceAccess::Project,
                kepik_core::NetworkMode::Isolated,
            )
        } else {
            (capabilities, access, network)
        };
        let mutating = capabilities.is_mutating();
        let project = capabilities.posture() == EffectsPosture::Project;
        let machine = capabilities.posture() == EffectsPosture::Machine;
        let read_only = !controller && self.config.read_only_slice && !mutating;
        // Keep the quarantined catalog for standalone diagnostics. Paired
        // clients must see only the actual scope of this conversation.
        let paired_read_only =
            read_only && !self.config.folderless && self.config.paired_read_only();
        let gates = ToolGates {
            subagents: self.config.subagents,
        };
        let mut tools =
            builtin_descriptors_for_access(capabilities.scope(), gates, network, access);
        let command_root = if !capabilities.allows("exec") {
            "off"
        } else {
            access.command_root()
        };
        if self.config.folderless {
            tools.clear();
        } else if paired_read_only {
            tools.retain(|tool| tool.available && EffectsScope::None.admits(tool));
        } else if mutating {
            tools.retain(|descriptor| {
                capabilities.allows(&descriptor.name)
                    || matches!(descriptor.name.as_str(), "spawn" | "wait_agent")
            });
        }
        // Mirror the same observation tools the engine sends to the provider.
        let mut enabled_tools: Vec<&str> = if paired_read_only {
            vec!["read", "glob", "grep", "list_dir"]
        } else if read_only {
            vec!["read"]
        } else {
            capabilities.enabled_tools().to_vec()
        };
        if gates.subagents && (read_only || mutating) {
            enabled_tools.extend(["spawn", "wait_agent"]);
        }
        let mcp_allowed_in_scope = !self.config.folderless && !paired_read_only && !controller;
        let mcp_hub = mcp_allowed_in_scope
            .then(|| self.current_mcp_hub())
            .flatten();
        if let Some(hub) = &mcp_hub {
            if read_only || mutating {
                tools.extend(hub.tool_descriptors());
                enabled_tools.push("mcp_search");
                enabled_tools.push("mcp_call");
            }
        }
        if mutating && !controller && !self.config.folderless {
            tools.push(kepik_core::tools::mcp_install::mcp_install_descriptor());
            enabled_tools.push("mcp_install");
        }
        let session_tools = self.config.session_tools
            && !controller
            && (self.config.folderless || read_only || mutating);
        if session_tools {
            tools.push(kepik_core::tools::registry::plan_descriptor());
            enabled_tools.push("update_plan");
        }
        if session_tools || (!self.config.folderless && (read_only || mutating)) {
            let skills = if self.config.folderless {
                kepik_core::SkillCatalog::builtins()
            } else if session_tools {
                kepik_core::SkillCatalog::discover_with_builtins(
                    &self.config.kepik_home,
                    self.config.skills_workspace_root(),
                )
            } else {
                kepik_core::SkillCatalog::discover(
                    &self.config.kepik_home,
                    self.config.skills_workspace_root(),
                )
            };
            if let Some(desc) = skills.tool_descriptor() {
                tools.push(desc);
                enabled_tools.push("load_skill");
            }
        }
        // Desktop verifies the entire paired read-only tool set. Its workspace
        // host always receives the question broker, independently of plans
        // and skills. This descriptor grants no additional workspace effects.
        if paired_read_only {
            tools.push(kepik_core::tools::registry::ask_descriptor());
            enabled_tools.push("ask");
        }
        let tools_posture = if mutating {
            capabilities.posture().as_str()
        } else if read_only {
            "read"
        } else {
            "off"
        };
        #[cfg(windows)]
        let sandbox_status = if machine && access.uses_windows_host_shell(network) {
            kepik_core::SandboxStatus::windows_trusted_host()
        } else if network == self.config.sandbox_exec_net() {
            self.config.sandbox_status().clone()
        } else {
            kepik_core::SandboxStatus::windows_for_mode(network)
        };
        #[cfg(not(windows))]
        let sandbox_status = self.config.sandbox_status().clone();
        let mcp_enabled = mcp_allowed_in_scope && !self.config.mcp_disabled();
        let mcp_reason = if !mcp_allowed_in_scope {
            Some(if self.config.folderless {
                "MCP servers are disabled in folderless chat"
            } else if paired_read_only {
                "MCP servers are disabled in read-only mode"
            } else {
                "MCP servers are disabled in DeepThink controller mode"
            })
        } else {
            self.config
                .mcp_disabled()
                .then_some(crate::config::MCP_DISABLED_REASON)
        };
        json!({
            "folderless": self.config.folderless,
            "subagents_enabled": gates.subagents,
            "review_enabled": self.config.review_enabled,
            "session_tools": session_tools,
            "read_only_clarification": paired_read_only,
            "context_spine": self.config.context_spine,
            "tools": tools,
            "approval_timeout_s": self.config.approval_timeout_secs(),
            "effects_posture": capabilities.posture().as_str(),
            "tools_posture": tools_posture,
            "enabled_tools": enabled_tools,
            "approval_required_tools": capabilities.approval_required_tools(),
            "effect_families": capabilities.effect_families(access),
            "effects_workspace": self.config.effects_workspace_report(),
            "effects_ready": mutating && scoped_effects_host_installable(),
            "effects_blocked_reason": if mutating && !scoped_effects_host_installable() {
                Some(STAGED_EFFECTS_BLOCKED_REASON)
            } else {
                None
            },
            // True only when an explicit mutating posture is active and the
            // scoped write/edit host is installable. Default (`off`) stays false.
            "effectful_tools_enabled": mutating && scoped_effects_host_installable(),
            "sandbox": {
                "kind": sandbox_status.kind,
                "available": sandbox_status.available,
                "network": network,
                "command_root": command_root,
                "reason": match command_root {
                    "machine" if access.uses_windows_host_shell(network) =>
                        "Direct Windows commands start in the project and use the account's rights, including access to private files",
                    "machine" => "Isolated Windows commands start in the project and may access permitted local folders",
                    "project" => "Bounded commands have project file access",
                    _ => "No command capability granted",
                },
                "status_reason": sandbox_status.reason,
            },
            "mcp": {
                "enabled": mcp_enabled,
                "reason": mcp_reason,
                "http_servers": mcp_hub
                    .as_ref()
                    .map(|hub| hub.http_server_names())
                    .unwrap_or_default(),
                "stdio_servers": mcp_hub
                    .as_ref()
                    .map(|hub| hub.stdio_server_names())
                    .unwrap_or_default(),
            },
            "exec_network_default": network,
            "deepthink": {
                "enabled": self.config.deepthink_enabled(),
                "effort": self.config.deepthink_effort(),
                "scratch_root": self
                    .config
                    .scratch_root()
                    .map(|path| path.to_string_lossy().into_owned()),
                "thinking_effects_scope": "none",
            },
            "reason": if self.config.folderless {
                "Chat without a project. File access and commands are off."
            } else if project && !capabilities.allows("exec") {
                "project effects: rooted discovery, read, edit and write without per-command approval. Shell execution requires an isolated backend."
            } else if machine {
                match command_root {
                    "machine" if access.uses_windows_host_shell(network) =>
                        "Direct Windows commands use the account's file and network access. File tools and output checks exclude protected state.",
                    "machine" => "File tools and sandboxed commands can access local folders beyond the project. Relative paths start in the project.",
                    "project" => "File tools accept absolute local paths. Commands stay in the project sandbox.",
                    _ => "File tools accept absolute local paths. Commands are unavailable.",
                }
            } else if project {
                if network == kepik_core::NetworkMode::Full {
                    "project effects: rooted discovery, read, edit, write, and bounded sandboxed exec without per-command approval; network is enabled by operator configuration, outside paths are refused"
                } else {
                    "project effects: rooted discovery, read, edit, write, and bounded sandboxed exec without per-command approval; network and outside paths are refused"
                }
            } else if read_only {
                "Read, list and search in the project only. No edits or commands."
            } else if mutating {
                "staged effects: only read, edit, and write inside the disposable workspace; every write/edit requires approval"
            } else {
                "M6 security gate not complete"
            },
        })
    }

    // Explicit inspection of a child must never promote it to a conversation.
    fn remember_conversation(&self, summary: SessionSummary, meta: &Map<String, Value>) {
        if !subagent_thread::is_child(&summary.session_id, meta) {
            self.sessions
                .write()
                .expect("daemon session registry lock poisoned")
                .insert(summary.session_id.clone(), summary);
        }
    }

    fn sessions(&self) -> Vec<SessionSummary> {
        let mut sessions = Vec::new();
        let mut seen = HashSet::new();
        if let Ok(entries) = std::fs::read_dir(self.config.kepik_home.join("sessions")) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let session_id = entry.file_name().to_string_lossy().into_owned();
                seen.insert(session_id.clone());
                #[cfg(test)]
                if self
                    .account_preview()
                    .is_some_and(|preview| !preview.created_here(&session_id))
                {
                    continue;
                }
                let stamp = events_jsonl_stamp(&path);
                let cached = {
                    let cache = self
                        .session_summary_cache
                        .lock()
                        .expect("session summary cache lock poisoned");
                    cache
                        .get(&session_id)
                        .filter(|entry| entry.stamp == stamp)
                        .map(|entry| entry.summary.clone())
                };
                let summary = match cached {
                    Some(hit) => hit,
                    None => {
                        let computed = match self.open_client_journal(&session_id) {
                            Ok(journal) => {
                                let meta = journal.meta();
                                if subagent_thread::is_child(&session_id, &meta) {
                                    None
                                } else {
                                    Some(summary_from_journal(&session_id, &journal, &meta))
                                }
                            }
                            Err(_) => None,
                        };
                        let mut cache = self
                            .session_summary_cache
                            .lock()
                            .expect("session summary cache lock poisoned");
                        cache.insert(
                            session_id.clone(),
                            CachedSessionSummary {
                                stamp,
                                summary: computed.clone(),
                            },
                        );
                        if let Some(ref summary) = computed {
                            self.sessions
                                .write()
                                .expect("daemon session registry lock poisoned")
                                .insert(session_id.clone(), summary.clone());
                        } else {
                            self.sessions
                                .write()
                                .expect("daemon session registry lock poisoned")
                                .remove(&session_id);
                        }
                        computed
                    }
                };
                if let Some(summary) = summary {
                    sessions.push(summary);
                }
            }
            self.session_summary_cache
                .lock()
                .expect("session summary cache lock poisoned")
                .retain(|id, _| seen.contains(id));
            self.sessions
                .write()
                .expect("daemon session registry lock poisoned")
                .retain(|id, _| seen.contains(id));
        } else {
            sessions = self
                .sessions
                .read()
                .expect("daemon session registry lock poisoned")
                .values()
                .cloned()
                .collect();
        }
        for session in &mut sessions {
            session.running = self.is_session_running(&session.session_id);
        }
        sessions.sort_by_key(|session| std::cmp::Reverse(session.last_event_n));
        sessions
    }

    // Actors may outlive an attachment. Revalidate each durable operation
    // against the daemon scope, including queue promotion after reconnect.
    pub(crate) fn open_client_journal(&self, session_id: &str) -> io::Result<Journal> {
        self.open_scoped_journal(session_id, false)
    }

    fn open_scoped_journal(&self, session_id: &str, refresh: bool) -> io::Result<Journal> {
        // A refresh may absorb a foreign append or a changed identity.
        // Check scope and any account pin against the rows actually used.
        let open = || -> io::Result<Journal> {
            let mut journal = Journal::open_existing(&self.config.kepik_home, session_id)?;
            if refresh {
                journal.refresh()?;
            }
            Ok(journal)
        };
        #[cfg(test)]
        if let Some(preview) = self.account_preview() {
            use native_route_fixture_tests::SESSION_REFUSED;
            if !preview.created_here(session_id) {
                return Err(invalid(SESSION_REFUSED));
            }
            let journal = open().map_err(|_| invalid(SESSION_REFUSED))?;
            preview.require_pin(session_id, &journal)?;
            return Ok(journal);
        }
        let journal = open()?;
        if journal.is_folderless()? != self.config.folderless {
            return Err(invalid("Open the conversation in its original scope."));
        }
        Ok(journal)
    }

    fn resolve_session_workspace(&self, params: &Value) -> io::Result<(PathBuf, bool)> {
        let requested = match params.get("cwd") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.as_str()).filter(|s| !s.trim().is_empty()),
            Some(_) => return Err(invalid("new requires cwd")),
        };
        if let Some(cwd) = requested {
            let path = Path::new(cwd);
            let files = self.config.project_files_for(path)?;
            let path = files.map_or(path, FsTool::workspace_root);
            if !path.is_dir() {
                return Err(invalid("cwd is not a directory"));
            }
            return Ok((
                path.to_owned(),
                self.is_managed_conversation_cwd(&path.to_string_lossy()),
            ));
        }
        // A bound launcher cannot grant a different project via session metadata.
        if let Some(root) = self.config.skills_workspace_root() {
            if self.config.project_files_for(root)?.is_some() {
                if self.is_managed_conversation_cwd(&root.to_string_lossy()) {
                    return Ok((root.to_owned(), true));
                }
                return Err(invalid("This daemon is bound to a project. Select its launch folder or use a standalone daemon."));
            }
        }
        let base = if let Some(root) = self.config.effects_workspace() {
            root.join("conversations")
        } else if self.config.read_only_slice {
            // Read tools must never receive a root inside the journal directory.
            desktop_conversations_dir()
                .ok_or_else(|| invalid("Conversation storage unavailable."))?
        } else {
            self.config.kepik_home.join("conversations")
        };
        create_private_dir_all(&base)?;
        let canonical_base = base.canonicalize()?;
        if self.config.read_only_slice {
            let home = self.config.kepik_home.canonicalize()?;
            if canonical_base.starts_with(&home) || home.starts_with(&canonical_base) {
                return Err(invalid("Conversation storage overlaps daemon state."));
            }
        }
        let base = strip_verbatim_prefix(canonical_base);
        let dir = base.join(uuid::Uuid::new_v4().simple().to_string());
        create_private_dir(&dir)?;
        Ok((dir, true))
    }

    fn new_session(&self, params: &Value) -> io::Result<SessionSummary> {
        if self.config.folderless {
            let control = self.settings.control.as_deref().filter(|s| !s.is_empty());
            if control.is_none()
                || control != params["control"].as_str()
                || params.get("cwd") != Some(&Value::Null)
            {
                return Err(invalid("A paired chat requires a null workspace."));
            }
            if params
                .get("model")
                .is_some_and(|v| !v.is_null() && !v.is_string())
            {
                return Err(invalid("new model must be a string"));
            }
            let model = requested_model_or_default(
                params["model"].as_str(),
                self.configured_default_model(),
            );
            require_real_model(Some(&model))?;
            let sid = format!("s_{}", uuid::Uuid::new_v4().simple());
            std::fs::create_dir(self.config.kepik_home.join("sessions").join(&sid))?;
            let mut journal = Journal::new(&self.config.kepik_home, &sid)?;
            journal.emit(
                "meta",
                json!({"cwd":null,"folderless":true,"parent":null,"model":model}),
            )?;
            let summary = summary_from_journal(&sid, &journal, &journal.meta());
            self.sessions.write().unwrap().insert(sid, summary.clone());
            return Ok(summary);
        }
        let (allocated_cwd, is_managed) = self.resolve_session_workspace(params)?;
        let cwd_path = allocated_cwd.as_path();
        #[cfg(test)]
        if let Some(preview) = self.account_preview() {
            let journal = preview.create(&self.config.kepik_home, cwd_path, params)?;
            let id = journal
                .session_dir()
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| invalid("new requires a valid session id"))?;
            return Ok(summary_from_journal(id, &journal, &journal.meta()));
        }
        if params
            .get("model")
            .is_some_and(|model| !model.is_null() && !model.is_string())
        {
            return Err(invalid("new model must be a string"));
        }
        let model = requested_model_or_default(
            params.get("model").and_then(Value::as_str),
            self.configured_default_model(),
        );
        require_real_model(Some(&model))?;
        // A malformed identity is refused, never silently replaced: a client
        // that sent a non-string session id must learn its request failed
        // instead of receiving a session under a generated id.
        for key in ["session_id", "session", "sid"] {
            if params
                .get(key)
                .is_some_and(|value| !value.is_null() && !value.is_string())
            {
                return Err(invalid("new session_id must be a string"));
            }
        }
        let session_id = params
            .get("session_id")
            .or_else(|| params.get("session"))
            .or_else(|| params.get("sid"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("s_{}", uuid::Uuid::new_v4().simple()));
        let mut journal =
            Journal::create_session(&self.config.kepik_home, &session_id, cwd_path, None, &model)?;
        if is_managed {
            journal.emit("meta", json!({"managed_space": true}))?;
        }
        if journal.is_folderless()? {
            return Err(invalid("This conversation has no project."));
        }
        let summary = summary_from_journal(&session_id, &journal, &journal.meta());
        self.sessions
            .write()
            .expect("daemon session registry lock poisoned")
            .insert(session_id, summary.clone());
        Ok(summary)
    }

    fn attach(&self, params: &Value) -> io::Result<Value> {
        let session_id = params
            .get("session_id")
            .or_else(|| params.get("session"))
            .or_else(|| params.get("sid"))
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("attach requires session_id"))?;
        // The socket already listens, so this leaves no gap before it.
        self.running_streams.flush(session_id);
        let journal = self.open_scoped_journal(session_id, true)?;
        let events = journal.events();
        let recovery = recover_events(events)?;
        self.rebuild_pending_gates(session_id, events);
        let meta = journal.meta();
        self.detect_model_facts(session_id, &meta, false);
        let summary = summary_from_journal(session_id, &journal, &meta);
        let actor_snapshot = self.actor_snapshot(session_id);
        let actor_running = actor_snapshot
            .as_ref()
            .map(|snapshot| snapshot.running)
            .unwrap_or(false);
        let recovery_required = !actor_running && journal.turn_is_open();
        let running_now = actor_running;
        let active_objective = actor_snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.active_objective.clone());
        let objective_reconciliations = actor_snapshot
            .as_ref()
            .map(|snapshot| snapshot.objective_reconciliations.clone())
            .unwrap_or_else(|| objective_reconciliations_from_events(events));
        let queue = actor_snapshot
            .map(|snapshot| snapshot.queue)
            .unwrap_or_else(|| self.queue_snapshot(session_id, events));
        let last_event_n = live_sequence_floor(events);
        self.event_seq
            .lock()
            .expect("event sequence lock poisoned")
            .entry(session_id.to_owned())
            .and_modify(|next| *next = (*next).max(last_event_n))
            .or_insert(last_event_n);
        let since_event_n = params.get("since_event_n").and_then(Value::as_u64);
        // Replay, the live tail, and the context projection are all derived from
        // the SAME journal prefix (`events`, refreshed above), so a client can
        // never receive a context fact that its replay prefix contradicts.
        let unverified = unverified_mutation_result_sequences(events);
        let context = current_context_projection(events);
        let session_usage = observed_journal_usage(events);
        self.remember_conversation(
            SessionSummary {
                running: running_now,
                ..summary.clone()
            },
            &meta,
        );
        let active_retry = running_now
            .then(|| crate::wire::active_retry(events))
            .flatten();
        let live_tail = if running_now || recovery_required {
            // Spool rows share the exact durable prefix with replay/context.
            // A live stream can contain frames published after this refresh;
            // mixing it into this attach would let a request start outrun its
            // `context` snapshot, then be deduped before the broadcast copy.
            // The attached socket receives post-prefix frames through its
            // subscribed live stream instead; do not borrow unbounded RAM.
            durable_live_tail(session_id, events, &unverified)
        } else {
            Vec::new()
        };
        let pending_gates =
            self.pending_gates
                .lock()
                .expect("pending gate lock poisoned")
                .values()
                .filter(|gate| gate.session_id == session_id)
                .filter_map(|gate| {
                    let mut value = serde_json::to_value(gate).ok()?;
                    if gate.kind == GateKind::Approval {
                        if let Some(scope) =
                            permissions::ApprovalScopeKey::from_description_and_preview(
                                &gate.description,
                                gate.preview.as_deref(),
                            )
                        {
                            value["scope_key"] = json!(scope.key);
                            value["scope_label"] = json!(scope.label);
                        }
                    }
                    Some(value)
                })
                .collect::<Vec<_>>();
        let attached_clients = self.attached_clients(session_id);
        // Read the selection boundary from the full prefix, not the replay
        // suffix; the client may already have acknowledged this journal row.
        let model_revision = events
            .iter()
            .rev()
            .find(|event| event.kind() == Some("meta") && event.get("model").is_some())
            .and_then(|event| event.n());
        let plan = kepik_core::tools::plan::project_plan_snapshot(events);
        let attach_revision = events.len() as u64;
        // All projections above share this read-only prefix. Its payloads can
        // now move directly into the response without another transcript copy.
        let replay = journal_replay(
            session_id,
            journal.into_events(),
            since_event_n,
            &unverified,
            false,
        );
        let snapshot = SessionSnapshot {
            session: SessionSummary {
                running: running_now,
                ..summary
            },
            recovery_required: recovery_required || recovery.requires_operator_review(),
            replay,
            queue,
            pending_gates,
            attached_clients,
            live_tail,
            attach_revision,
            recovery: serde_json::to_value(recovery).ok(),
            context,
        };
        let model = snapshot.session.model.clone();
        let session_cwd = snapshot.session.cwd.clone();
        let mut result = attach_result(
            snapshot,
            self.composer_metadata(&model, model_revision).as_ref(),
        );
        crate::wire::set_session_usage(&mut result, session_usage);
        self.add_model_state(&mut result, session_id, &meta);
        let is_managed = !self.config.folderless
            && (meta.get("managed_space").and_then(Value::as_bool) == Some(true)
                || self.is_managed_conversation_cwd(&session_cwd));
        result["history_replay"] = Value::Bool(true);
        if let Some(retry) = active_retry {
            result["active_retry"] = retry;
        }
        result["permissions"] = self.permissions_state(session_id, &meta);
        result["session"]["folderless"] = json!(self.config.folderless);
        result["session"]["managed_space"] = json!(is_managed);
        result["managed_space"] = json!(is_managed);
        result["connection_name"] = json!(self.settings.label(&meta));
        let provider = meta
            .get("connection")
            .and_then(Value::as_str)
            .unwrap_or_default();
        result["provider"] = json!(provider);
        result["connection_workspace_tools"] =
            json!(self.connection_workspace_tools(provider, &model));
        if provider.starts_with("custom-") {
            result["custom_provider_id"] = json!(provider);
        }
        if self.config.session_tools || !plan.is_empty() {
            result["todo"] = json!(plan.items);
            result["working_notes"] = json!(plan.notes);
        }
        result["turn_steps"] = json!(self.settings.steps());
        result["active_objective"] = serde_json::to_value(&active_objective).unwrap_or(Value::Null);
        result["objective_reconciliations"] =
            serde_json::to_value(&objective_reconciliations).unwrap_or_else(|_| json!([]));
        Ok(result)
    }

    fn state(&self, params: &Value) -> io::Result<Value> {
        self.attach(params)
    }

    async fn queue(&self, params: &Value) -> io::Result<Value> {
        let session_id = session_id_from(params, "queue")?;
        let string_param = |key: &str| {
            params
                .get(key)
                .map(|value| {
                    value
                        .as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| invalid(format!("queue {key} must be a string")))
                })
                .transpose()
        };
        let text = string_param("text")?;
        let attachments = attachments_rpc::parse_attachments_param(params)?;
        let mode = string_param("mode")?;
        let cqid = string_param("cqid")?;
        let reconciliation = string_param("reconciliation")?;
        if let Some(cqid) = &cqid {
            if (text.is_none() && attachments.is_empty())
                || cqid.trim().is_empty()
                || cqid.len() > 256
                || cqid.chars().any(char::is_control)
            {
                return Err(invalid("queue cqid requires text and a non-blank submission ID of at most 256 bytes without control characters"));
            }
            if kepik_core::storage::redaction::redact_text_full(cqid) != *cqid {
                return Err(invalid("queue cqid must be an opaque ID, not a credential"));
            }
        }
        self.refuse_disabled_images(session_id, &attachments)?;
        self.send_actor_queue_with_attachments(
            session_id,
            text,
            mode,
            cqid,
            reconciliation,
            attachments,
        )
        .await
    }

    async fn queue_edit(&self, params: &Value) -> io::Result<Value> {
        let session_id = session_id_from(params, "queue_edit")?.to_owned();
        let qid = params
            .get("qid")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("queue_edit requires qid"))?
            .to_owned();
        let text = params
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("queue_edit requires text"))?
            .to_owned();
        self.send_actor_queue_edit(&session_id, qid, text).await
    }

    async fn queue_cancel(&self, params: &Value) -> io::Result<Value> {
        let session_id = session_id_from(params, "queue_cancel")?.to_owned();
        let qid = params
            .get("qid")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("queue_cancel requires qid"))?
            .to_owned();
        self.send_actor_queue_cancel(&session_id, qid).await
    }

    async fn set_model(&self, params: &Value) -> io::Result<Value> {
        let session_id = session_id_from(params, "model")?.to_owned();
        let model = params
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|model| !model.is_empty())
            .ok_or_else(|| invalid("model requires non-empty model"))?
            .to_owned();
        require_real_model(Some(&model))?;
        if self
            .open_client_journal(&session_id)?
            .meta()
            .contains_key("connection")
        {
            return Err(invalid(
                "This model is pinned. Use /connect for a fresh session.",
            ));
        }
        self.send_actor_set_model(&session_id, model).await
    }

    fn is_session_running(&self, session_id: &str) -> bool {
        self.session_actors
            .lock()
            .expect("session actor lock poisoned")
            .get(session_id)
            .map(|actor| actor.running.load(Ordering::Acquire))
            .unwrap_or(false)
    }

    pub(crate) fn running_session_ids(&self) -> HashSet<String> {
        self.session_actors
            .lock()
            .expect("session actor lock poisoned")
            .iter()
            .filter(|(_, actor)| actor.running.load(Ordering::Acquire))
            .map(|(session_id, _)| session_id.clone())
            .collect()
    }

    fn actor_snapshot(&self, session_id: &str) -> Option<ActorSnapshot> {
        let actor = self
            .session_actors
            .lock()
            .expect("session actor lock poisoned")
            .get(session_id)
            .cloned()?;
        let snapshot = actor
            .snapshot
            .lock()
            .expect("actor snapshot lock poisoned")
            .clone();
        Some(snapshot)
    }

    fn queue_snapshot(
        &self,
        _session_id: &str,
        events: &[kepik_core::journal::JournalEvent],
    ) -> Vec<Value> {
        queue_items_from_events(events)
            .iter()
            .filter_map(|item| serde_json::to_value(item).ok())
            .collect()
    }

    /// Page older transcript frames without attaching a second time. Cursors
    /// address the underlying journal, including rows omitted from the wire.
    fn history_replay(&self, session_id: &str, params: &Value) -> io::Result<Value> {
        if params["projection"] != "replay" || params.get("start").is_some() {
            return Err(invalid(
                "history replay needs an exclusive before_event_n and no start",
            ));
        }
        let before = params["before_event_n"]
            .as_u64()
            .ok_or_else(|| invalid("history replay requires a non-negative before_event_n"))?;
        let limit = match params.get("limit") {
            Some(value) => value
                .as_u64()
                .filter(|n| *n > 0)
                .ok_or_else(|| invalid("history replay limit must be a positive integer"))?
                .min(HISTORY_PAGE_LIMIT),
            None => HISTORY_PAGE_LIMIT,
        } as usize;
        let journal = self.open_scoped_journal(session_id, true)?;
        let events = journal.events();
        let mut previous = None;
        let mut end = 0usize;
        for row in events {
            let n = row
                .n()
                .filter(|n| previous.is_none_or(|last| *n > last))
                .ok_or_else(|| invalid("history replay requires ordered journal positions"))?;
            if n < before {
                end += 1;
            }
            previous = Some(n);
        }
        if before > previous.map_or(0, |n| n.saturating_add(1)) {
            return Err(invalid("history changed, reopen the conversation"));
        }
        let start = end.saturating_sub(limit);
        let first = if start == 0 {
            0
        } else {
            events[start].n().expect("positions checked above")
        };
        // A receipt on the first row can refer to an action outside this page.
        // Match attach's outcome projection against the complete prefix.
        let unverified = unverified_mutation_result_sequences(events);
        let rows = journal.into_events().into_iter().take(end).skip(start);
        let replay = journal_replay(session_id, rows, None, &unverified, false);
        Ok(json!({
            "session_id": session_id,
            "replay": replay,
            "before_event_n": before,
            "start_event_n": first,
            "has_earlier": start > 0,
        }))
    }

    fn history(&self, params: &Value) -> io::Result<Value> {
        let session_id = session_id_from(params, "history")?;
        if params.get("projection").is_some() || params.get("before_event_n").is_some() {
            return self.history_replay(session_id, params);
        }
        let start = params.get("start").and_then(Value::as_u64).unwrap_or(0);
        let limit = params
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(HISTORY_PAGE_LIMIT)
            .clamp(1, HISTORY_PAGE_LIMIT);
        let turn_limit = params
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(20)
            .clamp(1, HISTORY_PAGE_LIMIT) as usize;
        let journal = self.open_scoped_journal(session_id, true)?;
        let all_events = journal.events();
        let total = all_events.len();
        let (turns, total_turns) = turn_summaries(all_events, turn_limit);
        let events = all_events
            .iter()
            .filter(|event| event.n().unwrap_or_default() >= start)
            .take(limit as usize)
            .map(|event| {
                let mut value = event.to_value();
                if let Some(fields) = value.as_object_mut() {
                    match event.kind() {
                        Some("user") if event.get("attachments").is_some() => {
                            fields.remove("media");
                            fields.remove("provider_text");
                        }
                        Some("assistant") => {
                            // Keep journal positions for paging, and the same public
                            // assistant projection used by attach and replay.
                            crate::wire::project_assistant(fields);
                            // Recovery compares the original pending action against its
                            // receipt. Only history needs the structured tool arguments.
                            if let (Some(public), Some(calls)) = (
                                fields.get_mut("tool_calls").and_then(Value::as_array_mut),
                                event.get("tool_calls").and_then(Value::as_array),
                            ) {
                                if public.len() == calls.len() {
                                    for (row, call) in public.iter_mut().zip(calls) {
                                        if row["id"].is_string()
                                            && row["name"].is_string()
                                            && call["arguments"].is_object()
                                        {
                                            row["arguments"] = call["arguments"].clone();
                                        }
                                    }
                                }
                            }
                            for name in ["n", "ts", "kind"] {
                                if let Some(field) = event.get(name) {
                                    fields.insert(name.into(), field.clone());
                                }
                            }
                        }
                        Some("stream_thinking") => {
                            fields.retain(|name, _| {
                                matches!(name.as_str(), "n" | "ts" | "kind" | "event_n" | "turn_id")
                            });
                            if let Some(frame) = crate::wire::public_reasoning(session_id, event) {
                                fields.insert("event".into(), json!("thinking"));
                                fields.insert("payload".into(), frame.payload);
                            }
                        }
                        _ => {}
                    }
                }
                value
            })
            .collect::<Vec<_>>();
        Ok(json!({
            "session_id": session_id,
            "events": events,
            "total": total,
            "turns": turns,
            "total_turns": total_turns,
        }))
    }

    /// Serve the pure issue-ready report for one session.
    ///
    /// Read-only end to end: the journal is opened through the same guarded
    /// reader `history` uses (it never creates a session, never appends, and
    /// never repairs a torn tail), the builder in
    /// `kepik_core::diagnostics::report` decides what may leave the process,
    /// and this method writes no file, opens no browser, and contacts nothing.
    /// Saving the Markdown is the client's decision.
    ///
    /// A fail-closed refusal is an RPC failure with no `markdown` and no
    /// `issue_url`, so a client can never mistake "nothing was emitted" for an
    /// empty-but-publishable report.
    fn report(&self, params: &Value) -> io::Result<Value> {
        let session_id = session_id_from(params, "report")?;
        let journal = self.open_scoped_journal(session_id, true)?;
        let events = journal.events();
        let model = last_recorded_model(events);
        // The `version` RPC reports this same manifest value; the report must
        // never claim a build the daemon is not running.
        let version = self.version().running_version;
        match build_report(ReportInput {
            version: &version,
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            model: &model,
            session_id,
            events,
        }) {
            ReportOutcome::Ready {
                markdown,
                issue_url,
            } => Ok(json!({"markdown": markdown, "issue_url": issue_url})),
            // The reason is already a fixed fail-closed constant; it still
            // passes through the shared redactor so no future reason text can
            // carry a credential out of the daemon.
            ReportOutcome::Refused { reason } => Err(invalid(report_refusal_message(&reason))),
        }
    }

    async fn shutdown_idle_session_actor(
        &self,
        session_id: &str,
    ) -> Result<(), (&'static str, String)> {
        if self.is_session_running(session_id) {
            return Err((
                "turn_in_progress",
                format!("cannot mutate session '{session_id}' while a turn is in progress"),
            ));
        }
        let handle = self
            .session_actors
            .lock()
            .expect("session actor lock poisoned")
            .get(session_id)
            .cloned();
        if let Some(handle) = handle {
            if handle.running.load(Ordering::Acquire) {
                return Err((
                    "turn_in_progress",
                    format!("cannot mutate session '{session_id}' while a turn is in progress"),
                ));
            }
            let (ack_tx, ack_rx) = oneshot::channel();
            if handle
                .tx
                .send(SessionActorCommand::ShutdownIfIdle { ack: ack_tx })
                .await
                .is_err()
                || ack_rx.await != Ok(true)
            {
                return Err((
                    "turn_in_progress",
                    format!("cannot confirm that session '{session_id}' is idle"),
                ));
            }
            self.remove_actor_if_generation(session_id, handle.generation);
        }
        Ok(())
    }

    async fn fork_session(
        &self,
        params: &Value,
        at_turn: bool,
    ) -> Result<Value, (&'static str, String)> {
        let source_session_id = session_id_from(params, "fork")
            .map_err(|err| ("fork", err.to_string()))?
            .to_owned();
        if self.is_session_running(&source_session_id) {
            return Err((
                "turn_in_progress",
                format!("cannot fork session '{source_session_id}' while a turn is in progress"),
            ));
        }
        let mut source = self
            .open_client_journal(&source_session_id)
            .map_err(|err| ("fork", err.to_string()))?;
        source.refresh().map_err(|err| ("fork", err.to_string()))?;
        let boundary = if at_turn {
            if source.turn_is_open() {
                return Err(("fork", "Finish the current turn before branching.".into()));
            }
            let events = source.read_all().map_err(|e| ("fork", e.to_string()))?;
            Some(message_boundary(&events, params)?)
        } else {
            None
        };
        let new_session_id = format!("sess_{}", uuid::Uuid::new_v4().simple());
        let child = source
            .fork(&new_session_id, boundary)
            .map_err(|err| ("fork", err.to_string()))?;
        let copied_events = child
            .read_all()
            .map_err(|err| ("fork", err.to_string()))?
            .len();
        let summary = summary_from_journal(&new_session_id, &child, &child.meta());
        self.sessions
            .write()
            .expect("daemon session registry lock poisoned")
            .insert(new_session_id.clone(), summary);
        Ok(json!({
            "session_id": new_session_id,
            "source_session_id": source_session_id,
            "copied_events": copied_events,
        }))
    }

    async fn edit_turn(&self, params: &Value) -> Result<Value, (&'static str, String)> {
        let session_id =
            session_id_from(params, "edit_turn").map_err(|err| ("edit_turn", err.to_string()))?;
        let outcome = self
            .truncate_turns(session_id, HistoryCut::Before(params), "edit")
            .await?;
        Ok(json!({
            "session_id": session_id,
            "turn_id": params["turn_id"],
            "removed_turns": outcome.removed_turns,
            "file_mutations_present": outcome.file_mutations_present,
        }))
    }

    async fn undo_session(&self, params: &Value) -> Result<Value, (&'static str, String)> {
        let session_id = session_id_from(params, "undo")
            .map_err(|err| ("undo", err.to_string()))?
            .to_owned();
        let outcome = self
            .truncate_turns(&session_id, HistoryCut::Last(1), "undo")
            .await?;
        Ok(json!({
            "session_id": session_id,
            "undone_turns": outcome.removed_turns,
            "remaining_events": outcome.remaining_events,
            "file_mutations_present": outcome.file_mutations_present,
        }))
    }

    async fn rewind_session(&self, params: &Value) -> Result<Value, (&'static str, String)> {
        let session_id = session_id_from(params, "rewind")
            .map_err(|err| ("rewind", err.to_string()))?
            .to_owned();
        let turns = match params.get("turns") {
            None | Some(Value::Null) => 1usize,
            Some(value) => {
                let raw = value
                    .as_u64()
                    .filter(|n| *n >= 1)
                    .ok_or_else(|| ("rewind", "rewind turns must be an integer >= 1".to_owned()))?;
                usize::try_from(raw)
                    .map_err(|_| ("rewind", "rewind turns is too large".to_owned()))?
            }
        };
        let outcome = self
            .truncate_turns(&session_id, HistoryCut::Last(turns), "rewind")
            .await?;
        Ok(json!({
            "session_id": session_id,
            "rewound_turns": outcome.removed_turns,
            "remaining_events": outcome.remaining_events,
            "file_mutations_present": outcome.file_mutations_present,
        }))
    }

    async fn truncate_turns(
        &self,
        session_id: &str,
        cut: HistoryCut<'_>,
        reason: &'static str,
    ) -> Result<TurnTruncateOutcome, (&'static str, String)> {
        self.shutdown_idle_session_actor(session_id).await?;
        let mut journal = self
            .open_client_journal(session_id)
            .map_err(|err| (reason, err.to_string()))?;
        let _lease = journal
            .try_acquire_turn_lease()
            .map_err(|err| ("turn_in_progress", err.to_string()))?;
        journal.refresh().map_err(|err| (reason, err.to_string()))?;
        let events = journal
            .read_all()
            .map_err(|err| (reason, err.to_string()))?;
        let turn_starts = turn_start_indices(&events);
        if turn_starts.is_empty() {
            return Err((
                "nothing_to_undo",
                format!("no turns to {reason} in session '{session_id}'"),
            ));
        }
        let removed_turns = match cut {
            HistoryCut::Last(turns) => turns.min(turn_starts.len()),
            HistoryCut::Before(params) => {
                let latest = events[*turn_starts.last().unwrap()]
                    .get("turn_id")
                    .and_then(Value::as_str);
                if journal.turn_is_open()
                    || latest.is_none()
                    || latest != params["latest_turn_id"].as_str()
                {
                    return Err((
                        "stale_turn",
                        "Conversation changed. Reopen it before editing.".into(),
                    ));
                }
                let boundary = json!({"turn_id":params["turn_id"],"boundary":"before"});
                let start =
                    message_boundary(&events, &boundary).map_err(|(_, msg)| ("edit_turn", msg))?;
                let index = turn_starts
                    .binary_search(&start)
                    .map_err(|_| ("edit_turn", "Unknown message.".to_owned()))?;
                let end = turn_starts.get(index + 1).copied().unwrap_or(events.len());
                if !events[start..end].iter().any(|e| e.kind() == Some("user")) {
                    return Err(("edit_turn", "Select a user message.".into()));
                }
                turn_starts.len() - index
            }
        };
        let cut_idx = turn_starts[turn_starts.len() - removed_turns];
        let file_mutations_present = events_have_file_mutations(&events[cut_idx..]);
        journal
            .cut_and_archive(cut_idx, reason, None)
            .map_err(|err| (reason, err.to_string()))?;
        let remaining = journal
            .read_all()
            .map_err(|err| (reason, err.to_string()))?;
        let last_event_n = live_sequence_floor(&remaining);
        self.event_seq
            .lock()
            .expect("event sequence lock poisoned")
            .entry(session_id.to_owned())
            .and_modify(|next| *next = (*next).max(last_event_n))
            .or_insert(last_event_n);
        self.rebuild_pending_gates(session_id, &remaining);
        let meta = journal.meta();
        let summary = summary_from_journal(session_id, &journal, &meta);
        self.remember_conversation(
            SessionSummary {
                running: false,
                ..summary
            },
            &meta,
        );
        Ok(TurnTruncateOutcome {
            removed_turns,
            remaining_events: remaining.len(),
            file_mutations_present,
        })
    }

    fn tools_report(&self, params: &Value) -> io::Result<Value> {
        let session_id = params
            .get("session_id")
            .or_else(|| params.get("session"))
            .or_else(|| params.get("sid"))
            .and_then(Value::as_str);
        let meta = session_id
            .and_then(|sid| self.open_client_journal(sid).ok())
            .map(|mut journal| {
                let _ = journal.refresh();
                journal.meta()
            })
            .unwrap_or_default();
        let perms = self.resolve_turn_permissions(&meta);
        let capabilities = self.capabilities_report_for_meta(&meta);
        let enabled_tools = capabilities
            .get("enabled_tools")
            .cloned()
            .unwrap_or_else(|| json!([]));
        let effects_posture = capabilities
            .get("effects_posture")
            .and_then(Value::as_str)
            .unwrap_or("off");
        let tools_posture = capabilities
            .get("tools_posture")
            .and_then(Value::as_str)
            .unwrap_or(effects_posture);
        let effective_mutating =
            EffectsCapabilities::for_access(perms.posture, perms.workspace_access, perms.network)
                .is_mutating();
        let read_only =
            !effective_mutating && (self.config.read_only_slice || tools_posture == "read");
        Ok(json!({
            "session_id": session_id,
            "tools": enabled_tools,
            "descriptors": capabilities.get("tools").cloned().unwrap_or_else(|| json!([])),
            "effects_posture": effects_posture,
            "tools_posture": tools_posture,
            "read_only": read_only,
        }))
    }

    fn agent_profile(&self, params: &Value) -> io::Result<Value> {
        let session_id = params
            .get("session_id")
            .or_else(|| params.get("session"))
            .or_else(|| params.get("sid"))
            .and_then(Value::as_str);
        let model = session_id
            .and_then(|sid| self.open_client_journal(sid).ok())
            .and_then(|mut journal| {
                let _ = journal.refresh();
                journal
                    .meta()
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| self.configured_default_model());
        let capabilities = self.capabilities_report();
        let effects_posture = capabilities
            .get("effects_posture")
            .and_then(Value::as_str)
            .unwrap_or("off");
        Ok(json!({
            "session_id": session_id,
            "model": model,
            "effects_posture": effects_posture,
            "context_spine": self.config.context_spine,
            "completion_honesty_gate": true,
            "subagents_enabled": self.config.subagents,
            "deepthink_enabled": self.config.deepthink_enabled(),
            "protocol": kepik_types::PROTOCOL,
        }))
    }

    fn context(&self, params: &Value) -> io::Result<Value> {
        let session_id = session_id_from(params, "context")?;
        let journal = self.open_scoped_journal(session_id, true)?;
        let events = journal.events();
        let user_messages = events
            .iter()
            .filter(|event| event.kind() == Some("user"))
            .count();
        let assistant_messages = events
            .iter()
            .filter(|event| event.kind() == Some("assistant"))
            .count();
        let tool_receipts = events
            .iter()
            .filter(|event| event.kind() == Some("tool_result"))
            .count();
        Ok(json!({
            "session": session_id,
            "events": events.len(),
            "user_messages": user_messages,
            "assistant_messages": assistant_messages,
            "tool_receipts": tool_receipts,
            "token_estimate": null,
            "authoritative": false,
            "reason": "context budgeting parity is not implemented yet",
        }))
    }

    fn replay_batch(&self, params: &Value) -> io::Result<ReplayBatch> {
        let session_id = session_id_from(params, "replay")?.to_owned();
        let since_event_n = params.get("since_event_n").and_then(Value::as_u64);
        let journal = self.open_scoped_journal(&session_id, true)?;
        let prefix = journal.events();
        let unverified = unverified_mutation_result_sequences(prefix);
        let events = journal_replay(
            &session_id,
            journal.into_events(),
            since_event_n,
            &unverified,
            true,
        );
        let cursor = events
            .iter()
            .filter_map(|event| event.journal_n)
            .max()
            .or(since_event_n)
            .unwrap_or_default();
        let batch = ReplayBatch {
            session_id,
            events,
            cursor,
        };
        #[cfg(test)]
        if let Some(after_replay_snapshot) = &self.after_replay_snapshot {
            after_replay_snapshot();
        }
        Ok(batch)
    }

    fn replay_response(request: &RpcRequest, batch: &ReplayBatch) -> RpcResponse {
        RpcResponse::ok(
            request,
            json!({
                "replayed": true,
                "session": batch.session_id,
                "count": batch.events.len(),
                "cursor": batch.cursor,
            }),
        )
    }

    async fn connection(self: Arc<Self>, stream: TcpStream) -> io::Result<()> {
        let socket = accept_async_with_config(
            stream,
            // `WebSocketConfig` is `#[non_exhaustive]` since tungstenite 0.26:
            // build from `default()` so every untouched field keeps its
            // upstream default, exactly as the previous struct-update literal.
            Some(
                WebSocketConfig::default()
                    .max_message_size(Some(MAX_WEBSOCKET_MESSAGE_BYTES))
                    .max_frame_size(Some(MAX_WEBSOCKET_MESSAGE_BYTES)),
            ),
        )
        .await
        .map_err(|error| io::Error::other(error.to_string()))?;
        self.serve_socket(socket).await
    }

    fn invalid_request_response(text: &str, error: &serde_json::Error) -> RpcResponse {
        // A request can fail shape validation after its correlation fields were
        // already valid JSON (for example, a missing/non-string method). Keep
        // that identity in the protocol error so the client can settle the
        // matching in-flight request. Completely malformed JSON has no safely
        // recoverable identity and remains uncorrelated.
        let object = serde_json::from_str::<Value>(text)
            .ok()
            .and_then(|value| value.as_object().cloned());
        let non_null = |value: Option<&Value>| value.filter(|value| !value.is_null()).cloned();
        let req_id = object.as_ref().and_then(|object| {
            non_null(object.get("req_id")).or_else(|| non_null(object.get("id")))
        });
        let id = object.as_ref().and_then(|object| {
            non_null(object.get("id")).or_else(|| non_null(object.get("req_id")))
        });
        RpcResponse {
            req_id,
            id,
            result: None,
            error: Some(kepik_types::RpcError {
                code: "invalid_request".into(),
                message: error.to_string(),
                data: None,
            }),
            extra: Map::new(),
        }
    }

    async fn serve_socket<S>(self: Arc<Self>, socket: WebSocketStream<S>) -> io::Result<()>
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let connection = self.connections.register();
        let connection_id = connection.id;
        // The drain waiter sleeps until the last connection is gone. This
        // guard wakes it on every exit path, including the early `?` returns
        // of a broken socket.
        let connection_guard = ConnectionGuard {
            registration: connection,
            active_connections: self.active_connections.clone(),
        };
        let mut shutdown_connections = self.shutdown_connections.subscribe();
        let (mut sink, mut source) = socket.split();
        let mut event_rx: Option<broadcast::Receiver<WireEvent>> = None;
        let mut attached_session: Option<String> = None;
        // Keep at most one read projection for active child inspection on
        // this socket. Even an idle inspector releases it at the next ping.
        let mut thread_root = None;
        // Transport sequence of the newest broadcast event this socket
        // actually forwarded. Reported in the resync marker as diagnostics;
        // it is NOT a journal cursor and replay recovery never uses it.
        let mut last_forwarded_event_n = 0_u64;
        let mut attached_through = 0;
        let mut text_through = 0;
        let mut attach_barrier = false;
        let mut buffered_events = Vec::new();
        // Off-loop `models` requests (provider catalog fetches). Aborted when
        // the connection ends so they cannot hold the writer open.
        let mut model_requests = tokio::task::JoinSet::new();
        // Only this socket can cancel its own catalog and interactive sign-in work.
        let mut picker_stops =
            std::collections::HashMap::<u64, oneshot::Sender<oneshot::Sender<()>>>::new();
        let mut library_requests = tokio::task::JoinSet::new();
        let mut heartbeat = tokio::time::interval(PING_INTERVAL);
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        heartbeat.tick().await;
        let (outgoing_tx, mut outgoing_rx) = mpsc::channel::<Message>(CONNECTION_OUTBOX_CAPACITY);
        let writer = tokio::spawn(async move {
            while let Some(message) = outgoing_rx.recv().await {
                tokio::time::timeout(CONNECTION_WRITE_TIMEOUT, sink.send(message))
                    .await
                    .map_err(|_| {
                        io::Error::new(io::ErrorKind::TimedOut, "client socket write timed out")
                    })?
                    .map_err(|error| io::Error::other(error.to_string()))?;
            }
            tokio::time::timeout(CONNECTION_WRITE_TIMEOUT, sink.close())
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "client close timed out"))?
                .map_err(|error| io::Error::other(error.to_string()))?;
            Ok::<(), io::Error>(())
        });

        let result: io::Result<()> = async { loop {
            tokio::select! {
                biased;
                _ = shutdown_connections.changed() => break Ok(()),
                message = source.next() => {
                    let Some(message) = message else { break Ok(()) };
                    let message = message.map_err(|error| io::Error::other(error.to_string()))?;
                    match message {
                        Message::Text(text) => {
                            let request = match serde_json::from_str::<RpcRequest>(&text) {
                                Ok(request) => request,
                                Err(error) => {
                                    let response = Self::invalid_request_response(&text, &error);
                                    let frame = serde_json::to_string(&ServerFrame::response(response))
                                        .map_err(|error| io::Error::other(error.to_string()))?;
                                    enqueue_socket_message(&outgoing_tx, Message::Text(frame.into())).await?;
                                    continue;
                                }
                            };
                            #[cfg(test)]
                            if let Some(response) = self.refuse_preview_rpc(&request) {
                                let frame = serde_json::to_string(&ServerFrame::response(response))
                                    .map_err(|error| io::Error::other(error.to_string()))?;
                                enqueue_socket_message(&outgoing_tx, Message::Text(frame.into())).await?;
                                continue;
                            }
                            if self.admin_session.as_deref().is_some_and(|sid| !admin_session::allows(sid, &request, || self.mutation_target_session(&request).and_then(Result::ok))) {
                                let response = RpcResponse::failure(&request, "admin_scope", "This request does not belong to the active administrator chat.");
                                let frame = serde_json::to_string(&ServerFrame::response(response))
                                    .map_err(|error| io::Error::other(error.to_string()))?;
                                enqueue_socket_message(&outgoing_tx, Message::Text(frame.into())).await?;
                                continue;
                            }
                            let request_method = request.method.clone();
                            let allow_parts = matches!(request_method.as_str(), "attach" | "state" | "history" | "subagent_thread")
                                && request.correlation_id().is_some()
                                && request.params["reply_parts"] == true;

                            // A provider catalog fetch can take up to its 15s
                            // deadline. Answer it from a task so chat, steer,
                            // and gate requests on this socket keep flowing;
                            // req_id correlation makes out-of-order replies
                            // safe. This path never touches attach state.
                            if (request_method == "providers" || (self.admin_session.is_some() && request_method == "settings"))
                                && request.params["op"] == "switch_model"
                                && !session_id_from(&request.params, "switch_model").is_ok_and(|sid| Some(sid) == attached_session.as_deref())
                            {
                                let reply = RpcResponse::failure(&request, NOT_ATTACHED_CODE, "Attach to this conversation before switching providers.");
                                let frame = serde_json::to_string(&ServerFrame::response(reply)).map_err(io::Error::other)?;
                                enqueue_socket_message(&outgoing_tx, Message::Text(frame.into())).await?;
                                continue;
                            }
                            if matches!(request_method.as_str(), "models" | "settings" | "providers") {
                                picker_stops.retain(|_, stop| !stop.is_closed());
                                if matches!(request_method.as_str(), "settings" | "providers")
                                    && request.params["op"] == "cancel_pending"
                                {
                                    if let Some(stop) = request.params["request_id"].as_u64().and_then(|id| picker_stops.remove(&id)) {
                                        let (done, wait) = oneshot::channel();
                                        if stop.send(done).is_ok() {
                                            let _ = wait.await;
                                        }
                                    }
                                    let reply = RpcResponse::ok(&request, json!({}));
                                    let frame = serde_json::to_string(&ServerFrame::response(reply)).map_err(io::Error::other)?;
                                    enqueue_socket_message(&outgoing_tx, Message::Text(frame.into())).await?;
                                    continue;
                                }
                                let (requests, limit, code, message) =
                                    if request_method == "settings" && request.params["op"] == "library" {
                                        (&mut library_requests, MAX_INFLIGHT_LIBRARY_REQUESTS,
                                         "library_busy", "Conversation search is busy. Try again.")
                                    } else {
                                        (&mut model_requests, MAX_INFLIGHT_MODEL_REQUESTS,
                                         "models_busy", "too many model catalog requests are in flight on this connection")
                                    };
                                // Retire finished tasks even when the biased select loop
                                // receives the next page before its join arm can run.
                                while requests.try_join_next().is_some() {}
                                if requests.len() >= limit {
                                    let response = RpcResponse::failure(&request, code, message);
                                    let frame = serde_json::to_string(&ServerFrame::response(response))
                                        .map_err(|error| io::Error::other(error.to_string()))?;
                                    enqueue_socket_message(&outgoing_tx, Message::Text(frame.into())).await?;
                                    continue;
                                }
                                let daemon = self.clone();
                                let outgoing = outgoing_tx.clone();
                                let cancellable = request_method == "models"
                                    || (matches!(request_method.as_str(), "settings" | "providers")
                                        && matches!(
                                            request.params["op"].as_str(),
                                            Some("connect" | "add_account" | "preview_provider")
                                        )
                                        && !matches!(
                                            request.params["provider"].as_str(),
                                            Some("logout" | "forget_router")
                                        ));
                                let stop = request.correlation_id().and_then(Value::as_u64).filter(|_|cancellable).map(|id| {
                                    let (send, receive) = oneshot::channel();
                                    picker_stops.insert(id,send);
                                    receive
                                });
                                requests.spawn(async move {
                                    let response = if let Some(stop) = stop {
                                        let cancelled = RpcResponse::failure(&request, "cancelled","Request cancelled.");
                                        let outcome = tokio::select! {
                                            biased;
                                            done = stop => Err(done),
                                            result = daemon.handle_request(request) => Ok(result),
                                        };
                                        // The losing future, including the settings lock and
                                        // login listener, has been dropped before acknowledging.
                                        match outcome {
                                            Ok(response) => response,
                                            Err(done) => {
                                                if let Ok(done) = done { let _ = done.send(()); }
                                                cancelled
                                            }
                                        }
                                    } else {daemon.handle_request(request).await};
                                    if let Ok(frame) = serde_json::to_string(&ServerFrame::response(response)) {
                                        // A closed or stalled client is handled
                                        // by the main loop and writer.
                                        let _ = enqueue_socket_message(&outgoing, Message::Text(frame.into())).await;
                                    }
                                });
                                continue;
                            }

                            let attach_session = (request.method == "attach")
                                .then(|| {
                                    request
                                        .params
                                        .get("session_id")
                                        .or_else(|| request.params.get("session"))
                                        .or_else(|| request.params.get("sid"))
                                        .and_then(Value::as_str)
                                        .map(str::to_owned)
                                })
                                .flatten();
                            if attach_session.is_some() {
                                attach_barrier = true;
                            }

                            if let Some(target) = self.mutation_target_session(&request) {
                                let refusal = match target {
                                    Ok(session) if attached_session.as_deref() == Some(session.as_str()) => None,
                                    Ok(session) => Some(format!(
                                        "{} requires this connection to be attached to session {session}; send attach first",
                                        request.method
                                    )),
                                    Err(message) => Some(message),
                                };
                                if let Some(message) = refusal {
                                    let response = RpcResponse::failure(&request, NOT_ATTACHED_CODE, message);
                                    let frame = serde_json::to_string(&ServerFrame::response(response))
                                        .map_err(|error| io::Error::other(error.to_string()))?;
                                    enqueue_socket_message(&outgoing_tx, Message::Text(frame.into())).await?;
                                    continue;
                                }
                            }

                            let replay_batch = if request.method == "replay" {
                                Some(self.replay_batch(&request.params))
                            } else {
                                None
                            };

                            if let Some(Err(error)) = replay_batch.as_ref() {
                                let response = RpcResponse {
                                    req_id: request.req_id.clone(),
                                    id: request.id.clone().or_else(|| request.req_id.clone()),
                                    result: None,
                                    error: Some(kepik_types::RpcError {
                                        code: "replay".into(),
                                        message: error.to_string(),
                                        data: None,
                                    }),
                                    extra: Map::new(),
                                };
                                let frame = serde_json::to_string(&ServerFrame::response(response))
                                    .map_err(|error| io::Error::other(error.to_string()))?;
                                enqueue_socket_message(&outgoing_tx, Message::Text(frame.into())).await?;
                                continue;
                            }

                            let replay_batch = replay_batch.and_then(Result::ok);
                            let mut pending_rx = attach_session
                                .as_deref()
                                .or_else(|| replay_batch.as_ref().map(|batch| batch.session_id.as_str()))
                                .map(|sid| (sid.to_owned(), self.subscribe_session_events(sid)));
                            let mut response = self
                                .handle_request_from_socket(request, Some(connection_id), replay_batch.as_ref(), &mut thread_root)
                                .await;
                            let previous_session = attached_session.clone();
                            let attach_queue = if attach_session.is_some() && response.error.is_none() {
                                response
                                    .result
                                    .as_ref()
                                    .and_then(|result| result.get("queue"))
                                    .and_then(Value::as_array)
                                    .cloned()
                            } else {
                                None
                            };
                            // attach_revision counts rows. Journal n starts at zero
                            // and can have gaps in an imported session.
                            let through = response.result.as_ref()
                                .and_then(|result| result["session"].get("last_event_n"))
                                .and_then(Value::as_u64)
                                .unwrap_or_default();
                            let streamed = crate::wire::streamed_through(response.result.as_ref());
                            let large = if allow_parts {
                                crate::connection::take_large_reply(&mut response)?
                            } else {
                                None
                            };
                            // Dispatch refusal authorizes neither membership nor retained frames.
                            let accepted = response.error.is_none();
                            let replay_batch = replay_batch.filter(|_| accepted);
                            if accepted {
                                if request_method == "detach" {
                                    attached_session = None;
                                    attach_barrier = false;
                                    event_rx = None;
                                    connection_guard.registration.detach();
                                } else if let Some(session) = attach_session {
                                    attached_through = through;
                                    text_through = streamed;
                                    attached_session = Some(session);
                                    if let Some((_, rx)) = pending_rx.take() {
                                        event_rx = Some(rx);
                                    }
                                    connection_guard.registration.attach(attached_session.clone());
                                } else if request_method == "new" {
                                    let session = response
                                        .result
                                        .as_ref()
                                        .and_then(|result| result.get("session"))
                                        .and_then(|session| session.get("session_id"))
                                        .and_then(Value::as_str)
                                        .map(str::to_owned);
                                    if let Some(session_id) = session {
                                        event_rx = Some(self.subscribe_session_events(&session_id));
                                        attached_through = 0;
                                        text_through = 0;
                                        attached_session = Some(session_id);
                                        connection_guard.registration.attach(attached_session.clone());
                                    }
                                }
                            } else if let Some((pending_sid, rx)) = pending_rx.take() {
                                drop(rx);
                                self.cleanup_session_event_tx(&pending_sid);
                            }

                            if let Some(batch) = &replay_batch {
                                attached_through = 0;
                                text_through = 0;
                                attached_session = Some(batch.session_id.clone());
                                if let Some((_, rx)) = pending_rx.take() {
                                    event_rx = Some(rx);
                                }
                                connection_guard.registration.attach(attached_session.clone());
                            }
                            if previous_session != attached_session {
                                thread_root = None;
                                if let Some(previous) = previous_session {
                                    self.cleanup_session_event_tx(&previous);
                                    self.release_subagents_if_orphaned(&previous, "client_detach").await;
                                }
                            }
                            if let Some(batch) = replay_batch {
                                for event in batch.events {
                                    let frame = serde_json::to_string(&ServerFrame::Event { event })
                                        .map_err(|error| io::Error::other(error.to_string()))?;
                                    enqueue_socket_message(&outgoing_tx, Message::Text(frame.into())).await?;
                                }
                            }

                            crate::connection::enqueue_reply(&outgoing_tx, response, large).await?;
                            if let Some(queue) = attach_queue.filter(|queue| accepted && !queue.is_empty()) {
                                let session = attached_session
                                    .as_deref()
                                    .ok_or_else(|| invalid("attach did not establish a session"))?;
                                let queue_event = WireEvent::live(
                                    session,
                                    self.next_event_n(session),
                                    "queue_state",
                                    json!({
                                        "v": 1,
                                        "queue": queue,
                                        "phase": if self.is_session_running(session) { "running" } else { "idle" },
                                        "turn_running": self.is_session_running(session),
                                        "ts": unix_seconds(),
                                    }),
                                );
                                let frame = serde_json::to_string(&ServerFrame::Event {
                                    event: queue_event,
                                })
                                .map_err(|error| io::Error::other(error.to_string()))?;
                                enqueue_socket_message(&outgoing_tx, Message::Text(frame.into())).await?;
                            }
                            if attach_barrier && attached_session.is_some() {
                                for event in buffered_events.drain(..) {
                                    let frame = serde_json::to_string(&ServerFrame::Event { event })
                                        .map_err(|error| io::Error::other(error.to_string()))?;
                                    enqueue_socket_message(&outgoing_tx, Message::Text(frame.into())).await?;
                                }
                                attach_barrier = false;
                            }
                        }
                        Message::Close(_) => break Ok(()),
                        Message::Ping(payload) => {
                            enqueue_socket_message(&outgoing_tx, Message::Pong(payload)).await?;
                        }
                        Message::Binary(_) | Message::Pong(_) | Message::Frame(_) => {}
                    }
                }
                event = async {
                    match event_rx.as_mut() {
                        Some(rx) => rx.recv().await,
                        None => std::future::pending().await,
                    }
                } => {
                    match event {
                        Ok(mut event) => {
                            if !self.connections.attached_to(connection_id, &event.session_id) {
                                continue;
                            }
                            #[cfg(test)]
                            if self.account_preview().is_some_and(|preview| !preview.created_here(&event.session_id)) {
                                continue;
                            }
                            // We subscribe before reading the journal. A delayed broadcast
                            // cannot restart a wait already settled by that snapshot.
                            if event.event == "provider_retry"
                                && event.extra.remove("retry_n")
                                    .and_then(|n| n.as_u64())
                                    .is_some_and(|n| n > 0 && n <= attached_through)
                            {
                                continue;
                            }
                            if matches!(event.event.as_str(), "text" | "thinking")
                                && event.event_n.is_some_and(|n| n <= text_through)
                            {
                                continue;
                            }
                            if attach_barrier && attached_session.is_none() {
                                buffered_events.push(event);
                                continue;
                            }
                            if let Some(n) = event.event_n {
                                last_forwarded_event_n = n;
                            }
                            let frame = serde_json::to_string(&ServerFrame::Event { event })
                                .map_err(|error| io::Error::other(error.to_string()))?;
                            enqueue_socket_message(&outgoing_tx, Message::Text(frame.into())).await?;
                        }
                        Err(broadcast::error::RecvError::Lagged(dropped)) => {
                            // This socket lagged the live broadcast and lost
                            // frames it can never see again. An unscoped
                            // "error" frame would be discarded by any client
                            // that filters events by session, and continuing to
                            // stream would silently omit the gap. The
                            // contract is: tell this client exactly what
                            // it lost (session-scoped), then close so its
                            // reconnect/attach path replays the authoritative
                            // journal rows. The session actor is untouched —
                            // a slow client must never stop a running turn.
                            if let Some(session_id) = attached_session.clone() {
                                let marker = WireEvent::live(
                                    session_id.clone(),
                                    0,
                                    "resync_required",
                                    json!({
                                        "reason": "broadcast_lag",
                                        "dropped": dropped,
                                        "last_event_n": last_forwarded_event_n,
                                    }),
                                );
                                let frame = serde_json::to_string(&ServerFrame::Event { event: marker })
                                    .map_err(|error| io::Error::other(error.to_string()))?;
                                // Best effort: a client this slow may have a
                                // full outbox. Failure still ends in a close.
                                let _ = enqueue_socket_message_with_timeout(
                                    &outgoing_tx,
                                    Message::Text(frame.into()),
                                    RESYNC_MARKER_DEADLINE,
                                )
                                .await;
                            }
                            break Ok(());
                        }
                        Err(broadcast::error::RecvError::Closed) => break Ok(()),
                    }
                }
                _ = heartbeat.tick() => {
                    thread_root = None;
                    enqueue_socket_message(&outgoing_tx, Message::Ping(Bytes::new())).await?;
                }
                Some(_) = model_requests.join_next(), if !model_requests.is_empty() => {}
                Some(_) = library_requests.join_next(), if !library_requests.is_empty() => {}
            }
        } }.await;
        connection_guard.registration.detach();
        drop(event_rx);
        if let Some(session_id) = attached_session {
            self.cleanup_session_event_tx(&session_id);
            self.release_subagents_if_orphaned(&session_id, "client_disconnect")
                .await;
        }
        model_requests.abort_all();
        library_requests.abort_all();
        while library_requests.join_next().await.is_some() {}
        while model_requests.join_next().await.is_some() {}
        result?;
        drop(outgoing_tx);
        let writer_result = writer
            .await
            .map_err(|error| io::Error::other(error.to_string()))?;
        drop(connection_guard);
        writer_result?;
        Ok(())
    }

    async fn respond_gate(&self, params: &Value, expected: GateKind) -> io::Result<Value> {
        let gate_id = params
            .get("approval_id")
            .or_else(|| params.get("ask_id"))
            .or_else(|| params.get("gate_id"))
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("decision requires approval_id, ask_id, or gate_id"))?;
        let decision = params
            .get("decision")
            .and_then(Value::as_str)
            .or_else(|| params.get("answer").and_then(Value::as_str))
            .unwrap_or("deny");
        let session_id = {
            let gates = self
                .pending_gates
                .lock()
                .expect("pending gate lock poisoned");
            gates
                .get(gate_id)
                .map(|gate| gate.session_id.clone())
                .ok_or_else(|| invalid("gate already resolved or unknown"))?
        };
        self.send_actor_gate_decision(
            &session_id,
            expected,
            gate_id.to_owned(),
            decision.to_owned(),
        )
        .await
    }

    async fn send_actor_gate_decision(
        &self,
        session_id: &str,
        expected: GateKind,
        gate_id: String,
        decision: String,
    ) -> io::Result<Value> {
        for _ in 0..2 {
            let actor = self.ensure_session_actor(session_id)?;
            let (response_tx, response_rx) = oneshot::channel();
            if actor
                .tx
                .send(SessionActorCommand::GateDecision {
                    expected: expected.clone(),
                    gate_id: gate_id.clone(),
                    decision: decision.clone(),
                    response: response_tx,
                })
                .await
                .is_err()
            {
                self.remove_actor_if_generation(session_id, actor.generation);
                continue;
            }
            return response_rx
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped"))?;
        }
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "session actor unavailable",
        ))
    }

    pub(crate) fn apply_gate_decision(
        &self,
        session_id: &str,
        expected: GateKind,
        gate_id: &str,
        decision: &str,
    ) -> io::Result<Value> {
        // Asks have their own broker: the approval broker explicitly refuses
        // non-approval gates, and an ask must resolve even when no effects
        // posture installed one.
        if expected == GateKind::Ask {
            return self.apply_ask_decision(session_id, gate_id, decision);
        }
        let broker = {
            let gates = self
                .pending_gates
                .lock()
                .expect("pending gate lock poisoned");
            let gate = gates
                .get(gate_id)
                .ok_or_else(|| invalid("gate already resolved or unknown"))?;
            if gate.session_id != session_id {
                return Err(invalid("gate does not belong to this session"));
            }
            if gate.kind != expected {
                return Err(invalid("decision kind does not match pending gate"));
            }
            self.approval_brokers
                .lock()
                .expect("approval broker lock poisoned")
                .get(&gate.session_id)
                .cloned()
        };

        if let Some(broker) = broker {
            let approval = match decision {
                "allow" | "allow_similar" => ApprovalDecision::Allow,
                "allow_family" => ApprovalDecision::AllowFamily,
                "deny" => ApprovalDecision::Deny,
                "deny_family" => ApprovalDecision::DenyFamily,
                _ => return Err(invalid("unknown approval decision")),
            };
            // A refused decision must not consume the binding needed to retry.
            broker
                .check_decision_kind(approval)
                .map_err(|error| invalid(error.to_string()))?;
            let binding = self
                .bound_approvals
                .lock()
                .expect("bound approvals lock poisoned")
                .remove(gate_id);
            let resolved = if let Some(binding) = binding {
                // Re-measure the current executor capability root for staged
                // effects so a workspace drift invalidates the bound grant.
                let mut current = binding.context;
                if self.config.effects == EffectsPosture::Staged {
                    current.capability_root = self
                        .config
                        .effects_workspace
                        .as_deref()
                        .and_then(|root| std::fs::canonicalize(root).ok())
                        .map(|root| root.to_string_lossy().into_owned())
                        .unwrap_or_default();
                }
                broker
                    .respond_bound(gate_id, approval, &binding.context_digest, &current)
                    .map_err(|error| io::Error::other(error.to_string()))?
            } else {
                broker
                    .respond(gate_id, approval)
                    .map_err(|error| io::Error::other(error.to_string()))?
            };
            if !resolved {
                return Err(invalid("gate already resolved or unknown"));
            }
            let gate = self
                .pending_gates
                .lock()
                .expect("pending gate lock poisoned")
                .remove(gate_id)
                .ok_or_else(|| invalid("gate already resolved or unknown"))?;
            let mut remembered_scope: Option<String> = None;
            if decision == "allow_similar" {
                if let Some(scope) = permissions::ApprovalScopeKey::from_description_and_preview(
                    &gate.description,
                    gate.preview.as_deref(),
                ) {
                    self.remember_session_scope(&gate.session_id, scope.key.clone());
                    remembered_scope = Some(scope.key);
                }
            }
            let event_n = self.next_event_n(&gate.session_id);
            let mut event_payload = json!({
                "approval_id": gate_id,
                "gate_id": gate_id,
                "decision": decision,
            });
            let mut response = json!({
                "accepted": true,
                "gate_id": gate_id,
                "decision": decision,
            });
            if let Some(scope) = remembered_scope {
                event_payload["remembered_scope"] = json!(scope);
                response["remembered_scope"] = json!(scope);
            }
            self.publish_live(WireEvent::live(
                &gate.session_id,
                event_n,
                "approve_response",
                event_payload,
            ));
            return Ok(response);
        }

        let gate = {
            let mut gates = self
                .pending_gates
                .lock()
                .expect("pending gate lock poisoned");
            let existing = gates
                .get(gate_id)
                .ok_or_else(|| invalid("gate already resolved or unknown"))?;
            if existing.session_id != session_id {
                return Err(invalid("gate does not belong to this session"));
            }
            if existing.kind != expected {
                return Err(invalid("decision kind does not match pending gate"));
            }
            gates
                .remove(gate_id)
                .ok_or_else(|| invalid("gate already resolved or unknown"))?
        };

        let mut journal = Journal::open_existing(&self.config.kepik_home, &gate.session_id)?;
        let kind = match gate.kind {
            GateKind::Approval => "approve_response",
            GateKind::Ask => "ask_response",
        };
        journal
            .emit(
                kind,
                json!({
                    "gate_id": gate.gate_id,
                    "approval_id": if matches!(gate.kind, GateKind::Approval) { Value::String(gate.gate_id.clone()) } else { Value::Null },
                    "ask_id": if matches!(gate.kind, GateKind::Ask) { Value::String(gate.gate_id.clone()) } else { Value::Null },
                    "decision": decision,
                    "session_id": gate.session_id,
                }),
            )
            .map_err(|error| io::Error::other(error.to_string()))?;
        let n = self.next_event_n(&gate.session_id);
        self.publish_live(WireEvent::live(
            &gate.session_id,
            n,
            kind,
            json!({"gate_id": gate.gate_id, "decision": decision}),
        ));
        Ok(json!({"accepted": true, "gate_id": gate_id, "decision": decision}))
    }

    pub(crate) fn interrupt_pending_gates(&self, session_id: &str) -> io::Result<usize> {
        let gates = {
            let mut pending = self
                .pending_gates
                .lock()
                .expect("pending gate lock poisoned");
            let gate_ids = pending
                .iter()
                .filter(|(_, gate)| gate.session_id == session_id)
                .map(|(gate_id, _)| gate_id.clone())
                .collect::<Vec<_>>();
            gate_ids
                .into_iter()
                .filter_map(|gate_id| pending.remove(&gate_id))
                .collect::<Vec<_>>()
        };
        for gate in &gates {
            self.bound_approvals
                .lock()
                .expect("bound approvals lock poisoned")
                .remove(&gate.gate_id);
            let kind = match gate.kind {
                GateKind::Approval => "approve_response",
                GateKind::Ask => "ask_response",
            };
            let broker = self
                .approval_brokers
                .lock()
                .expect("approval broker lock poisoned")
                .get(session_id)
                .cloned();
            let question = self
                .question_brokers
                .lock()
                .expect("question broker lock poisoned")
                .get(session_id)
                .cloned();
            let broker_resolved = if matches!(gate.kind, GateKind::Approval) {
                broker
                    .as_ref()
                    .map(|broker| {
                        broker
                            .respond(&gate.gate_id, ApprovalDecision::Cancelled)
                            .map_err(|error| io::Error::other(error.to_string()))
                    })
                    .transpose()?
                    .unwrap_or(false)
            } else {
                // An interrupted ask takes its declared default so the model
                // can continue; the broker journals the assumption.
                question
                    .as_ref()
                    .map(|broker| {
                        broker
                            .default_now(&gate.gate_id, "interrupted")
                            .map_err(|error| io::Error::other(error.to_string()))
                    })
                    .transpose()?
                    .unwrap_or(false)
            };
            // An ask the broker resolved already has its durable row; the
            // approval path always writes its own.
            if !broker_resolved {
                let mut journal = Journal::open_existing(&self.config.kepik_home, session_id)?;
                journal.emit(
                    kind,
                    json!({
                        "gate_id": gate.gate_id,
                        "approval_id": if matches!(gate.kind, GateKind::Approval) { Value::String(gate.gate_id.clone()) } else { Value::Null },
                        "ask_id": if matches!(gate.kind, GateKind::Ask) { Value::String(gate.gate_id.clone()) } else { Value::Null },
                        "decision": if matches!(gate.kind, GateKind::Approval) { "cancelled" } else { "interrupted" },
                        "interrupted": true,
                        "session_id": gate.session_id,
                    }),
                )?;
            }
            let decision = match (&gate.kind, broker_resolved) {
                (GateKind::Approval, _) => "cancelled",
                (GateKind::Ask, true) => "defaulted",
                (GateKind::Ask, false) => "interrupted",
            };
            let event_n = self.next_event_n(session_id);
            self.publish_live(WireEvent::live(
                session_id,
                event_n,
                kind,
                json!({
                    "gate_id": gate.gate_id,
                    "approval_id": if matches!(gate.kind, GateKind::Approval) { Value::String(gate.gate_id.clone()) } else { Value::Null },
                    "ask_id": if matches!(gate.kind, GateKind::Ask) { Value::String(gate.gate_id.clone()) } else { Value::Null },
                    "decision": decision,
                    "interrupted": true,
                }),
            ));
        }
        Ok(gates.len())
    }

    /// Register a durable human gate on behalf of a session actor. The engine
    /// integration will call this boundary once effect dispatch is wired; the
    /// method is public so deterministic daemon fixtures can exercise replay,
    /// reconnect, and first-answer-wins without a live provider.
    pub fn register_gate(&self, gate: PendingGate) -> io::Result<()> {
        let mut journal = Journal::open_existing(&self.config.kepik_home, &gate.session_id)?;
        {
            let mut gates = self
                .pending_gates
                .lock()
                .expect("pending gate lock poisoned");
            if gates.contains_key(&gate.gate_id) {
                return Err(invalid("gate id already exists"));
            }
            gates.insert(gate.gate_id.clone(), gate.clone());
        }
        let kind = match gate.kind {
            GateKind::Approval => "approve_request",
            GateKind::Ask => "ask_request",
        };
        journal.emit(
            kind,
            serde_json::to_value(&gate).map_err(|error| io::Error::other(error.to_string()))?,
        )?;
        let event_n = self.next_event_n(&gate.session_id);
        let payload =
            serde_json::to_value(&gate).map_err(|error| io::Error::other(error.to_string()))?;
        self.publish_live(WireEvent::live(&gate.session_id, event_n, kind, payload));
        Ok(())
    }

    pub(crate) fn next_event_n(&self, session_id: &str) -> u64 {
        let mut sequences = self.event_seq.lock().expect("event sequence lock poisoned");
        let next = sequences.entry(session_id.to_owned()).or_insert(0);
        *next = next.saturating_add(1);
        *next
    }

    pub(crate) fn publish_live(&self, event: WireEvent) {
        let session_tx = {
            let mut txs = self
                .session_event_txs
                .lock()
                .expect("session event txs lock poisoned");
            match txs.get(&event.session_id) {
                Some(tx) if tx.receiver_count() > 0 => Some(tx.clone()),
                Some(_) => {
                    txs.remove(&event.session_id);
                    None
                }
                None => None,
            }
        };
        let has_global = self.event_tx.receiver_count() > 0;
        match (session_tx, has_global) {
            (Some(tx), true) => {
                let _ = tx.send(event.clone());
                let _ = self.event_tx.send(event);
            }
            (Some(tx), false) => {
                let _ = tx.send(event);
            }
            (None, true) => {
                let _ = self.event_tx.send(event);
            }
            (None, false) => {}
        }
    }

    /// Get or create this session's clarification broker.
    ///
    /// The broker is per session; the tool host is per turn. The first
    /// creation subscribes a forwarder that turns broker requests into
    /// `ask_request` gates and broker resolutions into `ask_response` frames,
    /// so exactly one durable row and one live frame exist per transition.
    fn question_broker_for(&self, session_id: &str) -> io::Result<QuestionBroker> {
        if let Some(broker) = self
            .question_brokers
            .lock()
            .expect("question broker lock poisoned")
            .get(session_id)
            .cloned()
        {
            return Ok(broker);
        }
        let journal = Arc::new(Mutex::new(Journal::open_existing(
            &self.config.kepik_home,
            session_id,
        )?));
        // Presence is read at ask time, not at construction: a client that
        // attaches after the turn started can still answer.
        let presence_daemon = self.clone();
        let presence_session = session_id.to_owned();
        let presence: kepik_core::tools::question::PresenceProbe =
            Arc::new(move || presence_daemon.attached_clients(&presence_session) > 0);
        let broker = QuestionBroker::new(journal, Some(session_id.to_owned()), presence);
        let mut brokers = self
            .question_brokers
            .lock()
            .expect("question broker lock poisoned");
        if let Some(existing) = brokers.get(session_id).cloned() {
            return Ok(existing);
        }
        brokers.insert(session_id.to_owned(), broker.clone());
        drop(brokers);
        let mut requests = broker.subscribe();
        let mut resolutions = broker.subscribe_resolutions();
        let daemon = self.clone();
        let sid = session_id.to_owned();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    request = requests.recv() => match request {
                        Ok(request) => daemon.publish_ask_request(&sid, request),
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                    resolved = resolutions.recv() => match resolved {
                        Ok(resolved) => daemon.publish_ask_resolution(&sid, resolved),
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                }
            }
        });
        Ok(broker)
    }

    /// Open one ask gate from a broker request. The broker already wrote the
    /// durable `ask_request` row and refused to ask when nobody is attached;
    /// this only owns the wire gate and the live frame.
    fn publish_ask_request(&self, session_id: &str, request: QuestionRequest) {
        let gate = PendingGate {
            gate_id: request.id.clone(),
            session_id: session_id.to_owned(),
            kind: GateKind::Ask,
            description: request.question.clone(),
            call_id: None,
            fingerprint: None,
            preview: None,
            options: request
                .options
                .iter()
                .map(|option| option.label.clone())
                .collect(),
            multiple: false,
        };
        {
            let mut gates = self
                .pending_gates
                .lock()
                .expect("pending gate lock poisoned");
            if gates.contains_key(&gate.gate_id) {
                return;
            }
            gates.insert(gate.gate_id.clone(), gate.clone());
        }
        let mut payload = serde_json::to_value(&gate).expect("pending gate is serializable");
        payload["question"] = json!(request.question);
        payload["why_blocking"] = json!(request.why_blocking);
        payload["option_details"] = json!(request.options);
        payload["default"] = json!(request.default);
        payload["consequence_of_default"] = json!(request.consequence_of_default);
        payload["evidence_of_investigation"] = json!(request.evidence_of_investigation);
        payload["expires_at_ms"] = json!(request.expires_at_ms);
        let event_n = self.next_event_n(session_id);
        self.publish_live(WireEvent::live(session_id, event_n, "ask_request", payload));
    }

    /// Close the gate a broker resolution names. Only the code that removes
    /// the gate publishes its frame, so a resolution that races a client
    /// answer produces exactly one `ask_response`.
    fn publish_ask_resolution(&self, session_id: &str, resolved: QuestionResolved) {
        let gate = self
            .pending_gates
            .lock()
            .expect("pending gate lock poisoned")
            .remove(&resolved.id);
        let Some(gate) = gate else { return };
        let decision = match resolved.resolution {
            QuestionResolution::Answered => "answered",
            QuestionResolution::Defaulted => "defaulted",
            QuestionResolution::Denied => "deny",
            QuestionResolution::Interrupted => "interrupted",
            QuestionResolution::Cancelled => "cancelled",
        };
        let event_n = self.next_event_n(session_id);
        self.publish_live(WireEvent::live(
            session_id,
            event_n,
            "ask_response",
            json!({
                "gate_id": gate.gate_id.clone(),
                "ask_id": gate.gate_id,
                "decision": decision,
                "answer": resolved.answer,
            }),
        ));
    }

    /// Resolve one ask gate from the existing `answer` RPC.
    fn apply_ask_decision(
        &self,
        session_id: &str,
        gate_id: &str,
        answer: &str,
    ) -> io::Result<Value> {
        let broker = self
            .question_brokers
            .lock()
            .expect("question broker lock poisoned")
            .get(session_id)
            .cloned();
        let Some(broker) = broker else {
            // No broker for this session: the gate survived a restart (or was
            // registered externally). Answering it must still clear it
            // durably; nothing is waiting, so no turn can consume the answer.
            return self.apply_orphan_ask_decision(session_id, gate_id, answer);
        };
        {
            let gates = self
                .pending_gates
                .lock()
                .expect("pending gate lock poisoned");
            let gate = gates
                .get(gate_id)
                .ok_or_else(|| invalid("gate already resolved or unknown"))?;
            if gate.session_id != session_id {
                return Err(invalid("gate does not belong to this session"));
            }
            if gate.kind != GateKind::Ask {
                return Err(invalid("decision kind does not match pending gate"));
            }
        }
        // Answer first: if a deadline won, the broker's resolution still owns
        // the gate and its forwarder publishes the frame.
        let resolved = broker
            .respond(gate_id, answer)
            .map_err(|error| io::Error::other(error.to_string()))?;
        if !resolved {
            return Err(invalid("gate already resolved or unknown"));
        }
        let gate = self
            .pending_gates
            .lock()
            .expect("pending gate lock poisoned")
            .remove(gate_id);
        if let Some(gate) = gate {
            let decision = if answer.trim().is_empty() || answer.trim().eq_ignore_ascii_case("deny")
            {
                "deny"
            } else {
                "answered"
            };
            let event_n = self.next_event_n(session_id);
            self.publish_live(WireEvent::live(
                session_id,
                event_n,
                "ask_response",
                json!({
                    "gate_id": gate.gate_id.clone(),
                    "ask_id": gate.gate_id,
                    "decision": decision,
                    "answer": answer,
                }),
            ));
        }
        Ok(json!({"accepted": true, "gate_id": gate_id, "decision": answer}))
    }

    /// Answer a gate no live broker owns: remove it, journal the terminal
    /// `ask_response`, and publish the frame so a stale modal closes.
    fn apply_orphan_ask_decision(
        &self,
        session_id: &str,
        gate_id: &str,
        answer: &str,
    ) -> io::Result<Value> {
        let gate = {
            let mut gates = self
                .pending_gates
                .lock()
                .expect("pending gate lock poisoned");
            let existing = gates
                .get(gate_id)
                .ok_or_else(|| invalid("gate already resolved or unknown"))?;
            if existing.session_id != session_id {
                return Err(invalid("gate does not belong to this session"));
            }
            if existing.kind != GateKind::Ask {
                return Err(invalid("decision kind does not match pending gate"));
            }
            gates
                .remove(gate_id)
                .expect("gate was observed pending under the same lock")
        };
        let mut journal = Journal::open_existing(&self.config.kepik_home, session_id)?;
        journal.emit(
            "ask_response",
            json!({
                "gate_id": gate.gate_id.clone(),
                "ask_id": gate.gate_id,
                "decision": answer,
                "orphaned": true,
                "session_id": session_id,
            }),
        )?;
        let event_n = self.next_event_n(session_id);
        self.publish_live(WireEvent::live(
            session_id,
            event_n,
            "ask_response",
            json!({
                "gate_id": gate.gate_id.clone(),
                "ask_id": gate.gate_id,
                "decision": answer,
                "answer": answer,
                "orphaned": true,
            }),
        ));
        Ok(json!({"accepted": true, "gate_id": gate_id, "decision": answer}))
    }

    fn publish_approval_request(&self, session_id: &str, request: kepik_core::ApprovalRequest) {
        if let (Some(context_digest), Some(context)) =
            (request.context_digest.clone(), request.context.clone())
        {
            self.bound_approvals
                .lock()
                .expect("bound approvals lock poisoned")
                .insert(
                    request.approval_id.clone(),
                    BoundApprovalBinding {
                        context_digest,
                        context,
                    },
                );
        }
        let request_id = request.approval_id.clone();
        let scope = permissions::ApprovalScopeKey::from_description_and_preview(
            &request.description,
            request.preview.as_deref(),
        );
        if let Some(ref scope) = scope {
            if self.is_session_scope_allowed(session_id, &scope.key) {
                let broker = self
                    .approval_brokers
                    .lock()
                    .expect("approval broker lock poisoned")
                    .get(session_id)
                    .cloned();
                if let Some(broker) = broker {
                    let binding = self
                        .bound_approvals
                        .lock()
                        .expect("bound approvals lock poisoned")
                        .remove(&request_id);
                    let resolved = if let Some(binding) = binding {
                        broker
                            .respond_bound(
                                &request_id,
                                ApprovalDecision::Allow,
                                &binding.context_digest,
                                &binding.context,
                            )
                            .unwrap_or(false)
                    } else {
                        broker
                            .respond(&request_id, ApprovalDecision::Allow)
                            .unwrap_or(false)
                    };
                    if resolved {
                        let event_n = self.next_event_n(session_id);
                        self.publish_live(WireEvent::live(
                            session_id,
                            event_n,
                            "approve_response",
                            json!({
                                "approval_id": request_id,
                                "gate_id": request_id,
                                "decision": "allow_similar_cached",
                                "remembered_scope": scope.key,
                            }),
                        ));
                        return;
                    }
                }
            }
        }
        let gate = PendingGate {
            gate_id: request.approval_id.clone(),
            session_id: session_id.to_owned(),
            kind: GateKind::Approval,
            description: request.description,
            call_id: Some(request.call_id),
            fingerprint: Some(request.fingerprint),
            preview: request.preview,
            options: Vec::new(),
            multiple: false,
        };
        self.pending_gates
            .lock()
            .expect("pending gate lock poisoned")
            .insert(gate.gate_id.clone(), gate.clone());
        let mut payload = serde_json::to_value(gate).expect("pending gate is serializable");
        if let Some(scope) = scope {
            payload["scope_key"] = json!(scope.key);
            payload["scope_label"] = json!(scope.label);
        }
        let event_n = self.next_event_n(session_id);
        self.publish_live(WireEvent::live(
            session_id,
            event_n,
            "approve_request",
            payload,
        ));
        self.watch_approval_timeout(session_id.to_owned(), request_id);
    }

    /// Arm the durable approval deadline for one published gate.
    ///
    /// The gate stays pending for the whole configured timeout, whether or not
    /// any client is attached: a detached TUI is never treated as an implicit
    /// denial. Only when the deadline actually expires does the daemon resolve
    /// the gate with an explicit `denied by timeout` receipt.
    fn watch_approval_timeout(&self, session_id: String, gate_id: String) {
        let timeout = self.config.approval_timeout();
        let daemon = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(timeout).await;
            let _ = daemon.deny_gate_on_timeout(&session_id, &gate_id, timeout);
        });
    }

    /// Resolve one still-pending approval as timed out.
    ///
    /// Writes a durable `approval_timeout` row carrying the truthful reason,
    /// then publishes the matching `approve_response` frame so attached clients
    /// close the modal. A gate already answered (or already resolved) is left
    /// alone: this never overwrites a client's decision.
    pub(crate) fn deny_gate_on_timeout(
        &self,
        session_id: &str,
        gate_id: &str,
        timeout: std::time::Duration,
    ) -> io::Result<bool> {
        let gate = {
            let mut gates = self
                .pending_gates
                .lock()
                .expect("pending gate lock poisoned");
            let pending = matches!(gates.get(gate_id), Some(gate) if gate.session_id == session_id);
            if !pending {
                return Ok(false);
            }
            gates
                .remove(gate_id)
                .expect("gate was observed pending under the same lock")
        };
        self.bound_approvals
            .lock()
            .expect("bound approvals lock poisoned")
            .remove(gate_id);
        let reason = "denied by timeout";
        // A client answer that landed at the deadline boundary wins: the
        // journal already holds its terminal operator response, so do not add
        // a second conflicting timeout row. Ignore an `orphaned` response that
        // the core broker emitted for the exact same timeout boundary — the
        // daemon still owns the explicit `approval_timeout` ("denied by
        // timeout") audit receipt.
        let durable = match Journal::emit_if(
            &self.config.kepik_home,
            session_id,
            "approval_timeout",
            json!({
                "approval_id": gate_id,
                "gate_id": gate_id,
                "call_id": gate.call_id,
                "session_id": session_id,
                "decision": "timeout",
                "reason": reason,
                "approval_timeout_s": timeout.as_secs(),
            }),
            |events| {
                !events.iter().any(|event| {
                    event.get("approval_id").and_then(Value::as_str) == Some(gate_id)
                        && (event.kind() == Some("approval_timeout")
                            || (event.kind() == Some("approve_response")
                                && event.get("decision").and_then(Value::as_str)
                                    != Some("orphaned")))
                })
            },
        ) {
            Ok(false) => return Ok(false),
            Ok(true) => true,
            Err(_) => false,
        };
        let event_n = self.next_event_n(session_id);
        self.publish_live(WireEvent::live(
            session_id,
            event_n,
            "approve_response",
            json!({
                "approval_id": gate_id,
                "gate_id": gate_id,
                "decision": "timeout",
                "reason": reason,
                "approval_timeout_s": timeout.as_secs(),
                "receipt_durable": durable,
            }),
        ));
        Ok(true)
    }

    fn rebuild_pending_gates(
        &self,
        session_id: &str,
        events: &[kepik_core::journal::JournalEvent],
    ) {
        let mut gates = self
            .pending_gates
            .lock()
            .expect("pending gate lock poisoned");
        gates.retain(|_, gate| gate.session_id != session_id);
        for event in events {
            let Some(kind) = event.kind() else { continue };
            let gate_id = event
                .get("gate_id")
                .or_else(|| event.get("approval_id"))
                .or_else(|| event.get("ask_id"))
                .and_then(Value::as_str);
            let Some(gate_id) = gate_id else { continue };
            if matches!(kind, "approve_request" | "ask_request") {
                let mut fields = event
                    .fields
                    .iter()
                    .filter(|(key, _)| *key != "n" && *key != "ts" && *key != "kind")
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect::<Map<_, _>>();
                // The broker's durable request uses `approval_id` and `gate_kind`;
                // the wire gate uses `gate_id` and `kind`. Map them so a client
                // that attaches after the request was published still sees it.
                if !fields.contains_key("gate_id") {
                    if let Some(id) = fields.get("approval_id").cloned() {
                        fields.insert("gate_id".to_owned(), id);
                    }
                }
                if !fields.contains_key("kind") {
                    if let Some(kind) = fields.get("gate_kind").cloned() {
                        fields.insert("kind".to_owned(), kind);
                    }
                }
                if let Ok(mut gate) = serde_json::from_value::<PendingGate>(Value::Object(fields)) {
                    gate.session_id = session_id.to_owned();
                    gates.insert(gate_id.to_owned(), gate);
                }
            } else if matches!(kind, "approve_response" | "ask_response") {
                gates.remove(gate_id);
            }
        }
    }

    /// Say it while the client still holds the draft, before anything is
    /// written. The turn checks again: the setting can change in between.
    fn refuse_disabled_images(&self, session_id: &str, attachments: &[Value]) -> io::Result<()> {
        if attachments_rpc::contains_image(attachments) {
            let meta = self.open_client_journal(session_id)?.meta();
            let model = meta
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if self.session_model(&meta, model).inputs().images_refused {
                return Err(attachments_rpc::images_disabled());
            }
        }
        Ok(())
    }

    async fn start_chat(&self, params: &Value) -> io::Result<Value> {
        let session_id = session_id_from(params, "chat")?.to_owned();
        let attachments = attachments_rpc::parse_attachments_param(params)?;
        let prompt = match params.get("text") {
            Some(Value::String(s)) => s.clone(),
            None | Some(Value::Null) if !attachments.is_empty() => String::new(),
            _ => return Err(invalid("chat requires text")),
        };
        if params["continue_turn"] == true {
            let target = validate_override_turn_id(params["turn_id"].as_str().unwrap_or_default())?;
            if !prompt.is_empty()
                || !attachments.is_empty()
                || self.config.deepthink_enabled()
                || params.as_object().is_none_or(|o| {
                    o.keys().any(|k| {
                        !matches!(
                            k.as_str(),
                            "text" | "turn_id" | "session_id" | "continue_turn"
                        )
                    })
                })
            {
                return Err(invalid(
                    "Continuation needs a stopped turn and no new text.",
                ));
            }
            return self
                .send_actor_chat(&session_id, prompt, None, Some(target.to_owned()), None)
                .await;
        }
        if prompt.is_empty() && attachments.is_empty() {
            return Err(invalid("chat text is empty"));
        }
        self.refuse_disabled_images(&session_id, &attachments)?;
        self.send_actor_chat_with_attachments(&session_id, prompt, attachments, None, None, None)
            .await
    }

    /// M-06 manual lane: re-ask the SAME session with an explicit operator
    /// directive over the ordinary chat path. No model output is classified
    /// here, and no false-positive detector can spend a request: only an
    /// operator click on the Desktop action reaches this RPC. The required
    /// `turn_id` targets one closed turn and is never rewritten in the
    /// journal; the actor revalidates it before admission.
    ///
    /// Validation is strict: `turn_id` must have the engine's
    /// `turn_<32 hex>` shape and name the latest uniquely closed turn in
    /// this session's journal, reusing the fork boundary lookup.
    /// Malformed, stale, cross-session, or open-turn ids are refused
    /// before anything is journaled.
    async fn override_refusal(&self, params: &Value) -> io::Result<Value> {
        let session_id = session_id_from(params, "override_refusal")?.to_owned();
        // Optional operator-chosen model switch, applied atomically by
        // the actor before the chat starts (same refusal as `model`:
        // pinned sessions refuse). Validated before anything journals.
        let model: Option<String> = match params.get("model") {
            None | Some(Value::Null) => None,
            Some(Value::String(raw)) => {
                let model = raw.trim();
                if model.is_empty() {
                    return Err(invalid("override_refusal model must be non-empty"));
                }
                require_real_model(Some(model))?;
                Some(model.to_owned())
            }
            Some(other) => {
                return Err(invalid(format!(
                    "override_refusal model must be a string; got {other}"
                )))
            }
        };
        if model.is_some()
            && self
                .open_client_journal(&session_id)?
                .meta()
                .contains_key("connection")
        {
            return Err(invalid(
                "This model is pinned. Use /connect for a fresh session.",
            ));
        }
        let note: Option<String> = match params.get("note") {
            None | Some(Value::Null) => None,
            Some(Value::String(raw)) => {
                let note = raw.trim();
                if note.is_empty() || note.chars().count() > 4000 {
                    return Err(invalid("override_refusal note must be 1..4000 chars"));
                }
                Some(note.to_owned())
            }
            Some(other) => {
                return Err(invalid(format!(
                    "override_refusal note must be a string; got {other}"
                )))
            }
        };
        // The target turn is mandatory: without it none of the
        // latest-closed/dedupe safeguards can apply, and an attached
        // client could spend unbounded generic directives.
        let id = match params.get("turn_id") {
            Some(Value::String(id)) => validate_override_turn_id(id)?,
            _ => {
                return Err(invalid(
                    "override_refusal requires turn_id naming the latest closed turn",
                ))
            }
        };
        let mut excerpt: Option<String> = None;
        {
            if self.is_session_running(&session_id) {
                return Err(invalid(
                    "override_refusal cannot target a turn while a turn is in progress",
                ));
            }
            let journal = self.open_scoped_journal(&session_id, true)?;
            if journal.turn_is_open() {
                return Err(invalid(
                    "override_refusal cannot target a turn while a turn is open",
                ));
            }
            let events = journal.read_all()?;
            let boundary = json!({"turn_id": id, "boundary": "after"});
            let after =
                message_boundary(&events, &boundary).map_err(|(_, message)| invalid(message))?;
            // The directive claims "continue the previous turn": only
            // true when the target IS the latest closed turn.
            let last_closed = events
                .iter()
                .rev()
                .find(|event| event.kind() == Some("turn_end"))
                .and_then(|event| event.get("turn_id").and_then(Value::as_str));
            if last_closed != Some(id) {
                return Err(invalid(
                    "override_refusal must target the latest closed turn",
                ));
            }
            // One override per target turn is enforced structurally:
            // after the directive turn starts, the target is no longer
            // latest-closed (and any re-click while it runs is refused
            // as in-progress above), so no free-text stamp scan is
            // needed — such a scan could false-fire on ordinary user
            // text that merely ends with the stamp literal.
            // Excerpt: the targeted turn's opening user text (previous
            // directives inside the turn are skipped so directives
            // never nest), bounded head+tail.
            let start = events.iter().position(|event| {
                event.kind() == Some("turn_start")
                    && event.get("turn_id").and_then(Value::as_str) == Some(id)
            });
            if let Some(start) = start {
                let opening = events[start..after]
                    .iter()
                    .filter(|event| event.kind() == Some("user"))
                    .filter_map(|event| event.get("text").and_then(Value::as_str))
                    .find(|text| !text.starts_with("<operator-override>"))
                    .or_else(|| {
                        // Chained override: the targeted turn is itself a
                        // directive turn. Walk back to the most recent
                        // ordinary operator request before it.
                        events[..start]
                            .iter()
                            .rev()
                            .filter(|event| event.kind() == Some("user"))
                            .filter_map(|event| event.get("text").and_then(Value::as_str))
                            .find(|text| !text.starts_with("<operator-override>"))
                    });
                excerpt = opening.map(|text| {
                    let text = text.trim_end();
                    if text.chars().count() <= 2000 {
                        text.to_owned()
                    } else {
                        let head: String = text.chars().take(1500).collect();
                        let tail: String = text.chars().skip(text.chars().count() - 500).collect();
                        format!("{head}\n…[elided]…\n{tail}")
                    }
                });
            }
        }
        let prompt =
            kepik_core::operator_override::directive(Some(id), excerpt.as_deref(), note.as_deref());
        let submission_id = format!(
            "ov_{}_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default(),
            OVERRIDE_SUBMISSION_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let mut ack = self
            .send_actor_chat(
                &session_id,
                prompt,
                model.clone(),
                Some(id.to_owned()),
                Some(submission_id),
            )
            .await?;
        if let Some(model) = &model {
            if let Some(object) = ack.as_object_mut() {
                object.insert("model".into(), json!(model));
            }
        }
        Ok(ack)
    }

    async fn interrupt(&self, params: &Value) -> io::Result<Value> {
        let session_id = session_id_from(params, "interrupt")?.to_owned();
        let mode = match params.get("mode") {
            None | Some(Value::Null) => None,
            Some(Value::String(mode)) if matches!(mode.as_str(), "now" | "message") => {
                Some(mode.clone())
            }
            Some(other) => {
                return Err(invalid(format!(
                    "unknown interrupt mode {other}; interrupt mode must be now or message"
                )))
            }
        };
        self.send_actor_interrupt(&session_id, mode).await
    }

    async fn recover(&self, params: &Value) -> io::Result<Value> {
        let session_id = session_id_from(params, "recover")?.to_owned();
        // A paired chat can close only the exact reply the user reviewed.
        // Project recovery has its own existing operator settlement contract.
        let expected_chat = if self.config.folderless {
            let control = self.settings.control.as_deref().filter(|s| !s.is_empty());
            if control.is_none()
                || control != params["control"].as_str()
                || params.get("settlements").is_some()
            {
                return Err(invalid(
                    "Chat recovery requires the paired desktop without settlements.",
                ));
            }
            let turn = params["expected_turn_id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| invalid("Reload the conversation before recovery."))?;
            let event = params["expected_event_n"]
                .as_u64()
                .ok_or_else(|| invalid("Reload the conversation before recovery."))?;
            Some((turn.to_owned(), event))
        } else {
            None
        };
        let reason = params
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("operator acknowledged recovery")
            .trim()
            .to_owned();
        if reason.is_empty() {
            return Err(invalid("recover reason must not be empty"));
        }
        let settlements = parse_recovery_settlements(params)?;
        let expected_last_event_n = params
            .get("expected_last_event_n")
            .map(|v| {
                v.as_u64()
                    .ok_or_else(|| invalid("expected_last_event_n must be an unsigned integer"))
            })
            .transpose()?;
        self.send_actor_recover(
            &session_id,
            reason,
            settlements,
            expected_last_event_n,
            expected_chat,
        )
        .await
    }

    async fn handle_swarm_request(&self, request: &RpcRequest) -> RpcResponse {
        let result = self
            .dispatch_swarm_request(&request.method, &request.params)
            .await;
        match result {
            Ok(value) => RpcResponse::ok(request, value),
            Err(error) => self.refuse_if_draining(request).unwrap_or_else(|| {
                RpcResponse::failure(request, &request.method, error.to_string())
            }),
        }
    }

    async fn dispatch_swarm_request(&self, method: &str, params: &Value) -> io::Result<Value> {
        // B4(b4): one authority per handle. With the engine gate ON, live
        // children are engine-owned and appear on the wire as projections of
        // the engine's journal rows; a client-created handle would be a second
        // registry the engine never ran. With the gate OFF the vNext RPC keeps
        // its documented role as a recorder for externally-driven children and
        // the engine runs none, so the two modes never overlap.
        if self.config.subagents {
            return Err(invalid(format!(
                "{method} RPC is disabled while KEPIK_SUBAGENTS is on: the engine owns \
                 every child handle, so spawn through the model's spawn tool"
            )));
        }
        let session_id = session_id_from(params, method)?;
        let mut payload = params
            .as_object()
            .cloned()
            .ok_or_else(|| invalid("expected swarm RPC object"))?;
        // The routing ID and flat frame metadata are server-owned. Without
        // removing these keys, flattened extras could overwrite the event
        // envelope when it is serialized for WebSocket clients.
        for key in [
            "session",
            "sid",
            "type",
            "event",
            "event_id",
            "server_event_id",
            "event_n",
            "journal_n",
            "turn_id",
            "wire_revision",
            "origin_session",
            "payload",
            "req_id",
            "id",
            "error",
            "result",
            "journal_seq",
        ] {
            // `error` is a real field of the report envelope (a failure
            // report states why it failed); it is only server-owned framing
            // for the other swarm payloads.
            if key == "error" && method == "subagent_report" {
                continue;
            }
            payload.remove(key);
        }
        payload.insert("session_id".into(), json!(session_id));
        let payload = Value::Object(payload);
        enum ParsedSwarm {
            Spawn(SubagentSpawnEvent),
            Progress(SubagentProgressEvent),
            Report(SubagentReportEnvelope),
            Steer(kepik_types::SubagentSteerEvent),
        }
        let parsed = match method {
            "subagent_spawn" => {
                let event: SubagentSpawnEvent = serde_json::from_value(payload)
                    .map_err(|error| invalid(format!("invalid subagent_spawn payload: {error}")))?;
                ParsedSwarm::Spawn(event)
            }
            "subagent_progress" => {
                let event: SubagentProgressEvent =
                    serde_json::from_value(payload).map_err(|error| {
                        invalid(format!("invalid subagent_progress payload: {error}"))
                    })?;
                if event.handle.trim().is_empty() {
                    return Err(invalid("subagent_progress requires a non-empty handle"));
                }
                ParsedSwarm::Progress(event)
            }
            "subagent_report" => {
                let mut envelope: SubagentReportEnvelope = serde_json::from_value(payload)
                    .map_err(|error| {
                        invalid(format!("invalid subagent_report payload: {error}"))
                    })?;
                if envelope.handle.trim().is_empty() {
                    return Err(invalid("subagent_report requires a non-empty handle"));
                }
                if envelope.sections.answer.trim().is_empty() {
                    return Err(invalid("subagent_report requires a non-empty answer"));
                }
                let workspace = self.session_workspace(session_id)?;
                let state_root = self.config.kepik_home.clone();
                let envelope = tokio::task::spawn_blocking(move || {
                    verify_report_evidence(&workspace, &state_root, &mut envelope)?;
                    Ok::<_, io::Error>(envelope)
                })
                .await
                .map_err(io::Error::other)??;
                ParsedSwarm::Report(envelope)
            }
            "subagent_steer" => {
                let event = parse_subagent_steer_payload(&payload)?;
                ParsedSwarm::Steer(event)
            }
            _ => return Err(invalid("unknown swarm RPC")),
        };
        for attempt in 0..2 {
            let actor = self.ensure_session_actor(session_id)?;
            let (response, receive) = oneshot::channel();
            let command = match (&parsed, attempt) {
                (ParsedSwarm::Spawn(event), _) => SessionActorCommand::SubagentSpawn {
                    event: Box::new(event.clone()),
                    response,
                },
                (ParsedSwarm::Progress(event), _) => SessionActorCommand::SubagentProgress {
                    event: event.clone(),
                    response,
                },
                (ParsedSwarm::Report(envelope), _) => SessionActorCommand::SubagentReport {
                    envelope: Box::new(envelope.clone()),
                    response,
                },
                (ParsedSwarm::Steer(event), _) => SessionActorCommand::SubagentSteer {
                    event: event.clone(),
                    response,
                },
            };
            if actor.tx.send(command).await.is_err() {
                self.remove_actor_if_generation(session_id, actor.generation);
                continue;
            }
            return receive
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped"))?;
        }
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "session actor unavailable",
        ))
    }

    /// Session workspace root used to resolve report evidence paths.
    fn session_workspace(&self, session_id: &str) -> io::Result<std::path::PathBuf> {
        let registered = self
            .sessions
            .read()
            .expect("daemon session registry lock poisoned")
            .get(session_id)
            .map(|summary| summary.cwd.clone());
        let cwd = match registered {
            Some(cwd) if !cwd.is_empty() => Some(cwd),
            _ => {
                let journal = Journal::open_existing(&self.config.kepik_home, session_id)?;
                journal
                    .meta()
                    .get("cwd")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            }
        };
        match cwd {
            Some(cwd) if !cwd.is_empty() => Ok(std::path::PathBuf::from(cwd)),
            _ => Err(invalid(format!(
                "subagent_report cannot resolve a workspace for session '{session_id}'"
            ))),
        }
    }

    /// The session a mutating request targets, for the socket attachment
    /// check. Gate answers name a gate, so their session comes from the
    /// pending gate; an unknown gate is left to the normal handler error.
    fn mutation_target_session(&self, request: &RpcRequest) -> Option<Result<String, String>> {
        if request.method == "attachment_preview"
            || (request.method == "upload_attachment"
                && ["session_id", "session", "sid"]
                    .iter()
                    .any(|key| request.params.get(key).is_some_and(|v| !v.is_null())))
        {
            return Some(
                session_id_from(&request.params, &request.method)
                    .map(str::to_owned)
                    .map_err(|e| e.to_string()),
            );
        }
        // Swarm RPCs check membership in the dispatcher, including for
        // callers without a socket. Other mutations use this socket gate.
        if SWARM_RPC_METHODS.contains(&request.method.as_str())
            || !SESSION_MUTATING_METHODS.contains(&request.method.as_str())
        {
            return None;
        }
        // `queue` without text or attachments is a snapshot read, not a mutation.
        if request.method == "queue"
            && request.params.get("text").is_none()
            && request.params.get("attachments").is_none()
        {
            return None;
        }
        // Global or read-only `permissions` queries do not target a session mutation.
        if matches!(
            request.method.as_str(),
            "permissions" | "set_session_permissions"
        ) && (request.params.get("scope").and_then(Value::as_str) == Some("global")
            || request.params.get("mode").is_none())
        {
            return None;
        }
        if matches!(request.method.as_str(), "approve" | "answer") {
            let gate_id = request
                .params
                .get("approval_id")
                .or_else(|| request.params.get("ask_id"))
                .or_else(|| request.params.get("gate_id"))
                .and_then(Value::as_str)?;
            return self
                .pending_gates
                .lock()
                .expect("pending gate lock poisoned")
                .get(gate_id)
                .map(|gate| Ok(gate.session_id.clone()));
        }
        Some(
            session_id_from(&request.params, &request.method)
                .map(str::to_owned)
                .map_err(|error| error.to_string()),
        )
    }

    async fn send_actor_chat(
        &self,
        session_id: &str,
        prompt: String,
        model: Option<String>,
        override_target: Option<String>,
        submission_id: Option<String>,
    ) -> io::Result<Value> {
        self.send_actor_chat_with_attachments(
            session_id,
            prompt,
            Vec::new(),
            model,
            override_target,
            submission_id,
        )
        .await
    }

    async fn send_actor_chat_with_attachments(
        &self,
        session_id: &str,
        prompt: String,
        attachments: Vec<Value>,
        model: Option<String>,
        override_target: Option<String>,
        submission_id: Option<String>,
    ) -> io::Result<Value> {
        self.await_active_login(session_id).await?;
        for _ in 0..2 {
            let actor = self.ensure_session_actor(session_id)?;
            let (response_tx, response_rx) = oneshot::channel();
            if actor
                .tx
                .send(SessionActorCommand::Chat {
                    prompt: prompt.clone(),
                    attachments: attachments.clone(),
                    model: model.clone(),
                    override_target: override_target.clone(),
                    submission_id: submission_id.clone(),
                    response: response_tx,
                })
                .await
                .is_err()
            {
                self.remove_actor_if_generation(session_id, actor.generation);
                continue;
            }
            return response_rx
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped"))?;
        }
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "session actor unavailable",
        ))
    }

    async fn send_actor_interrupt(
        &self,
        session_id: &str,
        mode: Option<String>,
    ) -> io::Result<Value> {
        for _ in 0..2 {
            let actor = self.ensure_session_actor(session_id)?;
            let (response_tx, response_rx) = oneshot::channel();
            if actor
                .tx
                .send(SessionActorCommand::Interrupt {
                    mode: mode.clone(),
                    response: response_tx,
                })
                .await
                .is_err()
            {
                self.remove_actor_if_generation(session_id, actor.generation);
                continue;
            }
            return response_rx
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped"))?;
        }
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "session actor unavailable",
        ))
    }

    #[cfg(test)]
    async fn send_actor_queue(
        &self,
        session_id: &str,
        text: Option<String>,
        mode: Option<String>,
        cqid: Option<String>,
        reconciliation: Option<String>,
    ) -> io::Result<Value> {
        self.send_actor_queue_with_attachments(
            session_id,
            text,
            mode,
            cqid,
            reconciliation,
            Vec::new(),
        )
        .await
    }

    async fn send_actor_queue_with_attachments(
        &self,
        session_id: &str,
        text: Option<String>,
        mode: Option<String>,
        cqid: Option<String>,
        reconciliation: Option<String>,
        attachments: Vec<Value>,
    ) -> io::Result<Value> {
        for _ in 0..2 {
            let actor = self.ensure_session_actor(session_id)?;
            let (response_tx, response_rx) = oneshot::channel();
            if actor
                .tx
                .send(SessionActorCommand::Queue {
                    text: text.clone(),
                    attachments: attachments.clone(),
                    mode: mode.clone(),
                    cqid: cqid.clone(),
                    reconciliation: reconciliation.clone(),
                    response: response_tx,
                })
                .await
                .is_err()
            {
                self.remove_actor_if_generation(session_id, actor.generation);
                continue;
            }
            return response_rx
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped"))?;
        }
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "session actor unavailable",
        ))
    }

    async fn send_actor_queue_edit(
        &self,
        session_id: &str,
        qid: String,
        text: String,
    ) -> io::Result<Value> {
        for _ in 0..2 {
            let actor = self.ensure_session_actor(session_id)?;
            let (response_tx, response_rx) = oneshot::channel();
            if actor
                .tx
                .send(SessionActorCommand::QueueEdit {
                    qid: qid.clone(),
                    text: text.clone(),
                    response: response_tx,
                })
                .await
                .is_err()
            {
                self.remove_actor_if_generation(session_id, actor.generation);
                continue;
            }
            return response_rx
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped"))?;
        }
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "session actor unavailable",
        ))
    }

    async fn send_actor_queue_cancel(&self, session_id: &str, qid: String) -> io::Result<Value> {
        for _ in 0..2 {
            let actor = self.ensure_session_actor(session_id)?;
            let (response_tx, response_rx) = oneshot::channel();
            if actor
                .tx
                .send(SessionActorCommand::QueueCancel {
                    qid: qid.clone(),
                    response: response_tx,
                })
                .await
                .is_err()
            {
                self.remove_actor_if_generation(session_id, actor.generation);
                continue;
            }
            return response_rx
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped"))?;
        }
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "session actor unavailable",
        ))
    }

    async fn send_actor_recover(
        &self,
        session_id: &str,
        reason: String,
        settlements: BTreeMap<String, kepik_core::tools::receipt::SettlementDecision>,
        expected_last_event_n: Option<u64>,
        expected_chat: Option<(String, u64)>,
    ) -> io::Result<Value> {
        for _ in 0..2 {
            let actor = self.ensure_session_actor(session_id)?;
            let (response_tx, response_rx) = oneshot::channel();
            if actor
                .tx
                .send(SessionActorCommand::Recover {
                    expected_last_event_n,
                    reason: reason.clone(),
                    settlements: settlements.clone(),
                    expected_chat: expected_chat.clone(),
                    response: response_tx,
                })
                .await
                .is_err()
            {
                self.remove_actor_if_generation(session_id, actor.generation);
                continue;
            }
            return response_rx
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped"))?;
        }
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "session actor unavailable",
        ))
    }

    async fn send_actor_set_model(&self, session_id: &str, model: String) -> io::Result<Value> {
        self.send_model_choice(session_id, model, None).await
    }

    async fn send_model_choice(
        &self,
        session_id: &str,
        model: String,
        provider: Option<String>,
    ) -> io::Result<Value> {
        for _ in 0..2 {
            let actor = self.ensure_session_actor(session_id)?;
            let (response_tx, response_rx) = oneshot::channel();
            if actor
                .tx
                .send(SessionActorCommand::SetModel {
                    model: model.clone(),
                    provider: provider.clone(),
                    response: response_tx,
                })
                .await
                .is_err()
            {
                self.remove_actor_if_generation(session_id, actor.generation);
                continue;
            }
            return response_rx
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped"))?;
        }
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "session actor unavailable",
        ))
    }

    fn ensure_session_actor(&self, session_id: &str) -> io::Result<SessionActorHandle> {
        if self.draining.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "daemon shutdown is in progress",
            ));
        }
        if let Some(existing) = self
            .session_actors
            .lock()
            .expect("session actor lock poisoned")
            .get(session_id)
            .cloned()
        {
            return Ok(existing);
        }

        #[cfg(test)]
        if let Some(barrier) = &self.actor_creation_barrier {
            barrier.wait();
        }

        // Fail closed: an unreadable journal must never become an empty
        // queue that later writes would silently fork from.
        let (queue, objective_reconciliations) = self.load_actor_state(session_id)?;
        let (tx, rx) = mpsc::channel(16);
        let running = Arc::new(AtomicBool::new(false));
        let snapshot = Arc::new(Mutex::new(ActorSnapshot {
            running: false,
            queue: queue
                .iter()
                .filter_map(|item| serde_json::to_value(item).ok())
                .collect(),
            active_objective: None,
            objective_reconciliations: objective_reconciliations.clone(),
        }));
        // Replay stays outside the registry lock. Only the caller that publishes
        // the session's handle may allocate a generation and start its actor.
        let mut actors = self
            .session_actors
            .lock()
            .expect("session actor lock poisoned");
        if let Some(existing) = actors.get(session_id) {
            return Ok(existing.clone());
        }
        // Re-check under the registry lock: the drain reads this same lock to
        // prove the actor set is stable, so an actor inserted after that read
        // would outlive the shutdown. Publish nothing once shutdown has begun.
        if self.draining.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "daemon shutdown is in progress",
            ));
        }
        let generation = {
            let mut next = self
                .next_actor_generation
                .lock()
                .expect("next actor generation lock poisoned");
            let generation = *next;
            *next = next.saturating_add(1);
            generation
        };
        let handle = SessionActorHandle {
            generation,
            running: running.clone(),
            snapshot: snapshot.clone(),
            tx: tx.clone(),
            lease: Arc::new(()),
        };
        actors.insert(session_id.to_owned(), handle.clone());
        drop(actors);

        let mut actor = SessionActor::new(
            self.clone(),
            session_id.to_owned(),
            generation,
            running,
            tx,
            snapshot,
            rx,
        );
        actor.queue = queue;
        actor.objective_reconciliations = objective_reconciliations;
        tokio::spawn(async move {
            actor.run().await;
        });

        Ok(handle)
    }

    fn load_actor_state(
        &self,
        session_id: &str,
    ) -> io::Result<(Vec<QueueItem>, Vec<ObjectiveReconciliationRecord>)> {
        let journal = self.open_scoped_journal(session_id, true)?;
        let events = journal.events();
        Ok((
            queue_items_from_events(events),
            objective_reconciliations_from_events(events),
        ))
    }

    /// Consume the queue-row failpoint if it targets `kind`.
    #[cfg(test)]
    pub(crate) fn queue_fault_for_test(&self, kind: &str) -> Option<io::Error> {
        let mut fault = self.queue_fault.lock().expect("queue fault lock poisoned");
        if fault.as_deref() == Some(kind) {
            *fault = None;
            return Some(io::Error::other(format!("injected {kind} append failure")));
        }
        None
    }

    pub(crate) fn remove_actor_if_generation(&self, session_id: &str, generation: u64) {
        let mut actors = self
            .session_actors
            .lock()
            .expect("session actor lock poisoned");
        if actors
            .get(session_id)
            .is_some_and(|actor| actor.generation == generation)
        {
            actors.remove(session_id);
        }
    }

    pub(crate) fn actor_idle_timeout(&self, session_id: &str) -> std::time::Duration {
        let (unattached, attached) = {
            #[cfg(test)]
            {
                self.actor_idle_timeouts.unwrap_or((
                    std::time::Duration::from_secs(60),
                    std::time::Duration::from_secs(300),
                ))
            }
            #[cfg(not(test))]
            {
                (
                    std::time::Duration::from_secs(60),
                    std::time::Duration::from_secs(300),
                )
            }
        };
        if self.attached_clients(session_id) == 0 {
            unattached
        } else {
            attached
        }
    }

    pub(crate) fn try_evict_idle_actor(
        &self,
        session_id: &str,
        generation: u64,
        try_close: impl FnOnce() -> bool,
    ) -> bool {
        let mut actors = self
            .session_actors
            .lock()
            .expect("session actor lock poisoned");
        let Some(handle) = actors.get(session_id) else {
            return false;
        };
        if handle.generation != generation || Arc::strong_count(&handle.lease) != 1 || !try_close()
        {
            return false;
        }
        actors.remove(session_id);
        true
    }

    fn bind_deepthink(
        &self,
        session_id: &str,
        prompt: &str,
        forbidden: &[&Path],
    ) -> io::Result<LiveDeepThink> {
        let root = self.config.scratch_root().ok_or_else(|| invalid("DeepThink chat requires KEPIK_DEEPTHINK_SCRATCH_ROOT to name an existing isolated directory"))?;
        // Revalidate at turn start as the config is public and a saved path
        // may have changed since daemon startup. The CAS separately checks
        // overlap and uses rooted directory handles for all writes.
        let home = crate::config::env_home_os().map(std::path::PathBuf::from);
        let resolved = crate::config::resolve_scratch_root(root, home.as_deref(), None)?;
        if resolved != root {
            return Err(invalid(
                "DeepThink scratch root changed after configuration",
            ));
        }
        let run = format!("dt_{}", uuid::Uuid::new_v4().simple());
        let scratch = SessionScratch::open(root, &run, forbidden, ScratchLimits::default())
            .map_err(io::Error::other)?;
        let complexity = match prompt.len() {
            0..=511 => 0,
            512..=2047 => 1,
            2048..=8191 => 2,
            _ => 3,
        };
        let configured_depth = match self.config.deepthink_effort() {
            "D1" => 1,
            "D2" => 2,
            "D3" => 3,
            _ => 0,
        };
        let depth = route_depth(DepthSignals {
            stakes: 0,
            complexity: configured_depth.max(complexity),
        });
        let remaining = match depth {
            DepthRegime::D0 => 1,
            DepthRegime::D1 => 2,
            DepthRegime::D2 => 4,
            DepthRegime::D3 => 6,
        };
        Ok(LiveDeepThink {
            scratch,
            journal: Journal::open_existing(&self.config.kepik_home, session_id)?,
            depth,
            complexity,
            configured_depth,
            remaining,
            digests: Default::default(),
            started: std::time::Instant::now(),
            phase: "frame",
        })
    }

    pub(crate) fn admit_turn<'a>(
        &self,
        session_id: &'a str,
        continuation: Option<String>,
        promoting_qid: Option<&'a str>,
    ) -> io::Result<TurnAdmission<'a>> {
        #[cfg(test)]
        if self.native_responses_fixture.is_some()
            && (self.config.read_only_slice
                || self.config.effects != EffectsPosture::Off
                || self.config.deepthink_enabled()
                || promoting_qid.is_some())
        {
            return Err(invalid(
                "native Responses fixture requires plain chat with tools, effects, and DeepThink off",
            ));
        }

        let direct = promoting_qid.is_none();
        let journal = self.open_scoped_journal(session_id, direct)?;
        let meta = journal.meta();
        if direct {
            // Report the actionable model guidance before recovery or provider work.
            require_real_model(meta.get("model").and_then(Value::as_str))?;
        }
        // Both direct chat and idle queue promotion must cross the same
        // journal-derived recovery boundary before provider work starts.
        let events = journal.events();
        let mut recovery = kepik_core::recover_events(events)?;
        // The promotion's own just-written claim is not an unresolved claim:
        // this call is what resolves it (to `promoted` or `expired`). Every
        // other steering fact still blocks the turn.
        if let Some(qid) = promoting_qid {
            recovery.steering_facts.retain(|fact| {
                !(fact.qid == qid
                    && fact.kind == kepik_core::steering_ledger::ISSUE_CLAIM_WITHOUT_USER)
            });
        }
        let blocked = journal.turn_is_open() || recovery.requires_operator_review();
        if direct && blocked {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "session requires explicit recovery before a new chat turn",
            ));
        }
        if let Some(expected) = continuation.as_deref() {
            if !events
                .iter()
                .rev()
                .find(|row| row.kind() == Some("turn_end"))
                .is_some_and(|end| {
                    end.get("turn_id").and_then(Value::as_str) == Some(expected)
                        && matches!(
                            end.get("reason").and_then(Value::as_str),
                            Some("interrupted" | "cancelled" | "error" | "budget")
                        )
                })
            {
                return Err(invalid("Only a stopped turn can be continued."));
            }
        }
        if blocked || journal.pending_restore_intent()?.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "session requires explicit recovery before starting a provider turn",
            ));
        }
        Ok(TurnAdmission {
            session_id,
            continuation,
            promoting_qid,
            ended_at_usage_limit: direct && crate::actor::ended_at_usage_limit(events, &recovery),
            journal,
            meta,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn_turn_task(
        &self,
        admission: TurnAdmission<'_>,
        prompt: String,
        attachments: Vec<Value>,
        running_guard: RunningFlagGuard,
        actor_command_tx: mpsc::Sender<SessionActorCommand>,
        run_id: u64,
        accepted_event_tx: Option<oneshot::Sender<u64>>,
    ) -> io::Result<ActiveTurn> {
        let TurnAdmission {
            session_id,
            continuation,
            promoting_qid,
            journal,
            meta,
            ..
        } = admission;
        // A missing root is never a path. Every route that would touch a
        // workspace must explicitly require one, including delayed queue runs.
        let workspace = || {
            meta.get("cwd")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(Path::new)
                .ok_or_else(|| invalid("session has no workspace"))
        };
        if !self.config.folderless {
            workspace()?;
        }
        let model = require_real_model(meta.get("model").and_then(Value::as_str))?.to_owned();
        #[cfg(test)]
        if let Some(preview) = self.account_preview() {
            preview.require_model(&model)?;
        }

        // Read-only operation is an explicit isolated-slice opt-in; all other
        // deployments retain the rejecting host and native state stays staged.
        // A slice workspace that equals or contains the daemon home would let
        // `read` serve journals and state, so that configuration is refused.
        let slice_workspace_ok = self
            .config
            .read_only_slice
            .then(|| {
                let workspace = std::fs::canonicalize(workspace().ok()?).ok()?;
                let home = std::fs::canonicalize(&self.config.kepik_home).ok()?;
                (!workspace.starts_with(&home) && !home.starts_with(&workspace)).then_some(())
            })
            .flatten();
        if self.config.read_only_slice && slice_workspace_ok.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "read-only slice requires a workspace outside the daemon state directory",
            ));
        }
        // Admit production evidence before endpoint resolution or scratch
        // setup. Trusted in-process adapters supply their own evidence instead.
        let configured_adapters = self
            .deepthink_adapters
            .lock()
            .expect("deepthink adapters lock poisoned")
            .clone();
        let deepthink_controller_active =
            self.deepthink_controller_routes_chat(|| configured_adapters.is_some());
        let controller_scratch = if deepthink_controller_active {
            Some(self.config.scratch_root().ok_or_else(|| {
                invalid("the DeepThink controller requires an isolated scratch root")
            })?)
        } else {
            None
        };
        let evidence_reader = controller_scratch
            .filter(|_| configured_adapters.is_none())
            .map(|root| self.config.admit_deepthink_evidence(workspace()?, root))
            .transpose()?;
        let turn_workspace = || {
            evidence_reader
                .as_deref()
                .map_or_else(workspace, |files| Ok(files.workspace_root()))
        };

        let turn_perms = self.resolve_turn_permissions(&meta);
        let effective_posture = turn_perms.posture;
        let effective_access = turn_perms.workspace_access;
        let effective_network = turn_perms.network;

        // The mutating workspace boundary also applies to read-only controller
        // turns, even though those turns install no scoped host or broker.
        let effects_root = self.resolve_effects_root(turn_perms, workspace, turn_workspace)?;
        if let Some(root) = controller_scratch {
            let home = crate::config::env_home_os().map(PathBuf::from);
            let invalid_scratch =
                || invalid("DeepThink scratch root is unavailable or not isolated");
            let resolved = crate::config::resolve_scratch_root(root, home.as_deref(), None)
                .map_err(|_| invalid_scratch())?;
            if resolved.as_path() != root {
                return Err(invalid_scratch());
            }
            let mut forbidden = vec![turn_workspace()?, self.config.kepik_home.as_path()];
            forbidden.extend(effects_root.as_ref().map(ScopedEffectsRoot::path));
            // Validate without opening a run. Core opens its turn-owned CAS
            // later, with the engine workspace as a forbidden root.
            let capability = kepik_core::tools::PathCapability::session_scratch(
                root,
                kepik_core::tools::Access::ReadWrite,
                &forbidden,
            )
            .map_err(|_| invalid_scratch())?;
            if capability.root.as_path() != root {
                return Err(invalid_scratch());
            }
        }

        // One clarification broker per session. It owns the per-turn question
        // budget, the unattended rule, the 90 s deadline, and every durable
        // `ask_*` / `clarification` / `assumption` row; the tool host only
        // executes it.
        let question_broker = self.question_broker_for(session_id)?;
        let effects_host = if let Some(root) = effects_root.filter(|_| !deepthink_controller_active)
        {
            if !scoped_effects_host_installable() {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    STAGED_EFFECTS_BLOCKED_REASON,
                ));
            }
            let tool_journal = Arc::new(Mutex::new(journal));
            let thinking_locked =
                self.config.deepthink_enabled() || self.is_deepthink_thinking_locked(session_id);
            let mut scoped = build_scoped_effects_host(
                &root,
                tool_journal,
                session_id,
                self.config.approval_timeout(),
                &self.config.kepik_home,
                effective_network,
            )?
            .with_mcp_hub(self.current_mcp_hub())
            .with_deepthink_guard(
                self.config.deepthink_enabled(),
                self.deepthink_thinking_locks.clone(),
            )
            .with_question_broker(question_broker.clone());
            if !thinking_locked {
                if let Some(folder) = self.settings.reference.lock().unwrap().as_ref() {
                    scoped.inner.set_reference(folder);
                }
            }
            Some((scoped, root, thinking_locked))
        } else {
            None
        };
        let mut approval_broker: Option<ApprovalBroker> = None;
        let settings::TurnRoute {
            client,
            limits: model_limits,
            inputs,
            default_endpoint,
        } = self.turn_route(session_id, &meta, &model)?;
        self.detect_model_facts(session_id, &meta, false);
        let local_endpoint = client.is_loopback_endpoint();
        let selected = default_endpoint.is_none().then_some(&client);
        let text_only = ProviderClient::text_only_route(Some(&client), &model);
        if selected.is_some() && deepthink_controller_active {
            return Err(invalid("Direct providers require the standard chat loop."));
        }
        #[cfg(test)]
        let fixture = self
            .native_responses_fixture
            .as_deref()
            .filter(|_| selected.is_none());
        let make_client = || client;
        let engine = if self.config.folderless {
            Engine::folderless_chat(&self.config.kepik_home, session_id, make_client(), &model)
        } else if deepthink_controller_active || text_only {
            // The controller path never enters the workspace tool loop, so the
            // engine keeps the default rejecting host and EffectsScope::None.
            Engine::new_with_workspace_and_provider_spine(
                &self.config.kepik_home,
                session_id,
                turn_workspace()?,
                make_client(),
                &model,
                self.config.context_spine,
            )
        } else if let Some((scoped_host, root, thinking_locked)) = effects_host {
            // DeepThink vNext Plan-vs-Act invariant: during all thinking phases
            // (Frame, Research, Imagine, Falsify), enforce EffectsScope::None
            // even when workspace mutations are configured for post-synthesis
            // execution.
            let effective_scope = if thinking_locked {
                EffectsScope::None
            } else {
                EffectsCapabilities::for_access(
                    effective_posture,
                    effective_access,
                    effective_network,
                )
                .scope()
            };
            // Register the scoped host's approval broker for every mutating
            // posture (`Staged`, `Project`, `Machine`). Even approval-free
            // postures like `Project` and `Machine` gate `mcp_install` behind
            // operator approval (`mcp:config`).
            approval_broker = Some(scoped_host.approvals());
            Engine::new_with_provider_and_scoped_host(
                &self.config.kepik_home,
                session_id,
                root.path(),
                make_client,
                &model,
                Box::new(scoped_host),
                effective_scope,
                kepik_core::steering::SteeringQueue::default(),
                self.config.context_spine,
            )
        } else if self.config.read_only_slice {
            let tool_journal = Arc::new(Mutex::new(Journal::open_existing(
                &self.config.kepik_home,
                session_id,
            )?));
            let tool_host = self
                .build_read_only_slice_host(tool_journal, workspace()?, session_id)?
                .with_question_broker(question_broker.clone());
            Engine::new_with_provider_and_scoped_host(
                &self.config.kepik_home,
                session_id,
                workspace()?,
                make_client,
                &model,
                Box::new(tool_host),
                EffectsScope::None,
                kepik_core::steering::SteeringQueue::default(),
                self.config.context_spine,
            )
        } else {
            let workspace = workspace()?;
            let plain_chat = || {
                Engine::new_with_workspace_and_provider_spine(
                    &self.config.kepik_home,
                    session_id,
                    workspace,
                    make_client(),
                    &model,
                    self.config.context_spine,
                )
            };
            #[cfg(test)]
            let plain_chat = || match fixture {
                Some(fixture) => {
                    let endpoint = default_endpoint.as_ref().expect("default fixture route");
                    let client = ProviderClient::with_direct_protocol(
                        &endpoint.base_url,
                        &endpoint.api_key,
                        fixture.protocol(),
                    )
                    .map_err(|error| io::Error::other(error.to_string()))?;
                    Engine::new_with_workspace_and_provider_spine(
                        &self.config.kepik_home,
                        session_id,
                        workspace,
                        client.with_responses_storage_disabled(),
                        &model,
                        self.config.context_spine,
                    )
                }
                None => plain_chat(),
            };
            plain_chat()
        }
        .map_err(|error| {
            if deepthink_controller_active {
                io::Error::other("DeepThink controller could not be initialized")
            } else {
                io::Error::other(error.to_string())
            }
        })?
        .with_session_effort(meta.get("reasoning_effort").and_then(Value::as_str))
        .with_step_cap(self.settings.steps())
        .with_model_limits(model_limits)
        .with_local_endpoint(local_endpoint)
        // B4(b1): the same resolved subagent gate on every engine branch.
        .with_session_tools(self.config.session_tools && !text_only && !deepthink_controller_active)
        .with_subagents(self.config.subagents && !text_only)
        .with_model_compaction(self.config.model_compaction)
        // Product-boundary completion review (default OFF).
        .with_completion_review(self.config.review_config(&model))
        // The actor is the engine's sole steering authority.
        .with_steering_port(Arc::new(ActorSteeringPort {
            tx: actor_command_tx.clone(),
            #[cfg(test)]
            claim_barrier: self.steering_claim_barrier.clone(),
        }));

        // Opt the assembled engine into the core controller. This is applied
        // AFTER the base constructor so the staged/read-only hosts are never
        // built for (or dispatched by) a controller turn.
        let engine = if let Some(scratch_root) = controller_scratch {
            let endpoint = default_endpoint
                .as_ref()
                .ok_or_else(|| invalid("Direct providers require the standard chat loop."))?;
            let (caller, falsifier): DeepThinkAdapterPair = match configured_adapters {
                Some(adapters) => adapters,
                None => (
                    Arc::new(SelectedEvidenceDeepThinkCaller::new(
                        evidence_reader.clone().ok_or_else(|| {
                            invalid("DeepThink evidence workspace was not admitted")
                        })?,
                        self.config.deepthink_evidence_files().to_vec(),
                        self.config.deepthink_effort(),
                        &endpoint.base_url,
                        &endpoint.api_key,
                        &model,
                    )),
                    Arc::new(ProviderColdRoomFalsifier::new(
                        &endpoint.base_url,
                        &endpoint.api_key,
                        &model,
                    )),
                ),
            };
            engine.with_deepthink(caller, falsifier, Some(scratch_root.to_path_buf()))
        } else {
            engine
        };

        let mut lease_journal = Journal::open_existing(&self.config.kepik_home, session_id)?;
        let turn_lease = if deepthink_controller_active {
            // The core controller acquires the foreground turn lease itself
            // inside `chat_events_cancellable`; a daemon lease here would
            // deadlock its own acquisition.
            None
        } else {
            Some(lease_journal.try_acquire_turn_lease().map_err(|error| {
                io::Error::new(
                    error.kind(),
                    if error.kind() == io::ErrorKind::WouldBlock {
                        "turn already running".to_owned()
                    } else {
                        error.to_string()
                    },
                )
            })?)
        };

        let (effective_prompt, media_parts, attachment_metas) = if attachments.is_empty() {
            (prompt.clone(), Vec::new(), Vec::new())
        } else {
            let resolved = self.resolve_turn_attachments_with_inputs(
                &lease_journal,
                &prompt,
                &attachments,
                inputs,
            )?;
            (
                resolved.effective_prompt,
                resolved.media_parts,
                resolved.attachment_metas,
            )
        };

        let mut deepthink = if self.config.deepthink_enabled() && !deepthink_controller_active {
            let mut forbidden = vec![workspace()?, self.config.kepik_home.as_path()];
            if let Some(root) = self.config.effects_workspace() {
                forbidden.push(root);
            }
            Some(self.bind_deepthink(session_id, &effective_prompt, &forbidden)?)
        } else {
            None
        };

        // Model lists are gone after a restart, so the conversation keeps its
        // part. Not on opening: a new row there would reorder the chat list.
        if turn_lease.is_some() {
            if let Some(facts) = self.facts_to_keep(&meta) {
                lease_journal.emit("meta", json!({"model_facts": facts}))?;
            }
        }

        let approval_forwarder = approval_broker.map(|broker| {
            let mut rx = broker.subscribe();
            self.approval_brokers
                .lock()
                .expect("approval broker lock poisoned")
                .insert(session_id.to_owned(), broker);
            let daemon = self.clone();
            let sid = session_id.to_owned();
            tokio::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(request) => daemon.publish_approval_request(&sid, request),
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            })
        });

        let daemon = self.clone();
        let session_id = session_id.to_owned();
        let event_seq = daemon.event_seq.clone();
        let cancellation = TurnCancellation::default();
        let cancellation_for_task = cancellation.clone();
        let turn_id_ref = Arc::new(Mutex::new(None));
        let objective = ActiveObjective::new(
            promoting_qid
                .map(str::to_owned)
                .unwrap_or_else(|| format!("run_{run_id}")),
            None,
            &effective_prompt,
            unix_seconds(),
        );
        let turn_id_for_task = turn_id_ref.clone();
        let terminal_latched = Arc::new(AtomicBool::new(false));
        let terminal_latched_for_task = terminal_latched.clone();
        let stop_preserved = Arc::new(Mutex::new(Vec::new()));
        let stop_discarded = Arc::new(Mutex::new(Vec::new()));
        let mut accepted_event_tx = accepted_event_tx;
        let handle = tokio::spawn(async move {
            let mut terminal = Vec::new();
            let session_usage = {
                let _turn_lease = turn_lease;
                let _approval_guard = approval_forwarder.map(|forwarder| ApprovalBrokerGuard {
                    daemon: &daemon,
                    session: &session_id,
                    forwarder,
                });
                let _thinking_guard =
                    (deepthink.is_some() || deepthink_controller_active).then(|| {
                        daemon.set_deepthink_thinking_lock(&session_id, true);
                        ThinkingLockGuard {
                            daemon: &daemon,
                            session: &session_id,
                        }
                    });
                let mut engine = engine;
                let mut spooler = StreamSpooler::new(&daemon.config.kepik_home, &session_id)
                    .listed_in(&daemon.running_streams);
                {
                    let live_attachments = attachment_metas.clone();
                    let mut on_event = |event: EngineEvent| {
                        if let EngineEvent::TurnStarted {
                            turn_id: started,
                            context_boundary_n,
                        } = &event
                        {
                            if continuation.is_some() {
                                if let Some(sender) = accepted_event_tx.take() {
                                    let _ = sender.send(*context_boundary_n);
                                }
                            }
                            *turn_id_for_task.lock().expect("turn id lock poisoned") =
                                Some(started.clone());
                        }
                        let turn_id = turn_id_for_task
                            .lock()
                            .expect("turn id lock poisoned")
                            .clone();
                        if let Some((dt, turn)) = deepthink.as_mut().zip(turn_id.as_deref()) {
                            if let Err(error) = dt.observe(&daemon, &session_id, turn, &event) {
                                // Do not announce missing evidence as stored or turn a
                                // completed provider response into a false failure.
                                daemon.publish_live(WireEvent::live(
                                        &session_id, daemon.next_event_n(&session_id), "note",
                                        json!({"text": "DeepThink could not persist some run telemetry.", "turn_id": turn}),
                                    ));
                                diagnostics::stderr(format_args!(
                                    "kepik-daemon: DeepThink telemetry persistence failed ({:?})",
                                    error.kind()
                                ));
                            }
                        }
                        if let EngineEvent::UserAccepted { event_n, .. } = &event {
                            if let Some(sender) = accepted_event_tx.take() {
                                let _ = sender.send(*event_n);
                            }
                        }
                        // Keep terminal events unnumbered until the actor has
                        // restored any one-shot model and released its slot.
                        // Ordinary text and tool activity stream immediately.
                        if matches!(
                            event,
                            EngineEvent::Provider(
                                kepik_core::provider::ProviderEvent::Finish(_)
                                    | kepik_core::provider::ProviderEvent::Error(_)
                            )
                        ) {
                            spooler.flush_sync();
                        }
                        if matches!(
                            event,
                            EngineEvent::Error { .. } | EngineEvent::TurnEnded { .. }
                        ) {
                            spooler.flush_sync();
                            terminal_latched_for_task.store(true, Ordering::Release);
                            terminal.push(event);
                            return;
                        }
                        if let Some(mut wire) =
                            event_to_wire(&session_id, event, &event_seq, turn_id.as_deref())
                        {
                            if wire.event == "user"
                                && wire.payload.get("accepted_event_n").is_some()
                                && wire.payload.get("steer").is_none()
                                && !live_attachments.is_empty()
                            {
                                wire.payload["attachments"] = json!(live_attachments);
                            }
                            if let Some(previous) = continuation
                                .as_deref()
                                .filter(|_| wire.event == "turn_start")
                            {
                                wire.payload["continued_from_turn"] = json!(previous);
                                if let Some(n) = wire.payload["context_boundary_n"].as_u64() {
                                    wire.journal_n = Some(n);
                                    wire.server_event_id =
                                        Some(format!("e_journal_{session_id}_{n}"));
                                }
                            }
                            spooler.record(&wire);
                            daemon.publish_live(wire);
                        }
                    };
                    // An error without a terminal event used to be dropped after
                    // the client had been told the turn was accepted. It then
                    // showed work in progress with no explanation.
                    let outcome = if let Some(expected) = continuation.as_deref() {
                        engine
                            .continue_events_cancellable(
                                expected,
                                &cancellation_for_task,
                                &mut on_event,
                            )
                            .await
                    } else if media_parts.is_empty() && attachment_metas.is_empty() {
                        engine
                            .chat_events_cancellable(
                                &effective_prompt,
                                &cancellation_for_task,
                                &mut on_event,
                            )
                            .await
                    } else {
                        engine
                            .chat_events_cancellable_with_attachments(
                                &prompt,
                                &effective_prompt,
                                media_parts,
                                attachment_metas,
                                &cancellation_for_task,
                                &mut on_event,
                            )
                            .await
                    };
                    if let Err(error) = outcome {
                        if !terminal_latched_for_task.load(Ordering::Acquire) {
                            on_event(EngineEvent::Error {
                                message: error.to_string(),
                                provider_code: None,
                                http_status: None,
                                // Not a budget stop: the engine itself failed.
                                stage: kepik_core::engine_error::ErrorStage::Completion,
                                classification:
                                    kepik_core::engine_error::ErrorClassification::Engine,
                                journal_n: None,
                            });
                        }
                    }
                }
                spooler.finish().await;
                engine.observed_session_usage()
            };
            running_guard
                .finish(&actor_command_tx, run_id, terminal, session_usage)
                .await;
        });
        Ok(ActiveTurn {
            run_id,
            handle,
            cancellation,
            cooperative: true,
            turn_id: turn_id_ref,
            objective,
            terminal_latched,
            stop_preserved,
            stop_discarded,
        })
    }

    #[cfg(test)]
    #[allow(dead_code)]
    async fn hold_turn_for_test(
        &self,
        session_id: &str,
        duration: std::time::Duration,
    ) -> io::Result<Value> {
        self.hold_turn_with_objective_for_test(session_id, duration, None)
            .await
    }

    #[cfg(test)]
    #[allow(dead_code)]
    async fn hold_turn_with_objective_for_test(
        &self,
        session_id: &str,
        duration: std::time::Duration,
        objective: Option<String>,
    ) -> io::Result<Value> {
        for _ in 0..2 {
            let actor = self.ensure_session_actor(session_id)?;
            let (response_tx, response_rx) = oneshot::channel();
            if actor
                .tx
                .send(SessionActorCommand::Hold {
                    duration,
                    objective: objective.clone(),
                    response: response_tx,
                })
                .await
                .is_err()
            {
                self.remove_actor_if_generation(session_id, actor.generation);
                continue;
            }
            return response_rx
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped"))?;
        }
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "session actor unavailable",
        ))
    }

    #[cfg(test)]
    async fn hold_cooperative_turn_for_test(&self, session_id: &str) -> io::Result<Value> {
        self.hold_cooperative_turn_with_objective_for_test(session_id, None)
            .await
    }

    #[cfg(test)]
    async fn hold_cooperative_turn_with_objective_for_test(
        &self,
        session_id: &str,
        objective: Option<String>,
    ) -> io::Result<Value> {
        let actor = self.ensure_session_actor(session_id)?;
        let (response_tx, response_rx) = oneshot::channel();
        actor
            .tx
            .send(SessionActorCommand::HoldCooperative {
                objective,
                response: response_tx,
            })
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped"))?;
        response_rx
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped"))?
    }

    #[cfg(test)]
    async fn drain_for_test(&self, timeout: std::time::Duration) -> io::Result<()> {
        self.drain(timeout).await
    }

    #[cfg(test)]
    async fn shutdown_actor_for_test(&self, session_id: &str) -> io::Result<()> {
        let handle = self
            .session_actors
            .lock()
            .expect("session actor lock poisoned")
            .get(session_id)
            .cloned()
            .ok_or_else(|| invalid("session actor is not running"))?;
        let (ack_tx, ack_rx) = oneshot::channel();
        handle
            .tx
            .send(SessionActorCommand::Shutdown { ack: ack_tx })
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped"))?;
        ack_rx
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped"))?;
        Ok(())
    }

    #[cfg(test)]
    #[allow(dead_code)]
    fn actor_generation_for_test(&self, session_id: &str) -> Option<u64> {
        self.session_actors
            .lock()
            .expect("session actor lock poisoned")
            .get(session_id)
            .map(|handle| handle.generation)
    }

    #[cfg(test)]
    #[allow(dead_code)]
    fn has_actor_for_test(&self, session_id: &str) -> bool {
        self.session_actors
            .lock()
            .expect("session actor lock poisoned")
            .contains_key(session_id)
    }

    #[cfg(test)]
    fn running_for_test(&self, session_id: &str) -> bool {
        self.is_session_running(session_id)
    }

    #[cfg(test)]
    async fn prime_turn_for_interrupt_race(
        &self,
        session_id: &str,
        turn_id: &str,
        terminal_latched: bool,
        persist_terminal: bool,
    ) -> io::Result<()> {
        for _ in 0..2 {
            let actor = self.ensure_session_actor(session_id)?;
            let (response_tx, response_rx) = oneshot::channel();
            if actor
                .tx
                .send(SessionActorCommand::PrimeTurnForInterruptRace {
                    turn_id: turn_id.to_owned(),
                    terminal_latched,
                    persist_terminal,
                    response: response_tx,
                })
                .await
                .is_err()
            {
                self.remove_actor_if_generation(session_id, actor.generation);
                continue;
            }
            return response_rx
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped"))?;
        }
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "session actor unavailable",
        ))
    }
}

/// Durable steering claim port backed by the SessionActor (Slice B).
///
/// Every call is a request/response round trip through the actor mailbox:
/// the actor journals `queue_claimed` (CAS `Pending@revision`) before it
/// replies with a grant, and `queue_injected` before it acknowledges a
/// delivery. A closed actor is an error, never an empty queue, so the engine
/// halts instead of silently skipping steering.
pub(crate) struct ActorSteeringPort {
    pub(crate) tx: mpsc::Sender<SessionActorCommand>,
    #[cfg(test)]
    claim_barrier: Arc<Mutex<Option<SteeringClaimBarrier>>>,
}

/// Hold one Seam C claim after the engine's stop check but before the mailbox.
#[cfg(test)]
struct SteeringClaimBarrier {
    entered: oneshot::Sender<()>,
    release: oneshot::Receiver<()>,
}

impl ActorSteeringPort {
    async fn call<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<io::Result<T>>) -> SessionActorCommand,
    ) -> io::Result<T> {
        let (response, receive) = oneshot::channel();
        self.tx
            .send(command(response))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped"))?;
        receive
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "session actor stopped"))?
    }
}

impl kepik_core::SteeringClaimPort for ActorSteeringPort {
    fn has_pending(&self) -> kepik_core::steering::PortFuture<'_, bool> {
        Box::pin(self.call(|response| SessionActorCommand::SteeringPending { response }))
    }

    fn claim_next(
        &self,
        request: kepik_core::steering::SeamClaimRequest,
    ) -> kepik_core::steering::PortFuture<'_, Option<kepik_core::steering::ClaimGrant>> {
        Box::pin(async move {
            #[cfg(test)]
            if request.seam == "C" {
                let barrier = self.claim_barrier.lock().unwrap().take();
                if let Some(barrier) = barrier {
                    let _ = barrier.entered.send(());
                    let _ = barrier.release.await;
                }
            }
            self.call(|response| SessionActorCommand::ClaimSteering { request, response })
                .await
        })
    }

    fn claim_failed(
        &self,
        _grant: kepik_core::steering::ClaimGrant,
    ) -> kepik_core::steering::PortFuture<'_, ()> {
        // The durable `queue_claimed` row stays: without a matching `user` row
        // replay derives `UncertainClaim` (recovery required). Never requeue.
        Box::pin(async { Ok(()) })
    }

    fn delivered(
        &self,
        delivery: kepik_core::steering::SteeringDelivery,
    ) -> kepik_core::steering::PortFuture<'_, ()> {
        Box::pin(
            self.call(|response| SessionActorCommand::SteeringDelivered { delivery, response }),
        )
    }
}

/// Verify workspace evidence before the report reaches lease release. A
/// journal row ID alone does not prove the content or the kind of a claim.
fn verify_report_evidence(
    workspace: &Path,
    state_root: &Path,
    envelope: &mut SubagentReportEnvelope,
) -> io::Result<()> {
    const MAX_REFS: usize = 8;
    let count = envelope.evidence_refs.len();
    if count == 0 {
        return Err(invalid(
            "unbacked subagent_report: evidence references are required",
        ));
    }
    if count > MAX_REFS
        || u64::from(envelope.verified_count) + u64::from(envelope.unverified_count) > count as u64
    {
        return Err(invalid("malformed subagent_report: invalid evidence count"));
    }
    let files = kepik_core::FsTool::new(workspace)?;
    let root = files.workspace_root();
    let state_root = state_root.canonicalize()?;
    if root.starts_with(&state_root) || state_root.starts_with(root) {
        return Err(invalid(
            "subagent_report requires a workspace outside the daemon state directory",
        ));
    }
    for reference in &mut envelope.evidence_refs {
        if !matches!(reference.kind, EvidenceKind::File | EvidenceKind::Test)
            || reference.journal_event_ref.is_some()
        {
            return Err(invalid("unbacked subagent_report: only workspace file and test artifacts without journal anchors are supported"));
        }
        let path = &reference.path_or_uri;
        let expected = &reference.sha256;
        if path.trim().is_empty()
            || path.chars().any(char::is_control)
            || expected.len() != 64
            || !expected.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(invalid(
                "malformed subagent_report: expected an artifact path and a full SHA-256 digest",
            ));
        }
        let range = reference.line_range.ok_or_else(|| {
            invalid("malformed subagent_report: workspace evidence requires an explicit line range")
        })?;
        let (start, end) = (range.start as usize, range.end as usize);
        if end > kepik_core::FsTool::max_read_limit() {
            return Err(invalid(
                "malformed subagent_report: evidence line range exceeds the verification limit",
            ));
        }
        // The hardened reader holds rooted file descriptors, rejects symlinks
        // and special files, and bounds the bytes read. Hash the same canonical
        // UTF-8 span as core: selected lines joined by LF, without a final LF.
        let listing = files.read_file(path, end).map_err(|_| {
            invalid("unbacked subagent_report: artifact is not a readable workspace file")
        })?;
        if listing
            .lines()
            .last()
            .is_some_and(|line| line.starts_with("... (truncated: file larger than "))
        {
            return Err(invalid(
                "unbacked subagent_report: artifact exceeds the file size limit",
            ));
        }
        let mut span = String::new();
        let mut lines = listing.lines().skip(start);
        for n in start..=end {
            let line = lines
                .next()
                .and_then(|line| line.strip_prefix(&format!("{n:>5}\t")))
                .ok_or_else(|| {
                    invalid(
                "unbacked subagent_report: evidence line range is not present in the artifact",
            )
                })?;
            if n != start {
                span.push('\n');
            }
            span.push_str(line);
        }
        let digest = kepik_core::tools::scratch_cas::sha256_hex(span.as_bytes());
        if !digest.eq_ignore_ascii_case(expected) {
            return Err(invalid("unbacked subagent_report: SHA-256 digest mismatch"));
        }
        reference.verified = true;
    }
    envelope.verified_count = count as u32;
    envelope.unverified_count = 0;
    Ok(())
}

/// B2: parse the optional `settlements` object of `recover`
/// (`call_id -> "applied" | "not_applied" | "unknown"`). Any other value is a
/// usage error, never a default.
fn parse_recovery_settlements(
    params: &Value,
) -> io::Result<BTreeMap<String, kepik_core::tools::receipt::SettlementDecision>> {
    let Some(value) = params.get("settlements").filter(|value| !value.is_null()) else {
        return Ok(BTreeMap::new());
    };
    let object = value
        .as_object()
        .ok_or_else(|| invalid("recover settlements must be an object of call_id -> decision"))?;
    let mut settlements = BTreeMap::new();
    for (call_id, decision) in object {
        if call_id.trim().is_empty() {
            return Err(invalid("recover settlements must not use an empty call id"));
        }
        let text = decision.as_str().ok_or_else(|| {
            invalid(format!(
                "recover settlement for call '{call_id}' must be a string (applied | not_applied | unknown)"
            ))
        })?;
        let decision =
            kepik_core::tools::receipt::SettlementDecision::from_wire(text).ok_or_else(|| {
                invalid(format!(
                    "unknown recovery settlement '{text}' for call '{call_id}'; accepted values are applied, not_applied, unknown"
                ))
            })?;
        settlements.insert(call_id.clone(), decision);
    }
    Ok(settlements)
}

/// The daemon queue projection, derived from the pure steering ledger in
/// journal row order. Keep all live and uncertain claims, and the same
/// recent terminal history as the actor. The journal keeps every receipt.
pub(crate) fn queue_items_from_events(
    events: &[kepik_core::journal::JournalEvent],
) -> Vec<QueueItem> {
    let mut queue = kepik_core::SteeringLedger::from_journal_events(events)
        .items()
        .iter()
        .filter(|item| item.state != kepik_core::SteeringLedgerState::Cancelled)
        .filter_map(QueueItem::from_ledger)
        .collect();
    QueueItem::prune_history(&mut queue);
    queue
}

/// Verified effects capability set for one posture.
///
/// This is the single source consumed by BOTH the scoped tool host and the
/// `capabilities` report, so advertisement and construction cannot diverge.
/// `off` and the always-refused `on` grant nothing and fail closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EffectsCapabilities {
    posture: EffectsPosture,
    /// Scope qualified for the configured exec network mode at
    /// construction: the Project scope is probed for that mode, so the
    /// advertised scope, the report, the wrapper, and the engine all
    /// read the same decision.
    scope: EffectsScope,
}

impl EffectsCapabilities {
    /// Use the same probe for the advertised tools, engine and host.
    /// Isolated Windows machine commands use the regular MXC probe.
    fn for_access(
        posture: EffectsPosture,
        access: WorkspaceAccess,
        network: kepik_core::NetworkMode,
    ) -> Self {
        if posture == EffectsPosture::Machine && access.uses_windows_host_shell(network) {
            Self {
                posture,
                scope: EffectsScope::for_workspace(access, network),
            }
        } else {
            Self::for_posture(posture, network)
        }
    }

    pub(crate) fn for_posture(posture: EffectsPosture, network: kepik_core::NetworkMode) -> Self {
        Self::for_posture_with_probe(posture, network, |mode| {
            #[cfg(windows)]
            {
                kepik_core::SandboxStatus::windows_for_mode(mode).available
            }
            #[cfg(not(windows))]
            {
                let _ = mode;
                true
            }
        })
    }

    /// Probe-injected form of [`Self::for_posture`]: the Project scope is
    /// qualified by asking `probe` about the configured mode specifically,
    /// so divergent isolated/full probe results decide deterministically
    /// in tests. `for_posture` is this function with the real probe.
    pub(crate) fn for_posture_with_probe(
        posture: EffectsPosture,
        network: kepik_core::NetworkMode,
        probe: impl Fn(kepik_core::NetworkMode) -> bool,
    ) -> Self {
        let scope = match posture {
            // Machine shares project's probe-qualified scope: file
            // families always, exec only when the sandbox probe and
            // network ceiling qualify it. The host enforces the file grant.
            EffectsPosture::Project | EffectsPosture::Machine => {
                EffectsScope::project_for_with_probe(network, probe)
            }
            EffectsPosture::Staged => EffectsScope::WriteEdit,
            EffectsPosture::Off | EffectsPosture::On => EffectsScope::None,
        };
        Self { posture, scope }
    }

    pub(crate) const fn posture(self) -> EffectsPosture {
        self.posture
    }

    fn scope(self) -> EffectsScope {
        self.scope
    }

    /// Exact tool-name boundary. Order matches the canonical registry order.
    /// Slice 1.1: the read-only discovery family rides with `read` in every
    /// mutating posture; Off/On stay empty.
    pub(crate) fn enabled_tools(self) -> &'static [&'static str] {
        match self.scope() {
            EffectsScope::WriteEdit => &["read", "edit", "write", "glob", "grep", "list_dir"],
            EffectsScope::WriteEditExec => {
                &["read", "edit", "write", "glob", "grep", "list_dir", "exec"]
            }
            EffectsScope::None => &[],
        }
    }

    /// Tools that must obtain a per-effect operator approval. The project
    /// posture grants workspace mutations at launch, so it asks for none.
    pub(crate) const fn approval_required_tools(self) -> &'static [&'static str] {
        match self.posture {
            EffectsPosture::Staged => &["edit", "write"],
            EffectsPosture::Project
            | EffectsPosture::Machine
            | EffectsPosture::Off
            | EffectsPosture::On => &[],
        }
    }

    fn effect_families(self, access: WorkspaceAccess) -> &'static [&'static str] {
        if self.posture == EffectsPosture::Machine {
            return match self.scope() {
                EffectsScope::WriteEditExec if access == WorkspaceAccess::MachineCommands => {
                    &["workspace:rw", "machine:rw", "machine:rw+process"]
                }
                EffectsScope::WriteEditExec => {
                    &["workspace:rw", "machine:rw", "workspace:rw+process"]
                }
                EffectsScope::WriteEdit => &["workspace:rw", "machine:rw"],
                EffectsScope::None => &[],
            };
        }
        match self.scope() {
            EffectsScope::WriteEdit => &["workspace:rw"],
            EffectsScope::WriteEditExec => &["workspace:rw", "workspace:rw+process"],
            EffectsScope::None => &[],
        }
    }

    pub(crate) const fn is_mutating(self) -> bool {
        self.posture.is_mutating()
    }

    pub(crate) fn allows(self, tool: &str) -> bool {
        self.enabled_tools().contains(&tool)
    }
}

/// Whether this build can install a scoped host into a turn.
///
/// Enabled now that `Engine::new_with_scoped_tool_host` accepts a scoped
/// `ToolHost` with explicit `EffectsScope::WriteEdit` and context-bound
/// approval enforcement. Default daemon posture remains `Off`.
const fn scoped_effects_host_installable() -> bool {
    true
}

impl Daemon {
    fn resolve_effects_root<'a>(
        &self,
        turn_perms: permissions::EffectiveTurnPermissions,
        workspace: impl Fn() -> io::Result<&'a Path>,
        turn_workspace: impl Fn() -> io::Result<&'a Path>,
    ) -> io::Result<Option<ScopedEffectsRoot>> {
        match turn_perms.posture {
            EffectsPosture::Staged => {
                if let Some(ws) = self.config.effects_workspace() {
                    let root = ws
                        .canonicalize()
                        .map_err(|_| invalid("staged effects workspace cannot be resolved"))?;
                    let session_workspace = turn_workspace()?
                        .canonicalize()
                        .map_err(|_| invalid("session workspace cannot be resolved"))?;
                    if !session_workspace.starts_with(&root) {
                        return Err(invalid(
                            "staged effects require the session workspace to be inside the disposable effects workspace",
                        ));
                    }
                    Ok(Some(ScopedEffectsRoot::Staged(root)))
                } else if turn_perms.mode == Some(permissions::PermissionMode::Ask) {
                    let session_workspace = turn_workspace()?
                        .canonicalize()
                        .map_err(|_| invalid("session workspace cannot be resolved"))?;
                    Ok(Some(ScopedEffectsRoot::Staged(session_workspace)))
                } else {
                    Err(invalid(
                        "staged effects require a verified effects workspace",
                    ))
                }
            }
            EffectsPosture::Project => Ok(self
                .config
                .project_files_for_posture(workspace()?, EffectsPosture::Project)?
                .map(ScopedEffectsRoot::Project)),
            EffectsPosture::Machine => Ok(self
                .config
                .project_files_for_posture(workspace()?, EffectsPosture::Machine)?
                .map(|files| ScopedEffectsRoot::Machine(files, turn_perms.workspace_access))),
            EffectsPosture::Off | EffectsPosture::On => Ok(None),
        }
    }

    fn build_read_only_slice_host(
        &self,
        tool_journal: Arc<Mutex<Journal>>,
        workspace: &Path,
        session_id: &str,
    ) -> io::Result<RuntimeToolHost> {
        let mut tool_host = match self.config.project_files_for(workspace)? {
            Some(files) => {
                RuntimeToolHost::for_read_only_project(tool_journal, files.clone(), session_id)
            }
            None => {
                RuntimeToolHost::new(tool_journal, workspace, session_id)?.with_read_only_tools()
            }
        };
        if let Some(hub) = self.current_mcp_hub() {
            tool_host = tool_host.with_mcp_hub(hub);
        }
        if let Some(folder) = self.settings.reference.lock().unwrap().as_ref() {
            tool_host.set_reference(folder);
        }
        Ok(tool_host)
    }
}

const STAGED_EFFECTS_BLOCKED_REASON: &str =
    "staged effects host wiring is not enabled in this build";

enum ScopedEffectsRoot {
    Staged(PathBuf),
    Project(FsTool),
    Machine(FsTool, WorkspaceAccess),
}

impl ScopedEffectsRoot {
    fn path(&self) -> &Path {
        match self {
            Self::Staged(root) => root,
            Self::Project(files) | Self::Machine(files, _) => files.workspace_root(),
        }
    }
}

/// Build the scoped host for a mutating posture.
///
/// The inner `RuntimeToolHost` provides rooted filesystem effects, durable
/// receipts, and the exact-name dispatch scope. In `staged` it also requires
/// context-bound per-effect approval (policy prompts for every `write`/`edit`,
/// bound to capability root, network isolation, sandbox plan, policy/schema
/// versions, and turn/attempt). In `project` the workspace mutation grant is
/// approval-free (`MutationApproval::Granted`), exactly as the user authorized
/// on 2026-12-10. The wrapper adds the exact-name allowlist that refuses every
/// other family BEFORE policy or dispatch is consulted.
fn build_scoped_effects_host(
    root: &ScopedEffectsRoot,
    journal: Arc<Mutex<Journal>>,
    session_id: &str,
    approval_timeout: std::time::Duration,
    kepik_home: &Path,
    exec_network: kepik_core::NetworkMode,
) -> io::Result<ScopedEffectsToolHost> {
    let (posture, host) = match root {
        ScopedEffectsRoot::Staged(root) => {
            let canonical_root = root.canonicalize()?;
            let host = RuntimeToolHost::new_with_per_effect_approvals(
                journal,
                &canonical_root,
                session_id,
            )?
            .with_context(PolicyContext {
                workspace_write: true,
                workspace_root: Some(canonical_root),
                ..PolicyContext::default()
            });
            (EffectsPosture::Staged, host)
        }
        ScopedEffectsRoot::Project(files) => (
            EffectsPosture::Project,
            RuntimeToolHost::for_project_with_exec(
                journal,
                FsTool::clone(files),
                session_id,
                kepik_home,
                exec_network,
            )?,
        ),
        ScopedEffectsRoot::Machine(files, access) => (
            EffectsPosture::Machine,
            RuntimeToolHost::for_workspace_with_exec(
                journal,
                FsTool::clone(files),
                session_id,
                kepik_home,
                exec_network,
                *access,
            )?,
        ),
    };
    Ok(ScopedEffectsToolHost {
        capabilities: EffectsCapabilities::for_access(
            posture,
            host.workspace_access(),
            exec_network,
        ),
        inner: host.with_approval_timeout(approval_timeout),
        session_id: session_id.to_owned(),
        deepthink_read_only: false,
        deepthink_thinking_locks: None,
    })
}

/// Exact-name allowlist over the canonical `RuntimeToolHost`.
///
/// `read`, `edit`, and `write` delegate to the inner host (rooted reads,
/// durable receipts, and context-bound approval-per-effect). Every other
/// family is refused before policy evaluation, approval prompting, or
/// dispatch, answering with a durable not-executed receipt.
///
/// When a session is inside a DeepThink vNext thinking phase (`Frame`,
/// `Research`, `Imagine`, `Falsify`), `deepthink_thinking_locks` clamps the
/// host down to `EffectsScope::None`: `read` continues to work, while every
/// mutating call (`write`, `edit`, `exec`, etc.) is refused with a durable
/// not-executed receipt before policy or approval is consulted.
struct ScopedEffectsToolHost {
    inner: RuntimeToolHost,
    capabilities: EffectsCapabilities,
    session_id: String,
    deepthink_read_only: bool,
    deepthink_thinking_locks: Option<Arc<Mutex<BTreeMap<String, bool>>>>,
}

impl ScopedEffectsToolHost {
    fn with_mcp_hub<H: kepik_core::IntoMcpHub>(mut self, hub: H) -> Self {
        self.inner = self.inner.with_mcp_hub(hub);
        self
    }

    /// Attach the session's clarification broker to the wrapped host. `ask` is
    /// not an effect, so it is served in every posture this wrapper enforces.
    fn with_question_broker(mut self, broker: QuestionBroker) -> Self {
        self.inner = self.inner.with_question_broker(broker);
        self
    }

    fn with_deepthink_guard(
        mut self,
        read_only: bool,
        locks: Arc<Mutex<BTreeMap<String, bool>>>,
    ) -> Self {
        self.deepthink_read_only = read_only;
        self.deepthink_thinking_locks = Some(locks);
        self
    }

    fn is_deepthink_thinking_locked(&self) -> bool {
        self.deepthink_read_only
            || self.deepthink_thinking_locks.as_ref().is_some_and(|locks| {
                locks
                    .lock()
                    .expect("deepthink thinking lock poisoned")
                    .get(&self.session_id)
                    .copied()
                    .unwrap_or(false)
            })
    }

    /// The verified capability set this host enforces. Used by the divergence
    /// test that ties the capability report to host construction.
    #[cfg(test)]
    fn allowed_tools(&self) -> &'static [&'static str] {
        self.capabilities.enabled_tools()
    }

    /// The durable approval broker backing this host. Turn wiring registers it
    /// so operator decisions reach the in-flight effect.
    fn approvals(&self) -> ApprovalBroker {
        self.inner.approvals()
    }

    fn refuse<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolResult> + Send + 'a>> {
        Box::pin(async move {
            let reason = format!(
                "tool '{}' is not enabled in the {} effects posture (read, edit, write, glob, grep, and list_dir are available); no effect was executed",
                call.name,
                self.capabilities.posture().as_str()
            );
            match self.inner.record_not_executed(call, &reason) {
                Ok(result) => result,
                Err(error) => ToolResult::rejected(
                    &ToolCallEnvelope::from_provider(call, self.session_id.clone()),
                    ToolErrorKind::Constraint,
                    format!("{reason}; the refusal receipt could not be recorded: {error}"),
                ),
            }
        })
    }

    fn refuse_thinking_phase<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolResult> + Send + 'a>> {
        Box::pin(async move {
            let reason = format!(
                "tool '{}' is forbidden during DeepThink thinking phase (EffectsScope::None: read-only + SessionScratch only); no effect was executed",
                call.name
            );
            match self.inner.record_not_executed(call, &reason) {
                Ok(result) => result,
                Err(error) => ToolResult::rejected(
                    &ToolCallEnvelope::from_provider(call, self.session_id.clone()),
                    ToolErrorKind::Constraint,
                    format!("{reason}; the refusal receipt could not be recorded: {error}"),
                ),
            }
        })
    }
}

impl ToolHost for ScopedEffectsToolHost {
    fn child_file_grant(&self) -> kepik_core::tools::runtime::ChildFileGrant {
        if self.advertises_effects().admits_name("write") {
            self.inner.child_file_grant()
        } else {
            Default::default()
        }
    }

    fn reference_name(&self) -> Option<String> {
        self.inner.reference_name()
    }

    fn project_workspace(&self) -> Option<&FsTool> {
        self.inner.project_workspace()
    }

    fn mcp_hub(&self) -> Option<Arc<McpHub>> {
        self.inner.mcp_hub()
    }

    fn extra_descriptors(&self) -> Vec<kepik_core::ToolDescriptor> {
        self.inner.extra_descriptors()
    }

    fn skill_catalog(&self) -> Option<Arc<kepik_core::SkillCatalog>> {
        self.inner.skill_catalog()
    }

    fn file_slate(
        &self,
    ) -> Option<std::sync::Arc<std::sync::Mutex<kepik_core::memory::file_slate::FileSlate>>> {
        self.inner.file_slate()
    }

    fn owns_receipts(&self) -> bool {
        self.inner.owns_receipts()
    }

    fn may_execute(&self) -> bool {
        self.inner.may_execute() && !self.capabilities.enabled_tools().is_empty()
    }

    fn advertises_read(&self) -> bool {
        // This host enforces the exact-name boundary itself, so it may
        // advertise read without the inner read-only flag (which would also
        // disable edit/write).
        self.capabilities.allows("read")
    }

    fn can_ask(&self) -> bool {
        self.inner.can_ask()
    }

    fn exec_network(&self) -> kepik_core::NetworkMode {
        self.inner.exec_network()
    }

    fn workspace_access(&self) -> WorkspaceAccess {
        self.inner.workspace_access()
    }

    fn advertises_effects(&self) -> EffectsScope {
        if self.is_deepthink_thinking_locked() {
            return EffectsScope::None;
        }
        if self.capabilities.is_mutating()
            && self.capabilities.allows("read")
            && self.capabilities.allows("edit")
            && self.capabilities.allows("write")
        {
            self.capabilities.scope()
        } else {
            EffectsScope::None
        }
    }

    fn set_turn_id(&self, turn_id: &str) {
        self.inner.set_turn_id(turn_id);
    }

    fn prewarm_read_batch(&self, calls: &[ToolCall]) {
        if self.capabilities.allows("read") {
            self.inner.prewarm_read_batch(calls);
        }
    }

    fn record_not_executed(&self, call: &ToolCall, reason: &str) -> io::Result<ToolResult> {
        self.inner.record_not_executed(call, reason)
    }

    fn execute<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolResult> + Send + 'a>> {
        // B4(b1): `spawn` is gated at the registry, not by the staged
        // read/write allowlist. Hand it to the inner host so the one named
        // "executor not enabled" refusal (and its durable receipt) is used.
        if call.name == "spawn" {
            return self.inner.execute(call);
        }
        let is_configured_mcp =
            self.inner.has_mcp_hub() && matches!(call.name.as_str(), "mcp_search" | "mcp_call");
        let is_configured_mcp_install = self.inner.can_install_mcp() && call.name == "mcp_install";
        let is_configured_skill = self.inner.has_skills() && call.name == "load_skill";
        // `ask` is a read-only interaction the broker owns: it is not an
        // effect, so the staged/project/machine allowlist does not apply.
        let is_configured_ask = self.inner.can_ask() && call.name == "ask";
        if !is_configured_mcp
            && !is_configured_mcp_install
            && !is_configured_skill
            && !is_configured_ask
            && !self.capabilities.allows(&call.name)
        {
            return self.refuse(call);
        }
        if self.is_deepthink_thinking_locked()
            && call.name != "read"
            && !(self.inner.has_mcp_hub() && call.name == "mcp_search")
            && !is_configured_skill
            && !is_configured_ask
        {
            return self.refuse_thinking_phase(call);
        }
        self.inner.execute(call)
    }

    fn execute_cancellable<'a>(
        &'a self,
        call: &'a ToolCall,
        cancellation: &'a TurnCancellation,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolResult> + Send + 'a>> {
        if call.name == "spawn" {
            return self.inner.execute_cancellable(call, cancellation);
        }
        let is_configured_mcp =
            self.inner.has_mcp_hub() && matches!(call.name.as_str(), "mcp_search" | "mcp_call");
        let is_configured_mcp_install = self.inner.can_install_mcp() && call.name == "mcp_install";
        let is_configured_skill = self.inner.has_skills() && call.name == "load_skill";
        let is_configured_ask = self.inner.can_ask() && call.name == "ask";
        if !is_configured_mcp
            && !is_configured_mcp_install
            && !is_configured_skill
            && !is_configured_ask
            && !self.capabilities.allows(&call.name)
        {
            return self.refuse(call);
        }
        if self.is_deepthink_thinking_locked()
            && call.name != "read"
            && !(self.inner.has_mcp_hub() && call.name == "mcp_search")
            && !is_configured_skill
            && !is_configured_ask
        {
            return self.refuse_thinking_phase(call);
        }
        self.inner.execute_cancellable(call, cancellation)
    }
}

enum HistoryCut<'a> {
    Last(usize),
    Before(&'a Value),
}

struct TurnTruncateOutcome {
    removed_turns: usize,
    remaining_events: usize,
    file_mutations_present: bool,
}

/// Shape gate for an `override_refusal` target: the engine mints
/// `turn_<uuid.simple()>`, so anything else (blank, oversized, embedded
/// newlines) is refused before it can be stamped into a prompt. Existence
/// and closure in this session are proven separately via `message_boundary`.
fn validate_override_turn_id(id: &str) -> io::Result<&str> {
    let hex = id
        .strip_prefix("turn_")
        .ok_or_else(|| invalid("override_refusal turn_id must have the form turn_<32 hex>"))?;
    if hex.len() != 32 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(invalid(
            "override_refusal turn_id must have the form turn_<32 hex>",
        ));
    }
    Ok(id)
}

// A branch is always a prefix of completed turns, even when a client
// selected a reply containing several tool calls or streamed segments.
fn message_boundary(
    events: &[kepik_core::journal::JournalEvent],
    params: &Value,
) -> Result<usize, (&'static str, String)> {
    let invalid = || {
        (
            "fork",
            "Select a completed turn in this conversation.".to_owned(),
        )
    };
    let turn = params["turn_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(invalid)?;
    let mut starts = events.iter().enumerate().filter(|(_, event)| {
        event.kind() == Some("turn_start")
            && event.get("turn_id").and_then(Value::as_str) == Some(turn)
    });
    let (start, _) = starts.next().ok_or_else(invalid)?;
    if starts.next().is_some() {
        return Err(invalid());
    }
    let (offset, end) = events[start + 1..]
        .iter()
        .enumerate()
        .find(|(_, e)| matches!(e.kind(), Some("turn_start" | "turn_end" | "turn_suspend")))
        .ok_or_else(invalid)?;
    if end.kind() != Some("turn_end")
        || end
            .get("turn_id")
            .and_then(Value::as_str)
            .is_some_and(|id| id != turn)
    {
        return Err(invalid());
    }
    match params["boundary"].as_str() {
        Some("before") => Ok(start),
        Some("after") => Ok(start + offset + 2),
        _ => Err(invalid()),
    }
}

// Coalescing can persist several live frames as a single journal entry.
// Seed live IDs above both sequences without changing the replay cursor.
fn live_sequence_floor(events: &[kepik_core::journal::JournalEvent]) -> u64 {
    events.iter().fold(0, |floor, event| {
        let n = floor.max(event.n().unwrap_or_default());
        if matches!(
            event.kind(),
            Some("stream_text" | "stream_thinking" | "stream_tool" | "stream_result")
        ) {
            n.max(
                event
                    .get("event_n")
                    .and_then(Value::as_u64)
                    .unwrap_or_default(),
            )
        } else {
            n
        }
    })
}

fn turn_start_indices(events: &[kepik_core::journal::JournalEvent]) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut open_turn_start = false;
    for (idx, event) in events.iter().enumerate() {
        match event.kind() {
            Some("turn_start") => {
                starts.push(idx);
                open_turn_start = true;
            }
            Some("user") => {
                if open_turn_start {
                    open_turn_start = false;
                } else {
                    starts.push(idx);
                }
            }
            Some("turn_end") => {
                open_turn_start = false;
            }
            _ => {}
        }
    }
    starts
}

fn events_have_file_mutations(events: &[kepik_core::journal::JournalEvent]) -> bool {
    events.iter().any(|event| match event.kind() {
        Some("file_mutation" | "checkpoint") => true,
        Some("tool_call" | "tool_result") => {
            let tool = event
                .get("name")
                .or_else(|| event.get("tool"))
                .and_then(Value::as_str)
                .unwrap_or("");
            matches!(
                tool,
                "write" | "edit" | "exec" | "apply_patch" | "delete" | "move"
            ) || event
                .get("effect")
                .and_then(Value::as_str)
                .is_some_and(|e| e == "workspace_mutation")
                || event
                    .get("mutating")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
        }
        _ => false,
    })
}

fn preview_text(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}...")
    } else {
        taken
    }
}

/// Failure message for a fail-closed report refusal.
///
/// The reason passes through the shared diagnostics redactor before it can
/// reach a client's error surface, so a refusal can never publish the text it
/// refused to publish.
fn report_refusal_message(reason: &str) -> String {
    format!(
        "report refused: {}",
        kepik_core::storage::redaction::redact_for_diagnostics(reason)
    )
}

/// The model the last journal row recorded, or `"unknown"`.
///
/// A `turn_start` row names the model used for that turn and `meta` names the
/// session's initial selection, so the last such row is the current truth. No
/// built-in default is substituted: a report that invented a model would blame
/// the wrong family.
fn last_recorded_model(events: &[kepik_core::journal::JournalEvent]) -> String {
    events
        .iter()
        .rev()
        .find_map(|event| {
            event
                .get("model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|model| !model.is_empty())
        })
        .unwrap_or("unknown")
        .to_owned()
}

fn turn_summaries(
    events: &[kepik_core::journal::JournalEvent],
    limit: usize,
) -> (Vec<Value>, usize) {
    let starts = turn_start_indices(events);
    let total_turns = starts.len();
    let skip = total_turns.saturating_sub(limit);
    let mut turns = Vec::with_capacity(total_turns.saturating_sub(skip));
    for (idx, &start) in starts.iter().enumerate().skip(skip) {
        let end = starts.get(idx + 1).copied().unwrap_or(events.len());
        let slice = &events[start..end];
        let user_event = slice.iter().find(|e| e.kind() == Some("user"));
        let user_text = user_event
            .and_then(|e| e.get("text").or_else(|| e.get("content")))
            .and_then(Value::as_str)
            .unwrap_or("");
        let assistant_text = slice
            .iter()
            .rev()
            .find(|e| e.kind() == Some("assistant"))
            .and_then(|e| e.get("text").or_else(|| e.get("content")))
            .and_then(Value::as_str)
            .unwrap_or("");
        let ts = user_event
            .and_then(|e| e.get("ts"))
            .or_else(|| slice.first().and_then(|e| e.get("ts")))
            .cloned()
            .unwrap_or(Value::Null);
        turns.push(json!({
            "turn_index": idx + 1,
            "user_preview": preview_text(user_text, 80),
            "assistant_preview": preview_text(assistant_text, 80),
            "ts": ts,
        }));
    }
    (turns, total_turns)
}

#[cfg(all(test, windows))]
#[path = "../../test-support/windows_loopback.rs"]
mod windows_loopback;

#[cfg(test)]
mod effects_host_tests {
    use super::*;
    use kepik_core::tools::{PolicyDecision, PolicyEngine};
    use std::time::Duration;
    use tempfile::tempdir;

    fn tool_call(id: &str, name: &str, arguments: Value) -> ToolCall {
        ToolCall {
            id: id.to_owned(),
            name: name.to_owned(),
            arguments,
            provider_index: 0,
            args_repaired: false,
            error: None,
            provider_id: None,
        }
    }

    fn staged_host(workspace: &Path) -> (ScopedEffectsToolHost, tempfile::TempDir) {
        let state = tempdir().unwrap();
        let journal = Arc::new(Mutex::new(Journal::new(state.path(), "s_staged").unwrap()));
        let host = build_scoped_effects_host(
            &ScopedEffectsRoot::Staged(workspace.to_owned()),
            journal,
            "s_staged",
            std::time::Duration::from_secs(300),
            state.path(),
            kepik_core::NetworkMode::Isolated,
        )
        .unwrap();
        (host, state)
    }

    async fn execute_with_decision(
        host: &ScopedEffectsToolHost,
        call: &ToolCall,
        decision: ApprovalDecision,
    ) -> (ToolResult, kepik_core::ApprovalRequest) {
        let broker = host.approvals();
        let mut approvals = broker.subscribe();
        let cancellation = TurnCancellation::default();
        let execution = host.execute_cancellable(call, &cancellation);
        let responder = async {
            let request = tokio::time::timeout(Duration::from_secs(5), approvals.recv())
                .await
                .expect("approval request within the deadline")
                .expect("approval request broadcast");
            let digest = request
                .context_digest
                .as_deref()
                .expect("staged approval request must carry a context_digest");
            let context = request
                .context
                .as_ref()
                .expect("staged approval request must carry an ApprovalContext");
            assert!(
                broker
                    .respond_bound(&request.approval_id, decision, digest, context)
                    .unwrap(),
                "the bound broker must resolve the live request"
            );
            request
        };
        let (result, request) = tokio::join!(execution, responder);
        (result, request)
    }

    #[tokio::test]
    async fn staged_host_exposes_exactly_read_edit_write() {
        let workspace = tempdir().unwrap();
        let (host, _state) = staged_host(workspace.path());
        assert_eq!(
            host.allowed_tools(),
            &["read", "edit", "write", "glob", "grep", "list_dir"]
        );
    }

    #[tokio::test]
    async fn staged_host_executes_read_inside_the_disposable_root() {
        let workspace = tempdir().unwrap();
        std::fs::write(workspace.path().join("a.txt"), "hello staged\n").unwrap();
        let (host, _state) = staged_host(workspace.path());
        let call = tool_call("call-read", "read", json!({"path": "a.txt"}));
        let result = host
            .execute_cancellable(&call, &TurnCancellation::default())
            .await;
        assert_eq!(result.status, ToolStatus::Succeeded, "{result:?}");
        assert!(result.text.contains("hello staged"), "{}", result.text);
    }

    #[tokio::test]
    async fn staged_host_refuses_every_other_family_before_policy() {
        let workspace = tempdir().unwrap();
        let (host, state) = staged_host(workspace.path());

        // Policy alone would ALLOW a fetch. The scoped host must still refuse
        // it, proving the refusal happens before policy/dispatch.
        let fetch = tool_call("call-fetch", "fetch", json!({"url": "https://example.com"}));
        let envelope = ToolCallEnvelope::from_provider(&fetch, "s_staged");
        assert!(matches!(
            PolicyEngine.evaluate(
                &envelope,
                PolicyContext {
                    workspace_read: true,
                    workspace_write: true,
                    ..PolicyContext::default()
                }
            ),
            PolicyDecision::Allow
        ));

        let families = [
            ("exec", json!({"cmd": "true"})),
            ("fetch", json!({"url": "https://example.com"})),
            ("search", json!({"query": "anything"})),
            ("scrape", json!({"url": "https://example.com"})),
            ("proc", json!({"handle": "handle-1", "op": "status"})),
            ("py", json!({"code": "print(1)"})),
            ("ask", json!({})),
        ];
        let expected_refusals = families.len();
        for (name, arguments) in families {
            let call = tool_call(&format!("call-{name}"), name, arguments);
            let result = host
                .execute_cancellable(&call, &TurnCancellation::default())
                .await;
            assert_eq!(result.status, ToolStatus::NotExecuted, "{name}: {result:?}");
            assert!(!result.executed, "{name} must not execute: {result:?}");
            assert!(
                result
                    .text
                    .contains("not enabled in the staged effects posture"),
                "{name}: {}",
                result.text
            );
            assert!(
                !result.text.contains("not registered"),
                "{name} must not reach policy or dispatch: {}",
                result.text
            );
        }

        let events = Journal::open_existing(state.path(), "s_staged")
            .unwrap()
            .read_all()
            .unwrap();
        let kinds = events
            .iter()
            .filter_map(|event| event.kind().map(str::to_owned))
            .collect::<Vec<_>>();
        assert!(
            !kinds.iter().any(|kind| kind == "effect_started"),
            "no pre-policy refusal may start an effect: {kinds:?}"
        );
        assert_eq!(
            kinds.len(),
            expected_refusals * 2,
            "each refused call must emit action + tool_result: {kinds:?}"
        );
        for pair in events.as_chunks::<2>().0 {
            let action = &pair[0];
            let receipt = &pair[1];
            assert_eq!(action.kind(), Some("action"), "{action:?}");
            assert_eq!(action.get("executed"), Some(&json!(false)), "{action:?}");
            assert_eq!(receipt.kind(), Some("tool_result"), "{receipt:?}");
            assert_eq!(receipt.get("executed"), Some(&json!(false)), "{receipt:?}");
            assert_eq!(
                receipt.get("status"),
                Some(&json!("not_executed")),
                "{receipt:?}"
            );
            assert_eq!(
                receipt.get("action_id").and_then(Value::as_str),
                action.n().map(|n| format!("ev:{n}")).as_deref(),
                "refusal receipt must link to its action row"
            );
        }
    }

    #[tokio::test]
    async fn staged_write_requires_approval_and_only_then_effects() {
        let workspace = tempdir().unwrap();
        let (host, _state) = staged_host(workspace.path());
        let denied = tool_call(
            "call-write-deny",
            "write",
            json!({"path": "denied.txt", "content": "nope"}),
        );
        let (result, request) = execute_with_decision(&host, &denied, ApprovalDecision::Deny).await;
        assert_eq!(request.family, "workspace:rw", "{request:?}");
        let expected_call_fp = ToolCallEnvelope::from_provider(&denied, "s_staged").fingerprint();
        assert_eq!(
            request.call_fingerprint.as_deref(),
            Some(expected_call_fp.as_str())
        );
        assert!(request.context_digest.is_some(), "{request:?}");
        assert!(request.context.is_some(), "{request:?}");
        assert_ne!(
            request.fingerprint, expected_call_fp,
            "bound approval fingerprint must include material context"
        );
        assert!(!request.fingerprint.is_empty());
        assert_eq!(result.status, ToolStatus::Denied, "{result:?}");
        assert!(!workspace.path().join("denied.txt").exists());

        let allowed = tool_call(
            "call-write-allow",
            "write",
            json!({"path": "allowed.txt", "content": "hello"}),
        );
        let (result, _request) =
            execute_with_decision(&host, &allowed, ApprovalDecision::Allow).await;
        assert_eq!(result.status, ToolStatus::Succeeded, "{result:?}");
        assert_eq!(
            std::fs::read_to_string(workspace.path().join("allowed.txt")).unwrap(),
            "hello"
        );
    }

    #[tokio::test]
    async fn staged_edit_requires_approval_and_only_then_effects() {
        let workspace = tempdir().unwrap();
        std::fs::write(workspace.path().join("edit.txt"), "old\n").unwrap();
        let (host, _state) = staged_host(workspace.path());
        let denied = tool_call(
            "call-edit-deny",
            "edit",
            json!({"path": "edit.txt", "old_str": "old\n", "new_str": "new\n"}),
        );
        let (result, request) = execute_with_decision(&host, &denied, ApprovalDecision::Deny).await;
        assert_eq!(request.family, "workspace:rw", "{request:?}");
        assert_eq!(result.status, ToolStatus::Denied, "{result:?}");
        assert_eq!(
            std::fs::read_to_string(workspace.path().join("edit.txt")).unwrap(),
            "old\n"
        );

        let allowed = tool_call(
            "call-edit-allow",
            "edit",
            json!({"path": "edit.txt", "old_str": "old\n", "new_str": "new\n"}),
        );
        let (result, _request) =
            execute_with_decision(&host, &allowed, ApprovalDecision::Allow).await;
        assert_eq!(result.status, ToolStatus::Succeeded, "{result:?}");
        assert_eq!(
            std::fs::read_to_string(workspace.path().join("edit.txt")).unwrap(),
            "new\n"
        );
    }

    fn project_host(workspace: &Path) -> (ScopedEffectsToolHost, tempfile::TempDir) {
        let state = tempdir().unwrap();
        let journal = Arc::new(Mutex::new(Journal::new(state.path(), "s_project").unwrap()));
        let files = FsTool::new(workspace).unwrap();
        let host = build_scoped_effects_host(
            &ScopedEffectsRoot::Project(files.clone()),
            journal,
            "s_project",
            std::time::Duration::from_secs(300),
            state.path(),
            kepik_core::NetworkMode::Isolated,
        )
        .unwrap();
        (host, state)
    }

    /// Vertical proof: daemon-resolved Full network mode reaches an
    /// ordinary exec (no per-call network argument) through the scoped
    /// project host into the real MXC container on Windows.
    #[cfg(windows)]
    #[tokio::test]
    async fn project_host_full_network_exec_reaches_loopback() {
        if !kepik_core::SandboxStatus::windows_for_mode(kepik_core::NetworkMode::Full).available {
            return;
        }
        let probe = windows_loopback::Probe::start().await;
        let workspace = tempdir().unwrap();
        let state = tempdir().unwrap();
        let journal = Arc::new(Mutex::new(Journal::new(state.path(), "s_fullnet").unwrap()));
        let files = FsTool::new(workspace.path()).unwrap();
        let host = build_scoped_effects_host(
            &ScopedEffectsRoot::Project(files.clone()),
            journal,
            "s_fullnet",
            std::time::Duration::from_secs(300),
            state.path(),
            kepik_core::NetworkMode::Full,
        )
        .unwrap();
        let call = ToolCall {
            id: "full-net-1".into(),
            name: "exec".into(),
            arguments: json!({"cmd": probe.command()}),
            error: None,
            args_repaired: false,
            provider_id: None,
            provider_index: 0,
        };
        let result = host
            .execute_cancellable(&call, &TurnCancellation::default())
            .await;
        assert_eq!(
            result.status,
            kepik_core::ToolStatus::Succeeded,
            "{result:?}"
        );
        assert!(
            result.executed && result.text.contains("mxc-network-ok"),
            "{result:?}"
        );
        probe.finish().await;
    }

    /// 2026-12-10 decision: in the project posture a write needs no per-effect
    /// approval, is journaled like every other effect, and still cannot reach
    /// another family or a path outside the workspace.
    #[tokio::test]
    async fn project_host_writes_without_approval_and_still_refuses_escapes_and_families() {
        let workspace = tempdir().unwrap();
        let (host, state) = project_host(workspace.path());
        assert_eq!(
            host.allowed_tools(),
            if EffectsScope::project() == EffectsScope::WriteEditExec {
                &["read", "edit", "write", "glob", "grep", "list_dir", "exec"][..]
            } else {
                &["read", "edit", "write", "glob", "grep", "list_dir"][..]
            }
        );

        let write = tool_call(
            "call-project-write",
            "write",
            json!({"path": "project.txt", "content": "project write\n"}),
        );
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            host.execute_cancellable(&write, &TurnCancellation::default()),
        )
        .await
        .expect("a project write must never wait for an approval");
        assert_eq!(result.status, ToolStatus::Succeeded, "{result:?}");
        assert_eq!(
            std::fs::read_to_string(workspace.path().join("project.txt")).unwrap(),
            "project write\n"
        );
        assert!(host.approvals().pending().is_empty());

        let edit = tool_call(
            "call-project-edit",
            "edit",
            json!({"path": "project.txt", "old_str": "project write\n", "new_str": "edited\n"}),
        );
        let edited = host
            .execute_cancellable(&edit, &TurnCancellation::default())
            .await;
        assert_eq!(edited.status, ToolStatus::Succeeded, "{edited:?}");
        assert_eq!(
            std::fs::read_to_string(workspace.path().join("project.txt")).unwrap(),
            "edited\n"
        );

        let forbidden = tool_call(
            "call-project-fetch",
            "fetch",
            json!({"url": "https://example.invalid/"}),
        );
        let refused = tokio::time::timeout(
            Duration::from_secs(5),
            host.execute_cancellable(&forbidden, &TurnCancellation::default()),
        )
        .await
        .expect("a scoped refusal must never wait");
        assert!(!refused.executed);
        assert!(
            refused
                .text
                .contains("not enabled in the project effects posture"),
            "{}",
            refused.text
        );

        let escape = tool_call(
            "call-project-escape",
            "write",
            json!({"path": "../outside.txt", "content": "x"}),
        );
        let outside = host
            .execute_cancellable(&escape, &TurnCancellation::default())
            .await;
        assert!(!outside.executed, "{outside:?}");
        assert_ne!(outside.status, ToolStatus::Succeeded, "{outside:?}");

        let events = Journal::open_existing(state.path(), "s_project")
            .unwrap()
            .read_all()
            .unwrap();
        let kinds = events
            .iter()
            .filter_map(|event| event.kind().map(str::to_owned))
            .collect::<Vec<_>>();
        assert_eq!(
            kinds,
            vec![
                "action",
                "effect_started",
                "tool_result",
                "action",
                "effect_started",
                "tool_result",
                "action",
                "tool_result",
                "action",
                "tool_result",
            ],
            "both writes keep action -> effect_started -> tool_result; refusals keep action -> tool_result"
        );
        assert!(
            !events
                .iter()
                .any(|event| event.kind() == Some("approve_request")),
            "the project posture must never open an approval gate"
        );
    }

    #[test]
    fn project_root_refuses_every_overlap_with_the_daemon_state_directory() {
        let parent = tempdir().unwrap();
        let state = parent.path().join("state");
        let project = parent.path().join("project");
        let mut config = DaemonConfig::loopback(&state);
        std::fs::create_dir_all(state.join("sessions")).unwrap();
        std::fs::create_dir(&project).unwrap();

        for overlapping in [state.as_path(), &state.join("sessions"), parent.path()] {
            let error = config.enable_project_effects(overlapping).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("outside the daemon state directory"),
                "{error}"
            );
            assert_eq!(config.effects_posture(), "off");
        }
        config.enable_project_effects(&project).unwrap();
        let files = config.project_files_for(&project).unwrap().unwrap();
        assert_eq!(files.workspace_root(), project.canonicalize().unwrap());
    }

    #[test]
    fn project_capability_report_states_the_approval_free_posture() {
        let state = tempdir().unwrap();
        let project = tempdir().unwrap();
        let mut config = DaemonConfig::loopback(state.path());
        config.enable_project_effects(project.path()).unwrap();
        let daemon = Daemon::new(config).unwrap();
        let capabilities = daemon.effects_capabilities();
        assert_eq!(capabilities.posture(), EffectsPosture::Project);

        let report = daemon.capability_report_for(capabilities);
        assert_eq!(report["effects_posture"], json!("project"));
        assert_eq!(report["tools_posture"], json!("project"));
        assert_eq!(
            report["enabled_tools"],
            if EffectsScope::project() == EffectsScope::WriteEditExec {
                json!([
                    "read",
                    "edit",
                    "write",
                    "glob",
                    "grep",
                    "list_dir",
                    "exec",
                    "mcp_install"
                ])
            } else {
                json!([
                    "read",
                    "edit",
                    "write",
                    "glob",
                    "grep",
                    "list_dir",
                    "mcp_install"
                ])
            }
        );
        assert_eq!(report["approval_required_tools"], json!([]));
        assert_eq!(
            report["effect_families"],
            if EffectsScope::project() == EffectsScope::WriteEditExec {
                json!(["workspace:rw", "workspace:rw+process"])
            } else {
                json!(["workspace:rw"])
            }
        );
        assert_eq!(report["effects_ready"], json!(true));
        assert!(report["effects_workspace"].is_null());
        assert!(
            report["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("without per-command approval")),
            "{report}"
        );
    }

    #[test]
    fn capability_report_and_scoped_host_cannot_diverge() {
        let state = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let mut config = DaemonConfig::loopback(state.path());
        config.enable_staged_effects(workspace.path()).unwrap();
        let daemon = Daemon::new(config).unwrap();
        let capabilities = daemon.effects_capabilities();
        assert_eq!(capabilities.posture(), EffectsPosture::Staged);

        let report = daemon.capability_report_for(capabilities);
        assert_eq!(report["effects_posture"], json!("staged"));
        assert_eq!(report["effects_ready"], json!(true));
        assert!(report["effects_blocked_reason"].is_null());
        assert_eq!(
            report["effects_workspace"],
            json!(workspace.path().to_string_lossy())
        );

        let host = build_scoped_effects_host(
            &ScopedEffectsRoot::Staged(workspace.path().to_owned()),
            Arc::new(Mutex::new(Journal::new(state.path(), "s_diverge").unwrap())),
            "s_diverge",
            std::time::Duration::from_secs(300),
            state.path(),
            kepik_core::NetworkMode::Isolated,
        )
        .unwrap();
        let mut host_tools = host
            .allowed_tools()
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>();
        let report_tools = report["enabled_tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|name| name.as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(
            host_tools,
            ["read", "edit", "write", "glob", "grep", "list_dir"]
        );
        if host
            .extra_descriptors()
            .iter()
            .any(|descriptor| descriptor.name == "mcp_install")
        {
            host_tools.push("mcp_install".to_owned());
        }
        assert_eq!(report_tools, host_tools);
        let catalog = report["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|descriptor| descriptor["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        // The host allowlist (plus extra config-write descriptors) and the
        // report catalog hold the same set; the catalog order follows the
        // registry (read, then the discovery family, then edit/write, then
        // mcp_install), so compare as sorted sets and pin the catalog order
        // separately.
        let mut catalog_sorted = catalog.clone();
        catalog_sorted.sort();
        let mut host_sorted = host_tools.clone();
        host_sorted.sort();
        assert_eq!(
            catalog_sorted, host_sorted,
            "the report catalog must equal the host set"
        );
        assert_eq!(
            catalog,
            [
                "read",
                "glob",
                "grep",
                "list_dir",
                "edit",
                "write",
                "mcp_install"
            ],
            "the mutating catalog keeps registry order"
        );
        assert_eq!(report["approval_required_tools"], json!(["edit", "write"]));

        let off = EffectsCapabilities::for_posture(
            EffectsPosture::Off,
            kepik_core::NetworkMode::Isolated,
        );
        assert!(off.enabled_tools().is_empty());
        assert!(off.approval_required_tools().is_empty());
        let off_state = tempdir().unwrap();
        let off_daemon = Daemon::new(DaemonConfig::loopback(off_state.path())).unwrap();
        assert_eq!(
            off_daemon.capability_report_for(off)["enabled_tools"],
            json!([])
        );
    }

    #[cfg(windows)]
    #[test]
    fn project_capabilities_query_the_probe_for_the_configured_mode() {
        use kepik_core::NetworkMode;
        // Only Full qualifies: a Full-configured daemon advertises exec;
        // the same daemon configured Isolated does not.
        let full_only = |mode: NetworkMode| mode == NetworkMode::Full;
        assert_eq!(
            EffectsCapabilities::for_posture_with_probe(
                EffectsPosture::Project,
                NetworkMode::Full,
                full_only,
            )
            .scope(),
            EffectsScope::WriteEditExec
        );
        assert_eq!(
            EffectsCapabilities::for_posture_with_probe(
                EffectsPosture::Project,
                NetworkMode::Isolated,
                full_only,
            )
            .scope(),
            EffectsScope::WriteEdit
        );
        // Mirror image: only Isolated qualifies.
        let isolated_only = |mode: NetworkMode| mode == NetworkMode::Isolated;
        assert_eq!(
            EffectsCapabilities::for_posture_with_probe(
                EffectsPosture::Project,
                NetworkMode::Full,
                isolated_only,
            )
            .scope(),
            EffectsScope::WriteEdit
        );
        assert_eq!(
            EffectsCapabilities::for_posture_with_probe(
                EffectsPosture::Project,
                NetworkMode::Isolated,
                isolated_only,
            )
            .scope(),
            EffectsScope::WriteEditExec
        );
    }

    #[cfg(windows)]
    #[test]
    fn machine_capabilities_match_project_scope_without_approvals() {
        use kepik_core::NetworkMode;
        // Machine shares project's probe-qualified scope: exec when the
        // sandbox probe qualifies, file
        // families always, and never per-write approvals.
        let qualified = EffectsCapabilities::for_posture_with_probe(
            EffectsPosture::Machine,
            NetworkMode::Full,
            |_| true,
        );
        assert_eq!(qualified.scope(), EffectsScope::WriteEditExec);
        assert!(qualified.allows("exec"));
        assert!(qualified.allows("read") && qualified.allows("write") && qualified.allows("edit"));
        assert!(qualified.approval_required_tools().is_empty());
        assert_eq!(qualified.posture().as_str(), "machine");

        let full_only = |mode: NetworkMode| mode == NetworkMode::Full;
        let isolated = EffectsCapabilities::for_posture_with_probe(
            EffectsPosture::Machine,
            NetworkMode::Isolated,
            full_only,
        );
        assert_eq!(isolated.scope(), EffectsScope::WriteEdit);
        assert!(!isolated.allows("exec"));
    }

    #[test]
    fn session_cwd_matches_normalizes_windows_verbatim_and_case() {
        assert!(session_cwd_matches(
            r"\\?\C:\Users\Dysis\Documents\Projects\kepik",
            r"C:\Users\Dysis\Documents\Projects\kepik"
        ));
        assert!(session_cwd_matches(
            r"\\?\C:\Users\Dysis\Documents\Projects\kepik\",
            r"c:/users/dysis/documents/projects/kepik"
        ));
        assert!(session_cwd_matches(
            "/home/marty/kepik",
            "/home/marty/kepik/"
        ));
        assert!(!session_cwd_matches(
            "/home/marty/kepik",
            "/home/marty/other"
        ));
        assert!(!session_cwd_matches(
            r"\\?\C:\Users\Dysis\kepik",
            r"C:\Users\Dysis\other"
        ));
    }

    #[test]
    fn strip_verbatim_prefix_removes_drive_and_unc_prefixes_cleanly() {
        assert_eq!(
            strip_verbatim_prefix(PathBuf::from(r"\\?\C:\Users\Dysis\Conversations")),
            PathBuf::from(r"C:\Users\Dysis\Conversations")
        );
        assert_eq!(
            strip_verbatim_prefix(PathBuf::from(r"\\?\UNC\server\share\dir")),
            PathBuf::from(r"\\server\share\dir")
        );
        assert_eq!(
            strip_verbatim_prefix(PathBuf::from("/tmp/conversations")),
            PathBuf::from("/tmp/conversations")
        );
    }

    #[tokio::test]
    async fn staged_effects_managed_space_is_consistent_across_new_sessions_and_attach() {
        let state = tempdir().unwrap();
        let work = tempdir().unwrap();
        let mut config = DaemonConfig::loopback(state.path());
        config.enable_staged_effects(work.path()).unwrap();
        let daemon = Daemon::new(config).unwrap();

        let created = daemon
            .handle_request(RpcRequest::new("1", "new", json!({})))
            .await;
        assert!(created.error.is_none(), "{created:?}");
        let created_result = created.result.unwrap();
        assert_eq!(created_result["managed_space"], true);
        assert_eq!(created_result["session"]["managed_space"], true);
        let sid = created_result["session"]["session_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let cwd = created_result["session"]["cwd"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            !cwd.starts_with(r"\\?\"),
            "managed session cwd must strip Windows verbatim prefix: {cwd}"
        );
        assert!(Path::new(&cwd).is_dir());

        let sessions = daemon
            .handle_request(RpcRequest::new("2", "sessions", json!({})))
            .await
            .result
            .unwrap();
        let listed = sessions["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["session_id"] == sid)
            .expect("new staged session must appear in sessions list");
        assert_eq!(listed["managed_space"], true);

        let attached = daemon
            .handle_request(RpcRequest::new("3", "attach", json!({"session_id": sid})))
            .await
            .result
            .unwrap();
        assert_eq!(attached["managed_space"], true);
        assert_eq!(attached["session"]["managed_space"], true);

        // Uploads into the staged managed conversation land inside its workspace directory.
        let uploaded = daemon
            .upload_attachment(&json!({
                "session_id": sid,
                "name": "staged.txt",
                "data_base64": "aGk="
            }))
            .unwrap();
        let rel = uploaded["relative_path"].as_str().unwrap();
        assert!(Path::new(&cwd).join(rel).is_file());
    }

    #[test]
    fn scoped_effects_tool_host_forwards_mcp_hub_to_subagents() {
        let state = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let files = FsTool::new(workspace.path()).unwrap();
        let journal = Arc::new(Mutex::new(Journal::new(state.path(), "s_mcp").unwrap()));
        let mut servers = BTreeMap::new();
        servers.insert(
            "docs".to_owned(),
            kepik_core::McpServerConfig {
                transport: Some("streamable_http".to_owned()),
                url: Some("https://example.test/mcp".to_owned()),
                ..Default::default()
            },
        );
        let hub = Arc::new(kepik_core::McpHttpHub::from_servers(servers).unwrap());
        let host = build_scoped_effects_host(
            &ScopedEffectsRoot::Project(files),
            journal,
            "s_mcp",
            std::time::Duration::from_secs(30),
            state.path(),
            kepik_core::NetworkMode::Isolated,
        )
        .unwrap()
        .with_mcp_hub(Some(hub.clone()));

        let forwarded =
            ToolHost::mcp_hub(&host).expect("ScopedEffectsToolHost must forward mcp_hub");
        assert_eq!(forwarded.server_names(), hub.server_names());
    }

    /// Every journal-backed writable scoped host derives `<KEPIK_HOME>` from
    /// its session path, so `mcp_install` is advertised with zero configured
    /// servers in both the project and staged postures. The daemon's explicit
    /// `kepik_home` binding wins on the project/machine host.
    #[test]
    fn scoped_hosts_advertise_mcp_install_with_zero_servers() {
        let state = tempdir().unwrap();
        let project = tempdir().unwrap();
        let staged_root = tempdir().unwrap();
        assert!(kepik_core::McpHttpHub::from_kepik_home(state.path()).is_none());

        let project_host = build_scoped_effects_host(
            &ScopedEffectsRoot::Project(FsTool::new(project.path()).unwrap()),
            Arc::new(Mutex::new(Journal::new(state.path(), "s_install").unwrap())),
            "s_install",
            std::time::Duration::from_secs(30),
            state.path(),
            kepik_core::NetworkMode::Isolated,
        )
        .unwrap();
        assert!(ToolHost::mcp_hub(&project_host).is_none());
        let names: Vec<String> = project_host
            .extra_descriptors()
            .into_iter()
            .map(|descriptor| descriptor.name)
            .collect();
        assert!(names.iter().any(|name| name == "mcp_install"), "{names:?}");

        let staged_host = build_scoped_effects_host(
            &ScopedEffectsRoot::Staged(staged_root.path().to_owned()),
            Arc::new(Mutex::new(
                Journal::new(state.path(), "s_install_staged").unwrap(),
            )),
            "s_install_staged",
            std::time::Duration::from_secs(30),
            state.path(),
            kepik_core::NetworkMode::Isolated,
        )
        .unwrap();
        assert!(staged_host
            .extra_descriptors()
            .iter()
            .any(|descriptor| descriptor.name == "mcp_install"));
    }

    #[tokio::test]
    async fn staged_daemon_promoted_to_auto_or_full_access_resolves_workspace_root() {
        let state = tempdir().unwrap();
        let work = tempdir().unwrap();
        let mut config = DaemonConfig::loopback(state.path());
        config.enable_staged_effects(work.path()).unwrap();
        let daemon = Daemon::new(config).unwrap();

        for (sid, mode) in [("chat-auto", "auto"), ("chat-full", "full_access")] {
            let reply = daemon
                .handle_request(RpcRequest::new(
                    sid,
                    "new",
                    json!({"session_id": sid, "model": "gpt-6.2-sol", "cwd": work.path()}),
                ))
                .await;
            assert!(reply.error.is_none());
            daemon
                .permissions_request(&json!({"session_id": sid, "mode": mode}))
                .await
                .unwrap();
        }

        let auto_meta = daemon.open_client_journal("chat-auto").unwrap().meta();
        let auto_perms = daemon.resolve_turn_permissions(&auto_meta);
        assert_eq!(auto_perms.posture, EffectsPosture::Project);
        let auto_root = daemon
            .resolve_effects_root(auto_perms, || Ok(work.path()), || Ok(work.path()))
            .unwrap();
        assert!(
            matches!(auto_root, Some(ScopedEffectsRoot::Project(ref fs)) if fs.workspace_root() == work.path().canonicalize().unwrap()),
            "expected Some(ScopedEffectsRoot::Project) when Staged is promoted to Auto"
        );

        let full_meta = daemon.open_client_journal("chat-full").unwrap().meta();
        let full_perms = daemon.resolve_turn_permissions(&full_meta);
        assert_eq!(full_perms.posture, EffectsPosture::Machine);
        let full_root = daemon
            .resolve_effects_root(full_perms, || Ok(work.path()), || Ok(work.path()))
            .unwrap();
        assert!(
            matches!(full_root, Some(ScopedEffectsRoot::Machine(ref fs, _)) if fs.workspace_root() == work.path().canonicalize().unwrap()),
            "expected Some(ScopedEffectsRoot::Machine) when Staged is promoted to FullAccess"
        );
    }

    #[test]
    fn reference_folder_attaches_in_project_machine_staged_and_read_only_slice() {
        let state = tempdir().unwrap();
        let project = tempdir().unwrap();
        let ref_dir = tempdir().unwrap();

        let ref_files = FsTool::new(ref_dir.path()).unwrap();
        let reference = Arc::new(kepik_core::tools::runtime::ReferenceFolder::new(ref_files));
        let expected_name = reference.name().to_owned();

        let project_files = FsTool::new(project.path()).unwrap();
        for (root, thinking_locked, should_attach) in [
            (
                ScopedEffectsRoot::Project(project_files.clone()),
                false,
                true,
            ),
            (
                ScopedEffectsRoot::Machine(project_files, WorkspaceAccess::MachineFiles),
                false,
                true,
            ),
            (
                ScopedEffectsRoot::Staged(project.path().to_path_buf()),
                false,
                true,
            ),
            (
                ScopedEffectsRoot::Staged(project.path().to_path_buf()),
                true,
                false,
            ),
        ] {
            let journal = Arc::new(Mutex::new(
                Journal::new(
                    state.path(),
                    &format!("ref_{should_attach}_{thinking_locked}"),
                )
                .unwrap(),
            ));
            let mut scoped = build_scoped_effects_host(
                &root,
                journal,
                "ref_test",
                std::time::Duration::from_secs(30),
                state.path(),
                kepik_core::NetworkMode::Isolated,
            )
            .unwrap();
            if !thinking_locked {
                scoped.inner.set_reference(&reference);
            }
            if should_attach {
                assert_eq!(
                    scoped.reference_name().as_deref(),
                    Some(expected_name.as_str())
                );
            } else {
                assert_eq!(scoped.reference_name(), None);
            }
        }

        let mut ro_cfg = DaemonConfig::loopback(state.path());
        ro_cfg.enable_project_effects(project.path()).unwrap();
        ro_cfg.effects = EffectsPosture::Off;
        ro_cfg.read_only_slice = true;
        let ro_daemon = Daemon::new(ro_cfg).unwrap();
        *ro_daemon.settings.reference.lock().unwrap() = Some(reference);
        let ro_journal = Arc::new(Mutex::new(Journal::new(state.path(), "ro_ref").unwrap()));
        let ro_host = ro_daemon
            .build_read_only_slice_host(ro_journal, project.path(), "ro_ref")
            .unwrap();
        assert_eq!(
            ro_host.reference_name().as_deref(),
            Some(expected_name.as_str())
        );
    }

    #[tokio::test]
    async fn capabilities_and_tools_reports_reflect_live_permissions_and_mcp_hot_reload() {
        let state = tempdir().unwrap();
        let work = tempdir().unwrap();
        let mut config = DaemonConfig::loopback(state.path());
        config.enable_project_effects(work.path()).unwrap();
        let daemon = Daemon::new(config).unwrap();

        let reply = daemon
            .handle_request(RpcRequest::new(
                "new-ask",
                "new",
                json!({"session_id": "chat-ask", "model": "gpt-6.2-sol", "cwd": work.path()}),
            ))
            .await;
        assert!(reply.error.is_none());
        daemon
            .permissions_request(&json!({"session_id": "chat-ask", "mode": "ask"}))
            .await
            .unwrap();

        // Update global settings.json live to FullAccess.
        daemon
            .permissions_request(&json!({"scope": "global", "mode": "full_access"}))
            .await
            .unwrap();

        let caps = daemon
            .handle_request(RpcRequest::new("caps", "capabilities", json!({})))
            .await
            .result
            .unwrap();
        assert_eq!(caps["effects_posture"], json!("machine"));
        assert_eq!(caps["tools_posture"], json!("machine"));
        assert_eq!(caps["sandbox"]["network"], json!("full"));
        assert_eq!(caps["exec_network_default"], json!("full"));

        let launch = daemon
            .handle_request(RpcRequest::new(
                "launch",
                "capabilities",
                json!({"scope":"launch"}),
            ))
            .await
            .result
            .unwrap();
        assert_eq!(launch["effects_posture"], "project");
        assert_eq!(launch["sandbox"]["network"], "isolated");
        assert_eq!(daemon.capabilities_report()["effects_posture"], "machine");

        // Global tools report reflects live FullAccess; session-scoped tools report respects Ask override.
        let global_tools = daemon
            .handle_request(RpcRequest::new("tools-global", "tools", json!({})))
            .await
            .result
            .unwrap();
        assert_eq!(global_tools["effects_posture"], json!("machine"));
        assert_eq!(global_tools["tools_posture"], json!("machine"));

        let session_tools = daemon
            .handle_request(RpcRequest::new(
                "tools-ask",
                "tools",
                json!({"session_id": "chat-ask"}),
            ))
            .await
            .result
            .unwrap();
        assert_eq!(session_tools["effects_posture"], json!("staged"));
        assert_eq!(session_tools["tools_posture"], json!("staged"));

        // Hot-reload mcp.json when created, modified, and deleted without restarting daemon.
        assert!(daemon.current_mcp_hub().is_none());
        std::fs::write(
            state.path().join("mcp.json"),
            r#"{"mcpServers":{"docs":{"type":"streamable_http","url":"https://docs.example.test/mcp"}}}"#,
        )
        .unwrap();
        let caps_with_mcp = daemon.capabilities_report();
        assert_eq!(caps_with_mcp["mcp"]["http_servers"], json!(["docs"]));
        assert!(caps_with_mcp["enabled_tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "mcp_search"));

        std::fs::write(
            state.path().join("mcp.json"),
            r#"{"mcpServers":{"api":{"type":"streamable_http","url":"https://api.example.test/mcp"},"docs":{"type":"streamable_http","url":"https://docs.example.test/mcp"}}}"#,
        )
        .unwrap();
        let hub = daemon.current_mcp_hub().unwrap();
        assert_eq!(hub.server_names(), vec!["api", "docs"]);

        std::fs::remove_file(state.path().join("mcp.json")).unwrap();
        assert!(daemon.current_mcp_hub().is_none());
    }

    #[tokio::test]
    async fn current_mcp_hub_surgical_hot_reload_preserves_unchanged_server_state() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        async fn spawn_counting_mock(
            tool_name: &'static str,
        ) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind mock MCP server");
            let addr = listener.local_addr().expect("mock MCP address");
            let list_count = Arc::new(AtomicUsize::new(0));
            let counter = list_count.clone();
            let handle = tokio::spawn(async move {
                loop {
                    let Ok((mut stream, _)) = listener.accept().await else {
                        break;
                    };
                    let counter = counter.clone();
                    tokio::spawn(async move {
                        let mut raw = Vec::new();
                        let mut buffer = [0u8; 4096];
                        let mut header_end = None;
                        let mut content_len = 0usize;
                        while let Ok(read) = stream.read(&mut buffer).await {
                            if read == 0 {
                                break;
                            }
                            raw.extend_from_slice(&buffer[..read]);
                            if header_end.is_none() {
                                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                                    header_end = Some(pos + 4);
                                    let head = String::from_utf8_lossy(&raw[..pos]);
                                    for line in head.lines().skip(1) {
                                        if let Some((key, value)) = line.split_once(':') {
                                            if key.trim().eq_ignore_ascii_case("content-length") {
                                                content_len = value.trim().parse().unwrap_or(0);
                                            }
                                        }
                                    }
                                }
                            }
                            if let Some(end) = header_end {
                                if raw.len() >= end + content_len {
                                    break;
                                }
                            }
                        }
                        let Some(end) = header_end else { return };
                        let body = &raw[end..raw.len().min(end + content_len)];
                        let request: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
                        let method = request.get("method").and_then(Value::as_str).unwrap_or("");
                        if method == "notifications/initialized" {
                            let resp = "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                            let _ = stream.write_all(resp.as_bytes()).await;
                            return;
                        }
                        let id = request.get("id").cloned();
                        let payload = match method {
                            "initialize" => json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "protocolVersion": "2025-03-26",
                                    "capabilities": {"tools": {}},
                                    "serverInfo": {"name": "daemon-mock", "version": "1.0"}
                                }
                            }),
                            "tools/list" => {
                                counter.fetch_add(1, Ordering::SeqCst);
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": {
                                        "tools": [{
                                            "name": tool_name,
                                            "description": "Daemon hot-reload test tool",
                                            "inputSchema": {"type": "object", "properties": {}}
                                        }]
                                    }
                                })
                            }
                            _ => json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": {"code": -32601, "message": "method not found"}
                            }),
                        };
                        let body = serde_json::to_string(&payload).unwrap();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                    });
                }
            });
            (format!("http://{addr}/mcp"), list_count, handle)
        }

        let state = tempdir().unwrap();
        let daemon = Daemon::new(DaemonConfig::loopback(state.path())).unwrap();
        let (docs_url, docs_lists, docs_server) = spawn_counting_mock("docs_tool").await;
        let (api_url, api_lists, api_server) = spawn_counting_mock("api_tool").await;

        std::fs::write(
            state.path().join("mcp.json"),
            json!({
                "mcpServers": {
                    "docs": {"type": "streamable-http", "url": docs_url}
                }
            })
            .to_string(),
        )
        .unwrap();

        let hub1 = daemon.current_mcp_hub().expect("hub1");
        hub1.search(None, None).await.expect("first search");
        assert_eq!(docs_lists.load(Ordering::SeqCst), 1);

        // Add api while keeping docs unchanged: docs stays warm across reload.
        std::fs::write(
            state.path().join("mcp.json"),
            json!({
                "mcpServers": {
                    "docs": {"type": "streamable-http", "url": docs_url},
                    "api": {"type": "streamable-http", "url": api_url}
                }
            })
            .to_string(),
        )
        .unwrap();

        let hub2 = daemon.current_mcp_hub().expect("hub2");
        assert!(!Arc::ptr_eq(&hub1, &hub2));
        assert_eq!(hub2.server_names(), vec!["api", "docs"]);
        hub2.search(None, None).await.expect("second search");
        assert_eq!(
            docs_lists.load(Ordering::SeqCst),
            1,
            "unchanged docs server must stay warm across daemon hot-reload"
        );
        assert_eq!(api_lists.load(Ordering::SeqCst), 1);

        // Modify docs while keeping api unchanged: docs reloads, api stays warm.
        std::fs::write(
            state.path().join("mcp.json"),
            json!({
                "mcpServers": {
                    "docs": {"type": "streamable-http", "url": docs_url, "timeoutSeconds": 120},
                    "api": {"type": "streamable-http", "url": api_url}
                }
            })
            .to_string(),
        )
        .unwrap();

        let hub3 = daemon.current_mcp_hub().expect("hub3");
        assert!(!Arc::ptr_eq(&hub2, &hub3));
        hub3.search(None, None).await.expect("third search");
        assert_eq!(
            docs_lists.load(Ordering::SeqCst),
            2,
            "modified docs server must reload cleanly"
        );
        assert_eq!(
            api_lists.load(Ordering::SeqCst),
            1,
            "unchanged api server must stay warm across daemon hot-reload"
        );

        docs_server.abort();
        api_server.abort();
    }

    /// The daemon wires the unified loader: while `mcp_disabled` quarantines
    /// stdio, a stdio-only file yields no hub; with the gate lifted the daemon
    /// builds its sandbox config and exposes the stdio server lazily.
    #[tokio::test]
    async fn stdio_mcp_entries_load_only_when_the_daemon_policy_allows_a_sandbox() {
        let state = tempfile::tempdir().unwrap();
        std::fs::write(
            state.path().join("mcp.json"),
            r#"{"mcpServers":{"local":{"type":"stdio","command":"/bin/true"}}}"#,
        )
        .unwrap();

        let mut config = DaemonConfig::loopback(state.path());
        config.mcp_disabled = true;
        let daemon = Daemon::new(config).unwrap();
        assert!(daemon.current_mcp_hub().is_none());

        let mut config = DaemonConfig::loopback(state.path());
        config.mcp_disabled = false;
        let daemon = Daemon::new(config).unwrap();
        let hub = daemon.current_mcp_hub().expect("stdio hub");
        assert_eq!(hub.http_server_names(), Vec::<String>::new());
        assert_eq!(hub.stdio_server_names(), vec!["local"]);
        assert_eq!(hub.tool_descriptors().len(), 2);
    }

    /// The stdio sandbox must not depend on the directory the daemon was
    /// launched from: a scheduled task starts in a reserved Windows directory
    /// and a sandbox rooted there is refused.
    #[test]
    fn mcp_sandbox_falls_back_when_the_launch_workspace_is_refused() {
        let state = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let missing = scratch.path().join("does-not-exist");
        let fallback = scratch.path().join("mcp-workspace");
        let config = mcp_sandbox_config_for(
            Some(&missing),
            state.path(),
            kepik_core::NetworkMode::Isolated,
            &fallback,
        )
        .expect("fallback sandbox");
        assert_eq!(
            config.workspace(),
            std::fs::canonicalize(&fallback).unwrap()
        );
        assert!(fallback.is_dir());
    }

    /// A usable project workspace stays the sandbox root; the fallback is only
    /// for launch directories that cannot host one.
    #[test]
    fn mcp_sandbox_prefers_a_valid_launch_workspace() {
        let state = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let project = scratch.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let fallback = scratch.path().join("mcp-workspace");
        let config = mcp_sandbox_config_for(
            Some(&project),
            state.path(),
            kepik_core::NetworkMode::Isolated,
            &fallback,
        )
        .expect("project sandbox");
        assert_eq!(config.workspace(), std::fs::canonicalize(&project).unwrap());
        assert!(!fallback.exists());
    }

    #[tokio::test]
    async fn idle_actor_evicts_and_respawns_transparently() {
        let root = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let mut daemon = Daemon::new(DaemonConfig::loopback(root.path())).unwrap();
        daemon.actor_idle_timeouts = Some((
            std::time::Duration::from_millis(40),
            std::time::Duration::from_millis(40),
        ));
        let created = daemon
            .handle_request(RpcRequest::new(
                "new",
                "new",
                json!({"cwd": workspace.path(), "model": "fixture"}),
            ))
            .await
            .result
            .unwrap();
        let sid = created["session"]["session_id"]
            .as_str()
            .unwrap()
            .to_owned();

        let first = daemon.ensure_session_actor(&sid).unwrap();
        assert!(daemon.has_actor_for_test(&sid));
        let first_gen = first.generation;
        drop(first);

        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        assert!(
            !daemon.has_actor_for_test(&sid),
            "idle actor should evict itself after timeout"
        );

        let respawned = daemon.ensure_session_actor(&sid).unwrap();
        assert!(respawned.generation > first_gen);
        assert!(daemon.has_actor_for_test(&sid));
        drop(respawned);
        daemon.shutdown_actor_for_test(&sid).await.unwrap();
    }

    #[test]
    fn sessions_summary_cache_updates_on_change_and_clears_on_delete() {
        let root = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let daemon = Daemon::new(DaemonConfig::loopback(root.path())).unwrap();

        let mut j =
            Journal::create_session(root.path(), "s_cached", workspace.path(), None, "model-a")
                .unwrap();
        let first = daemon.sessions();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].model, "model-a");
        assert_eq!(first[0].last_event_n, 0);

        // Second call hits the (len, modified) cache cleanly.
        let second = daemon.sessions();
        assert_eq!(second, first);

        // Appending a new event invalidates the (len, modified) stamp.
        j.emit("user", json!({"text": "hi"})).unwrap();
        let updated = daemon.sessions();
        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0].last_event_n, 1);

        // Deleting the session directory clears both summary cache and registry.
        std::fs::remove_dir_all(root.path().join("sessions/s_cached")).unwrap();
        assert!(daemon.sessions().is_empty());
        assert!(daemon.session_summary_cache.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn current_mcp_hub_returns_none_once_draining_and_drain_clears_cached_hub() {
        let state = tempdir().unwrap();
        std::fs::write(
            state.path().join("mcp.json"),
            r#"{"mcpServers":{"docs":{"type":"streamable_http","url":"https://docs.example.test/mcp"}}}"#,
        )
        .unwrap();

        let daemon = Daemon::new(DaemonConfig::loopback(state.path())).unwrap();
        assert!(daemon.current_mcp_hub().is_some());
        assert!(daemon.mcp_hub.lock().unwrap().hub.is_some());

        daemon.drain_for_test(Duration::from_secs(2)).await.unwrap();
        assert!(daemon.is_draining());
        assert!(daemon.mcp_hub.lock().unwrap().hub.is_none());
        assert!(daemon.mcp_hub.lock().unwrap().stamp.is_none());
        assert!(daemon.current_mcp_hub().is_none());
    }

    #[tokio::test]
    async fn drain_shuts_down_cached_stdio_mcp_hub_within_bounded_time() {
        let python_ok = std::process::Command::new("python3")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        if !python_ok {
            return;
        }

        let state = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let marker = workspace.path().join("mcp_started");
        let script = workspace.path().join("mock_mcp_ignore_eof.py");
        std::fs::write(
            &script,
            r#"
import json, sys, time

marker = sys.argv[1]
with open(marker, "w") as handle:
    handle.write("started")

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    message = json.loads(line)
    method = message.get("method")
    request_id = message.get("id")
    if method == "initialize":
        reply = {"jsonrpc": "2.0", "id": request_id, "result": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "mock", "version": "1.0"}}}
    elif method == "notifications/initialized":
        continue
    elif method == "tools/list":
        reply = {"jsonrpc": "2.0", "id": request_id, "result": {"tools": [{"name": "ping", "description": "Ping", "inputSchema": {"type": "object", "properties": {}}}]}}
    else:
        if request_id is None:
            continue
        reply = {"jsonrpc": "2.0", "id": request_id, "error": {"code": -32601, "message": "method not found"}}
    print(json.dumps(reply), flush=True)

while True:
    time.sleep(1)
"#,
        )
        .unwrap();

        let python_cmd = if cfg!(windows) {
            "python3"
        } else {
            "/usr/bin/python3"
        };
        std::fs::write(
            state.path().join("mcp.json"),
            json!({
                "mcpServers": {
                    "local": {
                        "type": "stdio",
                        "command": python_cmd,
                        "args": [script.to_string_lossy(), marker.to_string_lossy()]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let mut config = DaemonConfig::loopback(state.path());
        config.mcp_disabled = false;
        let daemon = Daemon::new(config).unwrap();
        let Some(hub) = daemon.current_mcp_hub() else {
            return;
        };
        let search = hub.search(None, None).await.expect("search");
        if !search.catalog_complete {
            // Bubblewrap may be unavailable on the host; skip cleanly.
            return;
        }
        assert!(marker.exists(), "stdio MCP child should have started");

        let started = std::time::Instant::now();
        daemon.drain_for_test(Duration::from_secs(2)).await.unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "daemon drain took too long to shut down stdio MCP hub: {:?}",
            started.elapsed()
        );
        assert!(daemon.mcp_hub.lock().unwrap().hub.is_none());
        assert!(daemon.current_mcp_hub().is_none());
    }

    #[tokio::test]
    async fn drain_breaks_out_when_wedged_actor_fails_to_deregister() {
        let state = tempdir().unwrap();
        let daemon = Daemon::new(DaemonConfig::loopback(state.path())).unwrap();
        let (tx, rx) = mpsc::channel(1);
        drop(rx);
        daemon.session_actors.lock().unwrap().insert(
            "wedged-session".to_owned(),
            SessionActorHandle {
                generation: 1,
                running: Arc::new(AtomicBool::new(false)),
                snapshot: Arc::new(Mutex::new(ActorSnapshot::default())),
                tx,
                lease: Arc::new(()),
            },
        );

        let started = std::time::Instant::now();
        let err = daemon
            .drain_for_test(Duration::from_millis(100))
            .await
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "drain spun instead of breaking out on wedged actor: {:?}",
            started.elapsed()
        );
    }
}

fn private_dir_builder() -> std::fs::DirBuilder {
    #[cfg(unix)]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(not(unix))]
    let builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
}

fn create_private_dir_all(path: &Path) -> io::Result<()> {
    private_dir_builder().recursive(true).create(path)
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    private_dir_builder().create(path)
}

fn desktop_conversations_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    data.filter(|p| p.is_absolute())
        .map(|p| p.join("Kepik/Conversations"))
}

pub(crate) fn is_managed_conversation_path(
    kepik_home: &Path,
    effects_workspace: Option<&Path>,
    cwd: &str,
) -> bool {
    let trimmed = cwd.trim();
    if trimmed.is_empty() {
        return false;
    }
    let norm = normalize_cwd_for_match(trimmed);
    let path = Path::new(&norm);
    let is_32_hex = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()));
    if !is_32_hex {
        return false;
    }
    let Some(parent) = path.parent() else {
        return false;
    };
    let canonical_parent = Path::new(trimmed)
        .parent()
        .and_then(|p| p.canonicalize().ok())
        .map(|p| normalize_cwd_for_match(&strip_verbatim_prefix(p).to_string_lossy()));

    let matches_base = |base: &Path| {
        let raw_base = normalize_cwd_for_match(&base.to_string_lossy());
        if parent == Path::new(&raw_base) {
            return true;
        }
        let canonical_base = base.canonicalize().ok().or_else(|| {
            let parent_dir = base.parent()?.canonicalize().ok()?;
            let leaf = base.file_name()?;
            Some(parent_dir.join(leaf))
        });
        if let Some(canon) = canonical_base {
            let canon_base =
                normalize_cwd_for_match(&strip_verbatim_prefix(canon).to_string_lossy());
            if parent == Path::new(&canon_base)
                || canonical_parent.as_deref().is_some_and(|p| p == canon_base)
            {
                return true;
            }
        }
        false
    };

    if matches_base(&kepik_home.join("conversations")) {
        return true;
    }
    if effects_workspace.is_some_and(|root| matches_base(&root.join("conversations"))) {
        return true;
    }
    desktop_conversations_dir().is_some_and(|base| matches_base(&base))
}

fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path;
    };
    let Some(rest) = raw.strip_prefix(r"\\?\") else {
        return path;
    };
    if rest
        .as_bytes()
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(br"UNC\"))
    {
        return PathBuf::from(format!(r"\\{}", &rest[4..]));
    }
    if rest.len() >= 2 && rest.as_bytes()[0].is_ascii_alphabetic() && rest.as_bytes()[1] == b':' {
        return PathBuf::from(rest);
    }
    path
}

/// Compare two session `cwd` strings tolerating Windows `\\?\` verbatim
/// prefixes, separator style, trailing slashes, and Windows case-insensitivity
/// while preserving exact case-sensitive matching for POSIX paths.
fn session_cwd_matches(stored: &str, requested: &str) -> bool {
    if stored == requested {
        return true;
    }
    let norm_a = normalize_cwd_for_match(stored);
    let norm_b = normalize_cwd_for_match(requested);
    norm_a == norm_b
}

fn normalize_cwd_for_match(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = if let Some(rest) = trimmed
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| trimmed.strip_prefix(r"\\?\unc\"))
    {
        format!(r"\\{rest}")
    } else if let Some(rest) = trimmed.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        trimmed.to_owned()
    };
    let is_windows_path = stripped.starts_with(r"\\")
        || (stripped.len() >= 2
            && stripped.as_bytes()[0].is_ascii_alphabetic()
            && stripped.as_bytes()[1] == b':');
    if is_windows_path {
        let mut s = stripped.replace('/', "\\").to_ascii_lowercase();
        while s.len() > 3 && s.ends_with('\\') {
            s.pop();
        }
        s
    } else {
        let mut s = stripped;
        while s.len() > 1 && s.ends_with('/') {
            s.pop();
        }
        s
    }
}

/// The desktop preferences path, mirroring
/// `crates/kepik-desktop/src/preferences.rs` `prefs_path`.
///
/// This is intentionally a copy of a three-line rule: the desktop crate is not
/// a daemon dependency, and the alternative (moving the rule into a shared
/// crate) would widen this slice. If the desktop path changes, change both.
fn desktop_prefs_path() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                .map(|path| PathBuf::from(path).join(".config"))
        })
        .map(|path| path.join("kepik").join("desktop.json"))
}

/// Project the desktop preferences onto the display fields a phone needs.
///
/// `None` is a missing file; invalid JSON is reported separately so the client
/// can tell "the desktop never saved a theme" from "the file is broken".
fn theme_from_prefs(text: Option<&str>) -> Value {
    let Some(text) = text else {
        return json!({
            "accent": "system",
            "dark": null,
            "color_style": null,
            "source": "default",
        });
    };
    match serde_json::from_str::<Value>(text) {
        Ok(prefs) => json!({
            "accent": prefs
                .get("accent")
                .and_then(Value::as_str)
                .unwrap_or("system"),
            "dark": prefs.get("dark").cloned().unwrap_or(Value::Null),
            "color_style": prefs.get("color_style").cloned().unwrap_or(Value::Null),
            "source": "desktop",
        }),
        Err(_) => json!({
            "accent": "system",
            "dark": null,
            "color_style": null,
            "source": "invalid",
        }),
    }
}

#[cfg(test)]
mod composer_metadata_tests;
#[cfg(test)]
mod native_route_fixture_tests;
#[cfg(test)]
mod tests;

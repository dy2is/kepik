//! Deterministic clarification gate (research 05, design §3.3).
//!
//! The model proposes a question; the harness decides whether a pause is
//! permitted. This broker owns that decision and every durable row it writes:
//!
//! - `ask_request`   — one posed question, durable before anyone is asked.
//! - `ask_response`  — how that question ended (answered, defaulted, denied,
//!   interrupted, cancelled). First resolution wins.
//! - `clarification` — the engine-written record of the gate (question,
//!   options, default, evidence, resolution). Never model-authored.
//! - `assumption`    — the default taken when nobody could answer (unattended
//!   run, timeout), so the choice stays auditable after compaction.
//!
//! Bounds, all enforced here rather than in the prompt:
//!
//! - At most [`MAX_QUESTIONS_PER_TURN`] questions per turn, one outstanding.
//!   The turn counter resets on [`QuestionBroker::begin_turn`].
//! - Fail-closed validation: a question, a blocking reason, a default, the
//!   consequence of that default, and the evidence of investigation are all
//!   required; a declared option needs both a label and a consequence.
//! - Unattended runs never block: with no attached client the default is
//!   returned immediately and journaled as an assumption.
//! - A bounded wait: [`DEFAULT_QUESTION_TIMEOUT`] (90 s), or the turn's
//!   cancellation, resolves the question instead of leaving a waiter forever.
//!
//! A default that would require inventing an API, path, schema, or acceptance
//! criterion is not detectable here; the `ask` descriptor's description states
//! that rule and the `blocked` outcome covers the case.

use crate::cancellation::TurnCancellation;
use crate::journal::Journal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, oneshot};

/// Questions one turn may pose. The fourth call is refused, not queued.
pub const MAX_QUESTIONS_PER_TURN: usize = 3;
/// How long an attached run waits for an answer before taking the default.
pub const DEFAULT_QUESTION_TIMEOUT: Duration = Duration::from_secs(90);
/// Upper bound on any single free-text field, mirroring the descriptor schema.
const MAX_TEXT_CHARS: usize = 4_000;
/// Upper bound on declared options.
const MAX_OPTIONS: usize = 6;
const REQUEST_CHANNEL_CAPACITY: usize = 64;

/// Whether a human can answer right now. The product boundary supplies the
/// live attachment count; `kepik-core` never reads the environment for this.
pub type PresenceProbe = Arc<dyn Fn() -> bool + Send + Sync>;

/// A probe that always reports an attached client (in-process callers that
/// hold the responder handle themselves, and attended-path tests).
pub fn always_attended() -> PresenceProbe {
    Arc::new(|| true)
}

/// A probe that never reports an attached client: every question takes its
/// default and journals an assumption.
pub fn never_attended() -> PresenceProbe {
    Arc::new(|| false)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    pub consequence: String,
}

/// One proposed clarification. `id` and `expires_at_ms` are assigned by the
/// broker; a caller-supplied value is replaced.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuestionRequest {
    pub id: String,
    pub question: String,
    pub why_blocking: String,
    #[serde(default)]
    pub options: Vec<QuestionOption>,
    pub default: String,
    pub consequence_of_default: String,
    pub evidence_of_investigation: String,
    pub expires_at_ms: u64,
}

impl QuestionRequest {
    /// Build a request for [`QuestionBroker::ask`]. Identity and expiry are
    /// assigned by the broker.
    pub fn new(
        question: impl Into<String>,
        why_blocking: impl Into<String>,
        options: Vec<QuestionOption>,
        default: impl Into<String>,
        consequence_of_default: impl Into<String>,
        evidence_of_investigation: impl Into<String>,
    ) -> Self {
        Self {
            id: String::new(),
            question: question.into(),
            why_blocking: why_blocking.into(),
            options,
            default: default.into(),
            consequence_of_default: consequence_of_default.into(),
            evidence_of_investigation: evidence_of_investigation.into(),
            expires_at_ms: 0,
        }
    }
}

/// How a posed question ended. `Answered` and `Defaulted` are usable by the
/// model; `Refused` is a refusal the model must not retry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionOutcome {
    Answered(String),
    Defaulted(String),
    Refused(String),
}

impl QuestionOutcome {
    /// The tool-result text: the answer, the default with an explicit
    /// `defaulted` marker, or the refusal reason.
    pub fn tool_text(&self) -> String {
        match self {
            Self::Answered(answer) => format!("The user answered: {answer}"),
            Self::Defaulted(default) => {
                format!("defaulted: no answer arrived. Proceed with the default: {default}")
            }
            Self::Refused(reason) => reason.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionResolution {
    Answered,
    Defaulted,
    /// The user dismissed the question (or the answer was empty).
    Denied,
    /// The turn was cancelled while the question waited.
    Interrupted,
    /// The waiter was dropped before any resolution.
    Cancelled,
}

impl QuestionResolution {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Answered => "answered",
            Self::Defaulted => "defaulted",
            Self::Denied => "denied",
            Self::Interrupted => "interrupted",
            Self::Cancelled => "cancelled",
        }
    }

    /// The `clarification` row's resolution vocabulary (research 05).
    fn clarification_resolution(self) -> &'static str {
        match self {
            Self::Answered => "answered",
            Self::Defaulted => "defaulted",
            Self::Denied | Self::Interrupted | Self::Cancelled => "blocked",
        }
    }
}

/// One resolution, broadcast so the product boundary can close its gate and
/// publish the client frame without polling the broker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionResolved {
    pub id: String,
    pub resolution: QuestionResolution,
    pub answer: Option<String>,
}

#[derive(Debug)]
pub enum QuestionError {
    Journal(io::Error),
}

impl std::fmt::Display for QuestionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Journal(error) => write!(f, "question journal error: {error}"),
        }
    }
}

impl std::error::Error for QuestionError {}

impl From<io::Error> for QuestionError {
    fn from(error: io::Error) -> Self {
        Self::Journal(error)
    }
}

struct Pending {
    request: QuestionRequest,
    sender: oneshot::Sender<QuestionOutcome>,
}

#[derive(Default)]
struct State {
    pending: HashMap<String, Pending>,
    turn: Option<String>,
    asked_this_turn: usize,
}

#[derive(Clone)]
pub struct QuestionBroker {
    journal: Arc<Mutex<Journal>>,
    state: Arc<Mutex<State>>,
    requests: broadcast::Sender<QuestionRequest>,
    resolutions: broadcast::Sender<QuestionResolved>,
    session_id: Option<String>,
    presence: PresenceProbe,
    timeout: Duration,
}

enum Start {
    Waiting(oneshot::Receiver<QuestionOutcome>),
    Immediate(QuestionOutcome),
}

impl QuestionBroker {
    pub fn new(
        journal: Arc<Mutex<Journal>>,
        session_id: impl Into<Option<String>>,
        presence: PresenceProbe,
    ) -> Self {
        let (requests, _) = broadcast::channel(REQUEST_CHANNEL_CAPACITY);
        let (resolutions, _) = broadcast::channel(REQUEST_CHANNEL_CAPACITY);
        Self {
            journal,
            state: Arc::new(Mutex::new(State::default())),
            requests,
            resolutions,
            session_id: session_id.into(),
            presence,
            timeout: DEFAULT_QUESTION_TIMEOUT,
        }
    }

    /// Bound the wait. Tests use a short timeout; the product boundary keeps
    /// the 90 s default.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn subscribe(&self) -> broadcast::Receiver<QuestionRequest> {
        self.requests.subscribe()
    }

    pub fn subscribe_resolutions(&self) -> broadcast::Receiver<QuestionResolved> {
        self.resolutions.subscribe()
    }

    pub fn pending(&self) -> Vec<QuestionRequest> {
        self.state
            .lock()
            .expect("question state lock poisoned")
            .pending
            .values()
            .map(|pending| pending.request.clone())
            .collect()
    }

    pub fn asked_this_turn(&self) -> usize {
        self.state
            .lock()
            .expect("question state lock poisoned")
            .asked_this_turn
    }

    /// Reset the per-turn question budget. Idempotent for the same turn so a
    /// repeated notification cannot re-arm a spent budget mid-turn.
    pub fn begin_turn(&self, turn_id: &str) {
        let mut state = self.state.lock().expect("question state lock poisoned");
        if state.turn.as_deref() != Some(turn_id) {
            state.turn = Some(turn_id.to_owned());
            state.asked_this_turn = 0;
        }
    }

    /// Pose one question and wait for its outcome.
    pub async fn ask(&self, request: QuestionRequest) -> QuestionOutcome {
        self.ask_cancellable(request, None).await
    }

    /// Pose one question, resolving early if the turn is cancelled.
    pub async fn ask_cancellable(
        &self,
        mut request: QuestionRequest,
        cancellation: Option<&TurnCancellation>,
    ) -> QuestionOutcome {
        if let Err(reason) = validate(&request) {
            return QuestionOutcome::Refused(reason);
        }
        request.id = format!("ask_{}", uuid::Uuid::new_v4().simple());
        request.expires_at_ms = now_ms().saturating_add(duration_ms(self.timeout));
        let id = request.id.clone();
        let receiver = match self.start(request) {
            Start::Waiting(receiver) => receiver,
            Start::Immediate(outcome) => return outcome,
        };
        // A dropped waiter (cancelled turn task) must not leave the question
        // pending forever: the guard resolves it as cancelled on drop.
        let _guard = PendingGuard {
            broker: self,
            id: id.clone(),
        };
        self.wait(id, receiver, cancellation).await
    }

    fn start(&self, request: QuestionRequest) -> Start {
        let mut state = self.state.lock().expect("question state lock poisoned");
        if !state.pending.is_empty() {
            return Start::Immediate(QuestionOutcome::Refused(
                "another question is already outstanding; wait for its answer instead of asking again"
                    .into(),
            ));
        }
        if state.asked_this_turn >= MAX_QUESTIONS_PER_TURN {
            return Start::Immediate(QuestionOutcome::Refused(format!(
                "question budget exhausted ({MAX_QUESTIONS_PER_TURN} per turn). Do not ask again: proceed on the safest default and state the assumption"
            )));
        }
        let turn = state.turn.clone();
        if !(self.presence)() {
            state.asked_this_turn = state.asked_this_turn.saturating_add(1);
            drop(state);
            let _ = self.record_clarification(
                &request,
                turn.as_deref(),
                QuestionResolution::Defaulted,
                None,
                "unattended",
            );
            let _ = self.record_assumption(&request, turn.as_deref());
            let _ = self.resolutions.send(QuestionResolved {
                id: request.id.clone(),
                resolution: QuestionResolution::Defaulted,
                answer: None,
            });
            return Start::Immediate(QuestionOutcome::Defaulted(request.default.clone()));
        }
        if let Err(error) = self.record_ask_request(&request, turn.as_deref()) {
            return Start::Immediate(QuestionOutcome::Refused(format!(
                "the question could not be durably recorded: {error}; proceed on the safest default and state the assumption"
            )));
        }
        state.asked_this_turn = state.asked_this_turn.saturating_add(1);
        let (sender, receiver) = oneshot::channel();
        state.pending.insert(
            request.id.clone(),
            Pending {
                request: request.clone(),
                sender,
            },
        );
        drop(state);
        let _ = self.requests.send(request);
        Start::Waiting(receiver)
    }

    async fn wait(
        &self,
        id: String,
        mut receiver: oneshot::Receiver<QuestionOutcome>,
        cancellation: Option<&TurnCancellation>,
    ) -> QuestionOutcome {
        let closed = || {
            QuestionOutcome::Refused(
                "the question was closed without an answer; proceed on the safest default and state the assumption"
                    .into(),
            )
        };
        if let Some(cancellation) = cancellation {
            tokio::select! {
                biased;
                resolved = &mut receiver => resolved.unwrap_or_else(|_| closed()),
                _ = cancellation.cancelled() => self.resolve_early(&id, QuestionResolution::Interrupted, "interrupted", receiver).await,
                _ = tokio::time::sleep(self.timeout) => self.resolve_early(&id, QuestionResolution::Defaulted, "timeout", receiver).await,
            }
        } else {
            tokio::select! {
                biased;
                resolved = &mut receiver => resolved.unwrap_or_else(|_| closed()),
                _ = tokio::time::sleep(self.timeout) => self.resolve_early(&id, QuestionResolution::Defaulted, "timeout", receiver).await,
            }
        }
    }

    /// Resolve a deadline/cancellation race. If another resolution already won,
    /// the waiter's outcome is what that winner sent, not this branch's.
    async fn resolve_early(
        &self,
        id: &str,
        resolution: QuestionResolution,
        reason: &str,
        receiver: oneshot::Receiver<QuestionOutcome>,
    ) -> QuestionOutcome {
        match self.finish(id, resolution, None, reason) {
            Ok(Some(outcome)) => outcome,
            Ok(None) | Err(_) => receiver.await.unwrap_or_else(|_| {
                QuestionOutcome::Refused(
                    "the question was resolved without delivering an answer; proceed on the safest default and state the assumption"
                        .into(),
                )
            }),
        }
    }

    /// First resolution wins. `None` means the question was already resolved.
    fn finish(
        &self,
        id: &str,
        resolution: QuestionResolution,
        answer: Option<String>,
        reason: &str,
    ) -> Result<Option<QuestionOutcome>, QuestionError> {
        let (pending, turn) = {
            let mut state = self.state.lock().expect("question state lock poisoned");
            let Some(pending) = state.pending.remove(id) else {
                return Ok(None);
            };
            (pending, state.turn.clone())
        };
        let request = &pending.request;
        let outcome = outcome_for(request, resolution, answer.as_deref());
        self.record_clarification(
            request,
            turn.as_deref(),
            resolution,
            answer.as_deref(),
            reason,
        )?;
        if resolution == QuestionResolution::Defaulted {
            self.record_assumption(request, turn.as_deref())?;
        }
        self.record_ask_response(request, resolution, answer.as_deref(), reason)?;
        let _ = self.resolutions.send(QuestionResolved {
            id: id.to_owned(),
            resolution,
            answer: answer.clone(),
        });
        let _ = pending.sender.send(outcome.clone());
        Ok(Some(outcome))
    }

    /// Answer one outstanding question. Returns `false` when it was already
    /// resolved (a deadline or a previous answer won).
    pub fn respond(&self, id: &str, answer: &str) -> Result<bool, QuestionError> {
        let Some(request) = self.lookup(id) else {
            return Ok(false);
        };
        let answer = answer.trim();
        let dismissed = answer.is_empty()
            || answer.eq_ignore_ascii_case("deny")
            || answer.eq_ignore_ascii_case("dismiss");
        let resolution = if dismissed {
            QuestionResolution::Denied
        } else {
            QuestionResolution::Answered
        };
        let answer = (!dismissed).then(|| answer.to_owned());
        let reason = if dismissed {
            "user_dismissed"
        } else {
            "user_answered"
        };
        Ok(self
            .finish(&request.id, resolution, answer, reason)?
            .is_some())
    }

    /// Resolve one outstanding question as cancelled (turn interrupt, session
    /// teardown). Never leaves a waiter blocked.
    pub fn cancel(&self, id: &str, reason: &str) -> Result<bool, QuestionError> {
        let Some(request) = self.lookup(id) else {
            return Ok(false);
        };
        Ok(self
            .finish(&request.id, QuestionResolution::Cancelled, None, reason)?
            .is_some())
    }

    /// Resolve one outstanding question as its default (the client detached
    /// between the presence check and the gate, or the run was interrupted).
    /// Journals the assumption exactly like a deadline expiry.
    pub fn default_now(&self, id: &str, reason: &str) -> Result<bool, QuestionError> {
        let Some(request) = self.lookup(id) else {
            return Ok(false);
        };
        Ok(self
            .finish(&request.id, QuestionResolution::Defaulted, None, reason)?
            .is_some())
    }

    fn lookup(&self, id: &str) -> Option<QuestionRequest> {
        self.state
            .lock()
            .expect("question state lock poisoned")
            .pending
            .get(id)
            .map(|pending| pending.request.clone())
    }

    fn record_ask_request(&self, request: &QuestionRequest, turn: Option<&str>) -> io::Result<()> {
        let mut journal = self.journal.lock().expect("journal lock poisoned");
        journal.emit(
            "ask_request",
            json!({
                "gate_id": request.id,
                "ask_id": request.id,
                "question_id": request.id,
                "session_id": self.session_id,
                "gate_kind": "ask",
                "description": request.question,
                "question": request.question,
                "why_blocking": request.why_blocking,
                // The wire gate renders one label per button; consequences
                // stay in `option_details` and in the clarification row.
                "options": labels(request),
                "option_details": request.options,
                "multiple": false,
                "default": request.default,
                "consequence_of_default": request.consequence_of_default,
                "evidence_of_investigation": request.evidence_of_investigation,
                "turn_id": turn,
                "expires_at_ms": request.expires_at_ms,
            }),
        )?;
        Ok(())
    }

    fn record_ask_response(
        &self,
        request: &QuestionRequest,
        resolution: QuestionResolution,
        answer: Option<&str>,
        reason: &str,
    ) -> io::Result<()> {
        let mut journal = self.journal.lock().expect("journal lock poisoned");
        journal.emit(
            "ask_response",
            json!({
                "gate_id": request.id,
                "ask_id": request.id,
                "question_id": request.id,
                "session_id": self.session_id,
                "decision": resolution.as_str(),
                "answer": answer,
                "reason": reason,
            }),
        )?;
        Ok(())
    }

    fn record_clarification(
        &self,
        request: &QuestionRequest,
        turn: Option<&str>,
        resolution: QuestionResolution,
        answer: Option<&str>,
        reason: &str,
    ) -> io::Result<()> {
        let mut journal = self.journal.lock().expect("journal lock poisoned");
        journal.emit(
            "clarification",
            json!({
                "task_id": turn,
                "question_id": request.id,
                "kind": "ask",
                "question": request.question,
                "why_blocking": request.why_blocking,
                "options": request.options,
                "default": request.default,
                "consequence_of_default": request.consequence_of_default,
                "evidence_of_investigation": request.evidence_of_investigation,
                "answer": answer,
                "resolution": resolution.clarification_resolution(),
                "resolution_reason": reason,
                "session_id": self.session_id,
            }),
        )?;
        Ok(())
    }

    fn record_assumption(&self, request: &QuestionRequest, turn: Option<&str>) -> io::Result<()> {
        let mut journal = self.journal.lock().expect("journal lock poisoned");
        journal.emit(
            "assumption",
            json!({
                "assumption_id": format!("as_{}", uuid::Uuid::new_v4().simple()),
                "task_id": turn,
                "question_id": request.id,
                "statement": request.default,
                "origin": "default",
                // No path scope is known at ask time; `tier` is the
                // reversibility tier a later slice can supply.
                "scope": {"paths": [], "tier": Value::Null},
                "created_at": unix_seconds(),
                "contradicted_by": Value::Null,
                "session_id": self.session_id,
            }),
        )?;
        Ok(())
    }
}

/// A dropped waiter resolves its question instead of leaving it pending.
struct PendingGuard<'a> {
    broker: &'a QuestionBroker,
    id: String,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        let Ok(state) = self.broker.state.lock() else {
            return;
        };
        if !state.pending.contains_key(&self.id) {
            return;
        }
        drop(state);
        let _ = self.broker.finish(
            &self.id,
            QuestionResolution::Cancelled,
            None,
            "waiter_dropped",
        );
    }
}

fn outcome_for(
    request: &QuestionRequest,
    resolution: QuestionResolution,
    answer: Option<&str>,
) -> QuestionOutcome {
    match resolution {
        QuestionResolution::Answered => {
            QuestionOutcome::Answered(answer.unwrap_or_default().to_owned())
        }
        QuestionResolution::Defaulted => QuestionOutcome::Defaulted(request.default.clone()),
        QuestionResolution::Denied => QuestionOutcome::Refused(format!(
            "the user dismissed the question. Do not ask it again: proceed on the default ({}) and state the assumption",
            request.default
        )),
        QuestionResolution::Interrupted => QuestionOutcome::Refused(
            "the turn was interrupted before an answer arrived; proceed on the safest default and state the assumption"
                .into(),
        ),
        QuestionResolution::Cancelled => QuestionOutcome::Refused(
            "the question was cancelled before an answer arrived; proceed on the safest default and state the assumption"
                .into(),
        ),
    }
}

fn labels(request: &QuestionRequest) -> Vec<&str> {
    request
        .options
        .iter()
        .map(|option| option.label.as_str())
        .collect()
}

/// Fail-closed shape check. Every field a human needs to answer, and every
/// field the model needs to proceed without one, is required.
fn validate(request: &QuestionRequest) -> Result<(), String> {
    for (name, value) in [
        ("question", &request.question),
        ("why_blocking", &request.why_blocking),
        ("default", &request.default),
        ("consequence_of_default", &request.consequence_of_default),
        (
            "evidence_of_investigation",
            &request.evidence_of_investigation,
        ),
    ] {
        let value = value.trim();
        if value.is_empty() {
            return Err(format!(
                "ask refused: {name} is empty. A question needs the decision, why it blocks, the safe default, that default's consequence, and the searches already tried"
            ));
        }
        if value.chars().count() > MAX_TEXT_CHARS {
            return Err(format!(
                "ask refused: {name} exceeds {MAX_TEXT_CHARS} characters"
            ));
        }
    }
    if request.options.len() > MAX_OPTIONS {
        return Err(format!(
            "ask refused: at most {MAX_OPTIONS} options are supported"
        ));
    }
    for option in &request.options {
        if option.label.trim().is_empty() || option.consequence.trim().is_empty() {
            return Err(
                "ask refused: every option needs a label and the consequence of choosing it".into(),
            );
        }
    }
    Ok(())
}

fn duration_ms(duration: Duration) -> u64 {
    duration.as_millis().min(u64::MAX as u128) as u64
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, duration_ms)
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn broker(presence: PresenceProbe) -> (QuestionBroker, Arc<Mutex<Journal>>, tempfile::TempDir) {
        let dir = tempdir().unwrap();
        let journal = Arc::new(Mutex::new(Journal::new(dir.path(), "session").unwrap()));
        (
            QuestionBroker::new(journal.clone(), Some("session".into()), presence)
                .with_timeout(Duration::from_secs(2)),
            journal,
            dir,
        )
    }

    fn request(question: &str) -> QuestionRequest {
        QuestionRequest::new(
            question,
            "the retry bound changes the public API",
            vec![QuestionOption {
                label: "keep 3".into(),
                consequence: "callers keep the current contract".into(),
            }],
            "keep 3",
            "no caller changes, the bound stays undocumented",
            "searched src/ and docs/; neither defines the retry bound",
        )
    }

    fn rows(journal: &Arc<Mutex<Journal>>) -> Vec<String> {
        journal
            .lock()
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter_map(|event| event.kind().map(str::to_owned))
            .collect()
    }

    /// Wait until the spawned waiter has published its request.
    async fn wait_for_pending(broker: &QuestionBroker) {
        for _ in 0..200 {
            if !broker.pending().is_empty() {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("the question was never published");
    }

    #[tokio::test]
    async fn empty_required_fields_are_refused_before_a_gate_exists() {
        for (name, mutate) in [
            (
                "question",
                (|r: &mut QuestionRequest| r.question.clear()) as fn(&mut QuestionRequest),
            ),
            ("why_blocking", |r: &mut QuestionRequest| {
                r.why_blocking.clear();
            }),
            ("default", |r: &mut QuestionRequest| r.default.clear()),
            ("consequence_of_default", |r: &mut QuestionRequest| {
                r.consequence_of_default.clear();
            }),
            ("evidence_of_investigation", |r: &mut QuestionRequest| {
                r.evidence_of_investigation.clear();
            }),
        ] {
            let (broker, journal, _dir) = broker(always_attended());
            let mut invalid = request("Which retry bound?");
            mutate(&mut invalid);
            let outcome = broker.ask(invalid).await;
            match outcome {
                QuestionOutcome::Refused(reason) => {
                    assert!(reason.contains(name), "{name}: {reason}");
                }
                other => panic!("{name} must be refused, got {other:?}"),
            }
            assert!(broker.pending().is_empty());
            assert!(rows(&journal).is_empty(), "{name} must not write a row");
        }
    }

    #[tokio::test]
    async fn an_option_without_a_consequence_is_refused() {
        let (broker, _journal, _dir) = broker(always_attended());
        let mut invalid = request("Which retry bound?");
        invalid.options[0].consequence.clear();
        let outcome = broker.ask(invalid).await;
        assert!(
            matches!(outcome, QuestionOutcome::Refused(_)),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn the_fourth_question_in_one_turn_is_refused() {
        let (broker, _journal, _dir) = broker(never_attended());
        broker.begin_turn("turn-1");
        for n in 0..MAX_QUESTIONS_PER_TURN {
            let outcome = broker.ask(request(&format!("q{n}"))).await;
            assert!(
                matches!(outcome, QuestionOutcome::Defaulted(_)),
                "question {n}: {outcome:?}"
            );
        }
        let refused = broker.ask(request("q4")).await;
        match refused {
            QuestionOutcome::Refused(reason) => {
                assert!(reason.contains("budget exhausted"), "{reason}");
                assert!(reason.contains("default"), "{reason}");
            }
            other => panic!("the fourth question must be refused, got {other:?}"),
        }
        assert_eq!(broker.asked_this_turn(), MAX_QUESTIONS_PER_TURN);
        // A new turn re-arms the budget.
        broker.begin_turn("turn-2");
        assert_eq!(broker.asked_this_turn(), 0);
        assert!(matches!(
            broker.ask(request("q-again")).await,
            QuestionOutcome::Defaulted(_)
        ));
    }

    #[tokio::test]
    async fn one_outstanding_question_refuses_a_second() {
        let (broker, _journal, _dir) = broker(always_attended());
        broker.begin_turn("turn-1");
        let waiting = broker.clone();
        let task = tokio::spawn(async move { waiting.ask(request("first")).await });
        wait_for_pending(&broker).await;
        let second = broker.ask(request("second")).await;
        match second {
            QuestionOutcome::Refused(reason) => assert!(reason.contains("outstanding"), "{reason}"),
            other => panic!("a second outstanding question must be refused, got {other:?}"),
        }
        let id = broker.pending()[0].id.clone();
        assert!(broker.respond(&id, "keep 3").unwrap());
        assert_eq!(
            task.await.unwrap(),
            QuestionOutcome::Answered("keep 3".into())
        );
    }

    #[tokio::test]
    async fn respond_resolves_the_waiter_and_journals_the_gate_rows() {
        let (broker, journal, _dir) = broker(always_attended());
        broker.begin_turn("turn-1");
        let waiting = broker.clone();
        let task = tokio::spawn(async move { waiting.ask(request("Which retry bound?")).await });
        wait_for_pending(&broker).await;
        let id = broker.pending()[0].id.clone();
        assert!(broker.respond(&id, "raise it to 5").unwrap());
        assert!(!broker.respond(&id, "again").unwrap());
        assert_eq!(
            task.await.unwrap(),
            QuestionOutcome::Answered("raise it to 5".into())
        );
        assert!(broker.pending().is_empty());
        let events = journal.lock().unwrap().read_all().unwrap();
        assert_eq!(
            rows(&journal),
            vec!["ask_request", "clarification", "ask_response"]
        );
        let response = events
            .iter()
            .find(|event| event.kind() == Some("ask_response"))
            .unwrap();
        assert_eq!(response.get("decision"), Some(&json!("answered")));
        assert_eq!(response.get("answer"), Some(&json!("raise it to 5")));
        let clarification = events
            .iter()
            .find(|event| event.kind() == Some("clarification"))
            .unwrap();
        assert_eq!(clarification.get("resolution"), Some(&json!("answered")));
        assert_eq!(clarification.get("task_id"), Some(&json!("turn-1")));
        assert_eq!(
            clarification.get("evidence_of_investigation"),
            Some(&json!(
                "searched src/ and docs/; neither defines the retry bound"
            ))
        );
    }

    #[tokio::test]
    async fn a_timeout_takes_the_default_and_journals_an_assumption() {
        let dir = tempdir().unwrap();
        let journal = Arc::new(Mutex::new(Journal::new(dir.path(), "session").unwrap()));
        let broker =
            QuestionBroker::new(journal.clone(), Some("session".into()), always_attended())
                .with_timeout(Duration::from_millis(20));
        broker.begin_turn("turn-1");
        let outcome = broker.ask(request("Which retry bound?")).await;
        assert_eq!(outcome, QuestionOutcome::Defaulted("keep 3".into()));
        assert!(broker.pending().is_empty());
        let events = journal.lock().unwrap().read_all().unwrap();
        assert_eq!(
            rows(&journal),
            vec!["ask_request", "clarification", "assumption", "ask_response"]
        );
        let clarification = events
            .iter()
            .find(|event| event.kind() == Some("clarification"))
            .unwrap();
        assert_eq!(clarification.get("resolution"), Some(&json!("defaulted")));
        assert_eq!(
            clarification.get("resolution_reason"),
            Some(&json!("timeout"))
        );
        let assumption = events
            .iter()
            .find(|event| event.kind() == Some("assumption"))
            .unwrap();
        assert_eq!(assumption.get("origin"), Some(&json!("default")));
        assert_eq!(assumption.get("statement"), Some(&json!("keep 3")));
    }

    #[tokio::test]
    async fn an_unattended_run_defaults_without_a_gate() {
        let (broker, journal, _dir) = broker(never_attended());
        broker.begin_turn("turn-1");
        let outcome = broker.ask(request("Which retry bound?")).await;
        assert_eq!(outcome, QuestionOutcome::Defaulted("keep 3".into()));
        assert_eq!(rows(&journal), vec!["clarification", "assumption"]);
        let events = journal.lock().unwrap().read_all().unwrap();
        assert_eq!(
            events[1].get("origin"),
            Some(&json!("default")),
            "the taken default must be journaled as an assumption"
        );
    }

    #[tokio::test]
    async fn dropping_the_waiter_resolves_the_question() {
        let (broker, journal, _dir) = broker(always_attended());
        broker.begin_turn("turn-1");
        let waiting = broker.clone();
        let task = tokio::spawn(async move { waiting.ask(request("Which retry bound?")).await });
        wait_for_pending(&broker).await;
        assert_eq!(broker.pending().len(), 1);
        // Dropping the waiter must not leave the question pending forever.
        task.abort();
        let _ = task.await;
        for _ in 0..200 {
            if broker.pending().is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(
            broker.pending().is_empty(),
            "an aborted waiter must resolve its question"
        );
        let events = journal.lock().unwrap().read_all().unwrap();
        let response = events
            .iter()
            .find(|event| event.kind() == Some("ask_response"))
            .expect("the cancellation is durable");
        assert_eq!(response.get("decision"), Some(&json!("cancelled")));
        assert_eq!(response.get("reason"), Some(&json!("waiter_dropped")));
    }

    #[test]
    fn the_descriptor_and_the_broker_agree_on_the_required_fields() {
        let descriptor = crate::tools::registry::ask_descriptor();
        for required in [
            "question",
            "why_blocking",
            "default",
            "consequence_of_default",
            "evidence_of_investigation",
        ] {
            assert!(
                descriptor.input_schema["required"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|name| name == required),
                "{required} must be required by the descriptor"
            );
            assert!(
                descriptor.input_schema["properties"]
                    .get(required)
                    .is_some(),
                "{required} must be described",
            );
        }
        descriptor
            .validate_arguments(&json!({
                "question": "Which retry bound?",
                "why_blocking": "it changes the public API",
                "options": [{"label": "keep 3", "consequence": "no caller changes"}],
                "default": "keep 3",
                "consequence_of_default": "the bound stays undocumented",
                "evidence_of_investigation": "searched src/ and docs/"
            }))
            .expect("the documented shape must validate");
        assert!(descriptor
            .validate_arguments(&json!({"question": "only a question"}))
            .is_err());
    }

    #[tokio::test]
    async fn failed_journal_write_does_not_consume_question_budget() {
        let (broker, _journal, dir) = broker(always_attended());
        broker.begin_turn("turn-1");

        // Break journal writes by placing a pending restore intent marker in the session dir.
        let restore_intent = dir
            .path()
            .join("sessions")
            .join("session")
            .join(".restore-intent.json");
        std::fs::write(&restore_intent, b"{}").unwrap();

        let outcome = broker.ask(request("Which retry bound?")).await;
        match outcome {
            QuestionOutcome::Refused(reason) => {
                assert!(reason.contains("could not be durably recorded"), "{reason}");
            }
            other => panic!("journal write failure must refuse, got {other:?}"),
        }
        assert_eq!(broker.asked_this_turn(), 0);
        assert!(broker.pending().is_empty());

        // Clear the marker: all MAX_QUESTIONS_PER_TURN slots remain available.
        std::fs::remove_file(&restore_intent).unwrap();
        for n in 0..MAX_QUESTIONS_PER_TURN {
            let waiting = broker.clone();
            let task = tokio::spawn(async move { waiting.ask(request(&format!("q{n}"))).await });
            wait_for_pending(&broker).await;
            let id = broker.pending()[0].id.clone();
            assert!(broker.respond(&id, "keep 3").unwrap());
            assert_eq!(
                task.await.unwrap(),
                QuestionOutcome::Answered("keep 3".into())
            );
        }
        assert_eq!(broker.asked_this_turn(), MAX_QUESTIONS_PER_TURN);
        let fourth = broker.ask(request("q4")).await;
        assert!(matches!(fourth, QuestionOutcome::Refused(_)));
    }
}

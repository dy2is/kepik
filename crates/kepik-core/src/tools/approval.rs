use super::policy::{ApprovalRule, ApprovalRules};
use crate::cancellation::TurnCancellation;
use crate::journal::{Journal, JournalEvent};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, oneshot};

/// Material authority supplied by the executor, never by model arguments.
/// Root/plan identities must identify the effective capability and sandbox, not
/// just their display names. Revalidate this snapshot immediately before effect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalContext {
    pub capability_root: String,
    pub network_mode: String,
    pub network_hosts: Vec<String>,
    pub sandbox_plan_identity: String,
    pub policy_version: String,
    pub tool_schema_version: String,
    pub turn_id: String,
    pub attempt: u64,
}

impl ApprovalContext {
    pub fn digest(&self) -> String {
        digest(&json!({"approval_context_v1": self}))
    }

    // Family decisions persist across turns, but never across an authority
    // change. Turn/attempt still participate in every individual approval.
    fn rule_scope(&self) -> String {
        digest(&json!({
            "capability_root": self.capability_root,
            "network_mode": self.network_mode,
            "network_hosts": self.network_hosts,
            "sandbox_plan_identity": self.sandbox_plan_identity,
            "policy_version": self.policy_version,
            "tool_schema_version": self.tool_schema_version,
        }))
    }

    fn validate(&self) -> Result<(), ApprovalError> {
        if [
            &self.capability_root,
            &self.network_mode,
            &self.sandbox_plan_identity,
            &self.policy_version,
            &self.tool_schema_version,
            &self.turn_id,
        ]
        .iter()
        .any(|field| field.trim().is_empty())
        {
            return Err(ApprovalError::InvalidContext);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub approval_id: String,
    pub call_id: String,
    pub family: String,
    pub fingerprint: String,
    pub description: String,
    pub preview: Option<String>,
    pub expires_at_ms: u64,
    #[serde(default)]
    pub context_digest: Option<String>,
    #[serde(default)]
    pub context: Option<ApprovalContext>,
    #[serde(default)]
    pub call_fingerprint: Option<String>,
}

impl ApprovalRequest {
    /// Build a request for [`ApprovalBroker::request_bound`]. Identity,
    /// fingerprint binding, and expiry are assigned by the broker.
    pub fn new(
        call_id: impl Into<String>,
        family: impl Into<String>,
        call_fingerprint: impl Into<String>,
        description: impl Into<String>,
        preview: Option<String>,
    ) -> Self {
        Self {
            approval_id: String::new(),
            call_id: call_id.into(),
            family: family.into(),
            fingerprint: call_fingerprint.into(),
            description: description.into(),
            preview,
            expires_at_ms: 0,
            context_digest: None,
            context: None,
            call_fingerprint: None,
        }
    }

    fn valid_binding(&self) -> bool {
        match (&self.context, &self.context_digest, &self.call_fingerprint) {
            (Some(context), Some(context_digest), Some(call_fingerprint)) => {
                context.validate().is_ok()
                    && context.digest() == *context_digest
                    && bound_fingerprint(call_fingerprint, context_digest, self.preview.as_deref())
                        == self.fingerprint
            }
            (None, None, None) => true, // Explicitly unbound legacy request.
            _ => false,
        }
    }

    fn scope(&self) -> String {
        self.context
            .as_ref()
            .map_or_else(|| "legacy".into(), ApprovalContext::rule_scope)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    Allow,
    Deny,
    AllowFamily,
    DenyFamily,
    Cancelled,
    Orphaned,
}

/// Keep the durable `orphaned` decision compatible while distinguishing an
/// actual deadline expiry from other reasons a request could not grant.
#[derive(Debug, Clone, Copy)]
pub(super) struct ApprovalResolution {
    pub(super) decision: ApprovalDecision,
    pub(super) timed_out: bool,
}

impl From<ApprovalDecision> for ApprovalResolution {
    fn from(decision: ApprovalDecision) -> Self {
        Self {
            decision,
            timed_out: false,
        }
    }
}

#[derive(Debug)]
pub enum ApprovalError {
    Journal(io::Error),
    Closed,
    InvalidContext,
    StaleContext,
    FamilyGrantDisabled,
    Recovery(String),
}

impl std::fmt::Display for ApprovalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Journal(error) => write!(f, "approval journal error: {error}"),
            Self::Closed => write!(f, "approval request was closed"),
            Self::InvalidContext => write!(f, "approval requires complete material context"),
            Self::StaleContext => write!(f, "stale approval context; no grant accepted"),
            Self::FamilyGrantDisabled => {
                write!(
                    f,
                    "family allow is not permitted; approve each effect individually"
                )
            }
            Self::Recovery(reason) => write!(f, "approval recovery refused: {reason}"),
        }
    }
}

impl std::error::Error for ApprovalError {}

struct Pending {
    request: ApprovalRequest,
    // Restarted requests remain visible but cannot grant without reattachment.
    sender: Option<oneshot::Sender<ApprovalResolution>>,
}

#[derive(Default)]
struct State {
    pending: HashMap<String, Pending>,
    recovery_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ApprovalMode {
    FamilyGrants,
    PerEffect,
}

#[derive(Clone)]
pub struct ApprovalBroker {
    journal: Arc<Mutex<Journal>>,
    state: Arc<Mutex<State>>,
    requests: broadcast::Sender<ApprovalRequest>,
    session_id: Option<String>,
    mode: ApprovalMode,
}

pub struct ApprovalWait<'a> {
    pub timeout: Duration,
    pub cancellation: &'a TurnCancellation,
}

impl ApprovalBroker {
    pub fn new(journal: Arc<Mutex<Journal>>) -> Self {
        Self::new_with_session(journal, None)
    }

    pub fn new_with_session(
        journal: Arc<Mutex<Journal>>,
        session_id: impl Into<Option<String>>,
    ) -> Self {
        Self::new_with_mode(journal, session_id, ApprovalMode::FamilyGrants)
    }

    pub(super) fn new_with_mode(
        journal: Arc<Mutex<Journal>>,
        session_id: impl Into<Option<String>>,
        mode: ApprovalMode,
    ) -> Self {
        let (requests, _) = broadcast::channel(64);
        let broker = Self {
            journal,
            state: Arc::new(Mutex::new(State::default())),
            requests,
            session_id: session_id.into(),
            mode,
        };
        if let Err(error) = broker.recover() {
            let mut state = broker.state.lock().expect("approval state lock poisoned");
            // Never present a partially reconstructed set as actionable.
            state.pending.clear();
            state.recovery_error = Some(error.to_string());
        }
        broker
    }

    fn recover(&self) -> Result<(), ApprovalError> {
        let mut state = self.state.lock().expect("approval state lock poisoned");
        let mut journal = self.journal.lock().expect("journal lock poisoned");
        journal.refresh().map_err(ApprovalError::Journal)?;
        let mut seen = HashSet::new();
        for event in journal.events() {
            match event.kind() {
                Some("approve_request") if self.owns(event) => {
                    let request: ApprovalRequest = serde_json::from_value(event.to_value())
                        .map_err(|_| ApprovalError::Recovery("malformed request".into()))?;
                    if !request.valid_binding() || !seen.insert(request.approval_id.clone()) {
                        return Err(ApprovalError::Recovery(
                            "invalid or duplicate request identity".into(),
                        ));
                    }
                    state.pending.insert(
                        request.approval_id.clone(),
                        Pending {
                            request,
                            sender: None,
                        },
                    );
                }
                Some("approve_response") => {
                    if let Some(id) = event.get("approval_id").and_then(Value::as_str) {
                        if let Some(pending) = state.pending.get(id) {
                            validate_response(event, &pending.request)?;
                            state.pending.remove(id);
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn owns(&self, event: &JournalEvent) -> bool {
        event.get("session_id").and_then(Value::as_str) == self.session_id.as_deref()
    }

    pub fn recovery_error(&self) -> Option<String> {
        self.state
            .lock()
            .expect("approval state lock poisoned")
            .recovery_error
            .clone()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ApprovalRequest> {
        self.requests.subscribe()
    }

    pub fn pending(&self) -> Vec<ApprovalRequest> {
        self.state
            .lock()
            .expect("approval state lock poisoned")
            .pending
            .values()
            .map(|pending| pending.request.clone())
            .collect()
    }

    pub async fn request_and_wait(
        &self,
        call_id: &str,
        family: &str,
        fingerprint: &str,
        description: &str,
        preview: Option<String>,
        timeout: Duration,
    ) -> Result<ApprovalDecision, ApprovalError> {
        let cancellation = TurnCancellation::default();
        self.request_and_wait_cancellable(
            call_id,
            family,
            fingerprint,
            description,
            preview,
            ApprovalWait {
                timeout,
                cancellation: &cancellation,
            },
        )
        .await
    }

    /// Legacy, explicitly unbound API. Do not use for newly enabled effects.
    pub async fn request_and_wait_cancellable(
        &self,
        call_id: &str,
        family: &str,
        fingerprint: &str,
        description: &str,
        preview: Option<String>,
        wait: ApprovalWait<'_>,
    ) -> Result<ApprovalDecision, ApprovalError> {
        Ok(self
            .request_and_wait_cancellable_resolved(
                call_id,
                family,
                fingerprint,
                description,
                preview,
                wait,
            )
            .await?
            .decision)
    }

    /// Same as [`Self::request_and_wait_cancellable`], but the resolution also
    /// says whether the request ended at its deadline or was orphaned before it.
    pub(super) async fn request_and_wait_cancellable_resolved(
        &self,
        call_id: &str,
        family: &str,
        fingerprint: &str,
        description: &str,
        preview: Option<String>,
        wait: ApprovalWait<'_>,
    ) -> Result<ApprovalResolution, ApprovalError> {
        self.start(
            ApprovalRequest {
                approval_id: format!("ap_{}", uuid::Uuid::new_v4().simple()),
                call_id: call_id.into(),
                family: family.into(),
                fingerprint: fingerprint.into(),
                description: description.into(),
                preview,
                expires_at_ms: now_ms().saturating_add(duration_ms(wait.timeout)),
                context_digest: None,
                context: None,
                call_fingerprint: None,
            },
            wait,
        )
        .await
    }

    /// Bound request path. The executor must supply and later revalidate the
    /// effective context.
    pub async fn request_bound(
        &self,
        request: ApprovalRequest,
        context: ApprovalContext,
        wait: ApprovalWait<'_>,
    ) -> Result<ApprovalDecision, ApprovalError> {
        Ok(self
            .request_bound_resolved(request, context, wait)
            .await?
            .decision)
    }

    /// Same as [`Self::request_bound`], but the resolution also says whether
    /// the request ended at its deadline or was orphaned before it.
    pub(super) async fn request_bound_resolved(
        &self,
        mut request: ApprovalRequest,
        context: ApprovalContext,
        wait: ApprovalWait<'_>,
    ) -> Result<ApprovalResolution, ApprovalError> {
        context.validate()?;
        let context_digest = context.digest();
        let call_fingerprint = request.fingerprint.clone();
        request.approval_id = format!("ap_{}", uuid::Uuid::new_v4().simple());
        request.fingerprint = bound_fingerprint(
            &call_fingerprint,
            &context_digest,
            request.preview.as_deref(),
        );
        request.context_digest = Some(context_digest);
        request.context = Some(context);
        request.call_fingerprint = Some(call_fingerprint);
        request.expires_at_ms = now_ms().saturating_add(duration_ms(wait.timeout));
        self.start(request, wait).await
    }

    async fn start(
        &self,
        mut request: ApprovalRequest,
        wait: ApprovalWait<'_>,
    ) -> Result<ApprovalResolution, ApprovalError> {
        if wait.cancellation.is_cancelled() {
            return Ok(ApprovalDecision::Cancelled.into());
        }
        let (sender, receiver) = oneshot::channel();
        let automatic = {
            let mut state = self.state.lock().expect("approval state lock poisoned");
            check_recovery(&state)?;
            let mut journal = self.journal.lock().expect("journal lock poisoned");
            let rules = self.rules_from_events(journal.events(), &request.scope())?;
            let rule = rules.get(&request.family);
            let fired = match rule {
                Some(ApprovalRule::Never) => "never",
                Some(ApprovalRule::Always) => "always",
                None => "prompt",
            };
            request.description = format!(
                "approval rule {fired} for family '{}': {}",
                request.family, request.description
            );
            let mut payload = serde_json::to_value(&request).expect("approval is serializable");
            payload["session_id"] = json!(self.session_id);
            payload["gate_kind"] = json!("approval");
            payload["rule_fired"] = json!(fired);
            journal
                .emit("approve_request", payload)
                .map_err(ApprovalError::Journal)?;
            state.pending.insert(
                request.approval_id.clone(),
                Pending {
                    request: request.clone(),
                    sender: Some(sender),
                },
            );
            rule.map(|rule| {
                if rule == ApprovalRule::Never {
                    ApprovalDecision::Deny
                } else {
                    ApprovalDecision::Allow
                }
            })
        };
        if let Some(decision) = automatic {
            self.finish(
                &request.approval_id,
                decision.into(),
                request.context.as_ref(),
                request.context_digest.as_deref(),
                true,
            )?;
        } else {
            let _ = self.requests.send(request.clone());
        }
        self.wait(request.approval_id, receiver, wait).await
    }

    async fn wait(
        &self,
        id: String,
        mut receiver: oneshot::Receiver<ApprovalResolution>,
        wait: ApprovalWait<'_>,
    ) -> Result<ApprovalResolution, ApprovalError> {
        let resolution = tokio::select! {
            biased;
            decision = &mut receiver => decision.map_err(|_| ApprovalError::Closed),
            _ = wait.cancellation.cancelled() => {
                self.finish(&id, ApprovalDecision::Cancelled.into(), None, None, false)?;
                receiver.await.map_err(|_| ApprovalError::Closed)
            }
            _ = tokio::time::sleep(wait.timeout) => {
                let timeout = ApprovalResolution {
                    decision: ApprovalDecision::Orphaned,
                    timed_out: true,
                };
                self.finish(&id, timeout, None, None, false)?;
                receiver.await.map_err(|_| ApprovalError::Closed)
            }
        }?;
        // This also covers resolutions found in the journal by a shared broker.
        self.check_decision_kind(resolution.decision)?;
        Ok(resolution)
    }

    /// Reattach only a bound, live request after restoring the exact turn and
    /// attempt. Expiry is never extended. No execution is resumed by this API.
    pub async fn resume_bound(
        &self,
        id: &str,
        context: &ApprovalContext,
        wait: ApprovalWait<'_>,
    ) -> Result<ApprovalDecision, ApprovalError> {
        let (sender, receiver) = oneshot::channel();
        let request = {
            let mut state = self.state.lock().expect("approval state lock poisoned");
            check_recovery(&state)?;
            let pending = state.pending.get_mut(id).ok_or(ApprovalError::Closed)?;
            if pending.sender.is_some() {
                return Err(ApprovalError::Recovery(
                    "request already has a waiter".into(),
                ));
            }
            let (request, context_digest) = (
                pending.request.clone(),
                pending.request.context_digest.clone(),
            );
            if pending.request.context.as_ref() != Some(context)
                || !pending.request.valid_binding()
                || now_ms() >= pending.request.expires_at_ms
            {
                drop(state);
                self.finish(
                    id,
                    ApprovalDecision::Orphaned.into(),
                    request.context.as_ref(),
                    context_digest.as_deref(),
                    false,
                )?;
                return Err(ApprovalError::StaleContext);
            }
            pending.sender = Some(sender);
            request
        };
        let remaining = Duration::from_millis(request.expires_at_ms.saturating_sub(now_ms()));
        let _ = self.requests.send(request);
        self.wait(
            id.into(),
            receiver,
            ApprovalWait {
                timeout: wait.timeout.min(remaining),
                cancellation: wait.cancellation,
            },
        )
        .await
        .map(|resolution| resolution.decision)
    }

    /// Check the broker's decision policy without resolving or changing a gate.
    /// Call before removing any caller-owned binding; resolution still checks
    /// the request's identity, deadline, and context. Per-effect mode disables
    /// family grants, not family denials.
    pub fn check_decision_kind(&self, decision: ApprovalDecision) -> Result<(), ApprovalError> {
        if self.mode == ApprovalMode::PerEffect && decision == ApprovalDecision::AllowFamily {
            return Err(ApprovalError::FamilyGrantDisabled);
        }
        Ok(())
    }

    pub fn respond(
        &self,
        approval_id: &str,
        decision: ApprovalDecision,
    ) -> Result<bool, ApprovalError> {
        self.finish(approval_id, decision.into(), None, None, false)
    }

    /// Both the echoed digest and freshly measured executor context are
    /// required. A context change durably orphans the old request.
    pub fn respond_bound(
        &self,
        id: &str,
        decision: ApprovalDecision,
        echoed_digest: &str,
        current: &ApprovalContext,
    ) -> Result<bool, ApprovalError> {
        self.finish(
            id,
            decision.into(),
            Some(current),
            Some(echoed_digest),
            false,
        )
    }

    fn finish(
        &self,
        id: &str,
        requested: ApprovalResolution,
        current: Option<&ApprovalContext>,
        echoed: Option<&str>,
        automatic: bool,
    ) -> Result<bool, ApprovalError> {
        // A forbidden decision must leave the original waiter and binding usable.
        self.check_decision_kind(requested.decision)?;
        let mut state = self.state.lock().expect("approval state lock poisoned");
        check_recovery(&state)?;
        let Some(pending) = state.pending.get(id) else {
            return Ok(false);
        };
        let request = &pending.request;
        let mut journal = self.journal.lock().expect("journal lock poisoned");
        let events = journal.events();
        // Serialize across brokers sharing the journal, not only cloned handles.
        if let Some(event) = events.iter().find(|event| {
            event.kind() == Some("approve_response")
                && event.get("approval_id").and_then(Value::as_str) == Some(id)
        }) {
            let accepted = validate_response(event, request)?;
            if let Some(sender) = state.pending.remove(id).and_then(|pending| pending.sender) {
                let _ = sender.send(accepted);
            }
            return Ok(false);
        }
        let decision = requested.decision;
        let terminal = matches!(
            decision,
            ApprovalDecision::Cancelled | ApprovalDecision::Orphaned
        );
        let stale = !terminal
            && request.context.is_some()
            && (current != request.context.as_ref()
                || echoed != request.context_digest.as_deref()
                || !request.valid_binding());
        let orphan =
            (request.context.is_some() && !terminal && (current.is_none() || echoed.is_none()))
                || pending
                    .sender
                    .as_ref()
                    .is_none_or(oneshot::Sender::is_closed);
        let timed_out = !stale
            && (requested.timed_out
                || (decision != ApprovalDecision::Cancelled && now_ms() >= request.expires_at_ms));
        let rules = self.rules_from_events(events, &request.scope())?;
        let never = rules.get(&request.family) == Some(ApprovalRule::Never);
        let accepted = if stale || orphan || timed_out {
            ApprovalDecision::Orphaned
        } else if never
            && matches!(
                decision,
                ApprovalDecision::Allow | ApprovalDecision::AllowFamily
            )
        {
            ApprovalDecision::Deny
        } else {
            decision
        };
        // Response and family rule are one durable event: a partial two-event
        // commit must never grant a call without persisting the selected rule.
        // A family decision is durable only when it is bound to material
        // authority. The explicit legacy path remains a one-call answer.
        let family_rule = if request.context.is_some() {
            match accepted {
                ApprovalDecision::AllowFamily => Some(ApprovalRule::Always),
                ApprovalDecision::DenyFamily => Some(ApprovalRule::Never),
                _ => None,
            }
        } else {
            None
        };
        journal.emit("approve_response", json!({
            "approval_id": id, "call_id": request.call_id, "family": request.family,
            "fingerprint": request.fingerprint, "context_digest": request.context_digest,
            "session_id": self.session_id, "decision": accepted,
            "family_rule": family_rule, "rule_scope": request.scope(),
            "rule_fired": if never { "never" } else if automatic { "always" } else { "prompt" },
            "refusal_reason": if timed_out {
                Some("denied by timeout")
            } else if stale {
                Some("stale_context")
            } else if accepted == ApprovalDecision::Orphaned {
                Some("orphaned")
            } else {
                None
            },
        })).map_err(ApprovalError::Journal)?;
        let pending = state
            .pending
            .remove(id)
            .expect("pending decision was locked");
        if let Some(sender) = pending.sender {
            let _ = sender.send(ApprovalResolution {
                decision: accepted,
                timed_out,
            });
        }
        if stale {
            return Err(ApprovalError::StaleContext);
        }
        Ok(true)
    }

    fn rules_from_events(
        &self,
        events: &[JournalEvent],
        scope: &str,
    ) -> Result<ApprovalRules, ApprovalError> {
        let mut rules = ApprovalRules::default();
        for event in events {
            if event.kind() != Some("approve_response")
                || !self.owns(event)
                || event.get("rule_scope").and_then(Value::as_str) != Some(scope)
            {
                continue;
            }
            let Some(rule) = event.get("family_rule").filter(|value| !value.is_null()) else {
                continue;
            };
            let rule: ApprovalRule = serde_json::from_value(rule.clone())
                .map_err(|_| ApprovalError::Recovery("invalid family rule".into()))?;
            let family = event
                .get("family")
                .and_then(Value::as_str)
                .ok_or_else(|| ApprovalError::Recovery("family rule missing family".into()))?;
            // Disregard historical grants in per-effect mode without changing
            // the durable record or weakening sticky denials.
            if self.mode == ApprovalMode::PerEffect && rule == ApprovalRule::Always {
                continue;
            }
            rules.insert(family, rule);
        }
        Ok(rules)
    }
}

fn validate_response(
    event: &JournalEvent,
    request: &ApprovalRequest,
) -> Result<ApprovalResolution, ApprovalError> {
    if event.get("call_id").and_then(Value::as_str) != Some(&request.call_id)
        || event.get("fingerprint").and_then(Value::as_str) != Some(&request.fingerprint)
        || event.get("context_digest").and_then(Value::as_str) != request.context_digest.as_deref()
    {
        return Err(ApprovalError::Recovery("response identity mismatch".into()));
    }
    let decision = serde_json::from_value(event.get("decision").cloned().unwrap_or(Value::Null))
        .map_err(|_| ApprovalError::Recovery("invalid response decision".into()))?;
    Ok(ApprovalResolution {
        decision,
        timed_out: decision == ApprovalDecision::Orphaned
            && event.get("refusal_reason").and_then(Value::as_str) == Some("denied by timeout"),
    })
}

fn check_recovery(state: &State) -> Result<(), ApprovalError> {
    match &state.recovery_error {
        Some(error) => Err(ApprovalError::Recovery(error.clone())),
        None => Ok(()),
    }
}

fn digest(value: &Value) -> String {
    format!(
        "sha256:{:x}",
        Sha256::digest(serde_json::to_vec(value).expect("approval context is serializable"))
    )
}

fn bound_fingerprint(
    call_fingerprint: &str,
    context_digest: &str,
    preview: Option<&str>,
) -> String {
    digest(
        &json!({ "approval_identity_v1": { "call": call_fingerprint, "context": context_digest, "preview": preview } }),
    )
}

fn duration_ms(duration: Duration) -> u64 {
    duration.as_millis().min(u64::MAX as u128) as u64
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, duration_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::Journal;
    use tempfile::tempdir;

    fn broker() -> (ApprovalBroker, Arc<Mutex<Journal>>, tempfile::TempDir) {
        let dir = tempdir().unwrap();
        let journal = Arc::new(Mutex::new(Journal::new(dir.path(), "session").unwrap()));
        (ApprovalBroker::new(journal.clone()), journal, dir)
    }

    #[test]
    fn approval_recovery_refreshes_legacy_requests_and_rejects_mismatched_replies() {
        let (_, journal, dir) = broker();
        let mut writer = Journal::open_existing(dir.path(), "session").unwrap();
        writer
            .emit(
                "approve_request",
                json!({
                    "approval_id":"a", "call_id":"c", "family":"workspace:rw",
                    "fingerprint":"original", "description":"Edit", "expires_at_ms":0
                }),
            )
            .unwrap();
        let pending = ApprovalBroker::new(journal.clone()).pending();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].approval_id, "a");
        writer
            .emit(
                "approve_response",
                json!({
                    "approval_id":"a", "call_id":"c",
                    "fingerprint":"different", "decision":"allow"
                }),
            )
            .unwrap();
        let recovered = ApprovalBroker::new(journal);
        assert!(recovered.pending().is_empty());
        assert!(recovered
            .recovery_error()
            .is_some_and(|error| error.contains("response identity mismatch")));
    }

    #[tokio::test]
    async fn approval_is_durable_and_first_response_wins() {
        let (broker, journal, _dir) = broker();
        let waiting = broker.clone();
        let task = tokio::spawn(async move {
            waiting
                .request_and_wait(
                    "call-1",
                    "workspace:rw",
                    "sha256:fp",
                    "edit a.txt",
                    Some("-old\n+new".into()),
                    Duration::from_secs(2),
                )
                .await
                .unwrap()
        });
        for _ in 0..20 {
            if let Some(request) = broker.pending().first() {
                assert!(broker
                    .respond(&request.approval_id, ApprovalDecision::Allow)
                    .unwrap());
                assert!(!broker
                    .respond(&request.approval_id, ApprovalDecision::Deny)
                    .unwrap());
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(task.await.unwrap(), ApprovalDecision::Allow);
        let kinds = journal
            .lock()
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter_map(|event| event.kind().map(str::to_owned))
            .collect::<Vec<_>>();
        assert_eq!(kinds, vec!["approve_request", "approve_response"]);
    }

    #[tokio::test]
    async fn unanswered_approval_becomes_orphaned() {
        let (broker, journal, _dir) = broker();
        let decision = broker
            .request_and_wait(
                "call-2",
                "workspace:rw",
                "sha256:fp",
                "edit b.txt",
                None,
                Duration::from_millis(1),
            )
            .await
            .unwrap();
        assert_eq!(decision, ApprovalDecision::Orphaned);
        assert!(broker.pending().is_empty());
        let events = journal.lock().unwrap().read_all().unwrap();
        assert_eq!(events.last().unwrap().get("decision").unwrap(), "orphaned");
    }

    #[tokio::test]
    async fn cancellation_resolves_pending_approval_durably() {
        let (broker, journal, _dir) = broker();
        let cancellation = TurnCancellation::default();
        let cancelled = cancellation.clone();
        let waiting = broker.clone();
        let task = tokio::spawn(async move {
            waiting
                .request_and_wait_cancellable(
                    "call-cancel",
                    "workspace:rw",
                    "sha256:fp",
                    "edit c.txt",
                    None,
                    ApprovalWait {
                        timeout: Duration::from_secs(10),
                        cancellation: &cancellation,
                    },
                )
                .await
                .unwrap()
        });
        for _ in 0..20 {
            if !broker.pending().is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(broker.pending().len(), 1);
        assert!(cancelled.cancel());
        assert_eq!(task.await.unwrap(), ApprovalDecision::Cancelled);
        assert!(broker.pending().is_empty());
        let events = journal.lock().unwrap().read_all().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind(), Some("approve_request"));
        assert_eq!(events[1].kind(), Some("approve_response"));
        assert_eq!(events[1].get("decision"), Some(&json!("cancelled")));
    }
}

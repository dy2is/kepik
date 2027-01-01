//! Key routing, pending sends and pending gate sends.

use crate::commands::{filter_commands, is_help_command};
use crate::composer::ComposerDraft;
use crate::models::{parse_catalog, ModelPicker};
use crate::notices::FindDispatch;
use crate::notices::{context_notice, find_dispatch, FIND_NOTICE, MAX_HELP_NOTICE_CHARS};
use crate::reducer::ProjectionReducer;
use crate::state::ViewState;
use crate::theme::Theme;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use serde_json::{json, Value};
use std::io;

/// Dispatch the read-only context RPC used by Ctrl-I and `/context`.
/// Pending request identity is retained until a correlated response arrives.
pub(crate) fn dispatch_context_request<F>(pending: &mut Option<Value>, send: F) -> String
where
    F: FnOnce() -> io::Result<Value>,
{
    if pending.is_some() {
        return "context request pending; no duplicate sent".into();
    }
    match send() {
        Ok(request_id) => {
            *pending = Some(request_id);
            "context requested".into()
        }
        Err(error) => format!("context not requested: {error}"),
    }
}

/// Open the model picker from the current snapshot and request a live
/// catalog refresh. The picker paints its own surface; success returns no
/// notice, and a failed send is only an error line when no snapshot exists.
/// Catalog entries are daemon-provided; no model field is changed here.
pub(crate) fn dispatch_models_action<F>(
    picker: &mut Option<ModelPicker>,
    pending: &mut Option<Value>,
    current_model: Option<&str>,
    send: F,
) -> Option<String>
where
    F: FnOnce() -> io::Result<Value>,
{
    match picker {
        Some(existing) => {
            existing.sync_current(current_model);
            existing.begin_refresh();
        }
        None => *picker = Some(ModelPicker::loading(current_model)),
    }
    if pending.is_some() {
        return None;
    }
    match send() {
        Ok(request_id) => {
            *pending = Some(request_id);
            None
        }
        Err(error) => {
            if picker
                .as_ref()
                .is_some_and(|picker| picker.entries().is_empty())
            {
                *picker = None;
            }
            Some(format!("model catalog not requested: {error}"))
        }
    }
}

pub(crate) fn acknowledge_pending_context_request(
    pending: &mut Option<Value>,
    response: &kepik_types::RpcResponse,
) -> Option<String> {
    let request_id = pending.as_ref()?;
    if response.req_id.as_ref() != Some(request_id) && response.id.as_ref() != Some(request_id) {
        return None;
    }
    *pending = None;
    if response.error.is_some() {
        return Some("context request failed: daemon returned an error".into());
    }
    Some(response.result.as_ref().map_or_else(
        || "context unavailable: daemon returned no result".into(),
        context_notice,
    ))
}

/// The outcome of one correlated model-catalog response.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ModelsAck {
    /// The response belongs to another request.
    Unrelated,
    /// The catalog request failed; the surface stays open with the reason.
    Failed(String),
    /// The snapshot was replaced. The caller must repaint even though no
    /// notice is shown: the visible surface is the only feedback.
    Updated,
}

pub(crate) fn acknowledge_pending_models_request(
    pending: &mut Option<Value>,
    view: &mut ViewState,
    response: &kepik_types::RpcResponse,
) -> ModelsAck {
    let picker = &mut view.model_picker;
    let Some(request_id) = pending.as_ref() else {
        return ModelsAck::Unrelated;
    };
    if response.req_id.as_ref() != Some(request_id) && response.id.as_ref() != Some(request_id) {
        return ModelsAck::Unrelated;
    }
    *pending = None;
    if let Some(error) = response.error.as_ref() {
        let detail = format!("model catalog failed: {}", error.message);
        if let Some(picker) = picker.as_mut() {
            picker.fail(detail.clone());
        }
        return ModelsAck::Failed(detail);
    }
    let Some(result) = response.result.as_ref() else {
        let detail = "model catalog unavailable: daemon returned no result".to_owned();
        if let Some(picker) = picker.as_mut() {
            picker.fail(detail.clone());
        }
        return ModelsAck::Failed(detail);
    };
    // A late catalog response must not reopen a picker the user already
    // closed (or a successful model change already dismissed).
    let Some(picker) = picker.as_mut() else {
        return ModelsAck::Unrelated;
    };
    let (entries, source, detail) = parse_catalog(result);
    // Marty UX wave D8: retain `id -> context_length` across picker closes so
    // the slim lane's context percentage keeps a real denominator even after
    // the picker surface is dismissed. Only explicit positive windows enter
    // the map (zero/absent stay unknown → `?`, never guessed). Bounded by the
    // same cap as the picker snapshot.
    view.catalog_windows.clear();
    for entry in &entries {
        if let Some(window) = entry.context_length {
            if view.catalog_windows.len() < crate::models::MAX_MODEL_ENTRIES {
                view.catalog_windows.insert(entry.id.clone(), window);
            }
        }
    }
    picker.set_catalog(entries, source, detail);
    ModelsAck::Updated
}

pub(crate) fn model_was_confirmed(response: &kepik_types::RpcResponse, target: &str) -> bool {
    response.error.is_none()
        && response.result.as_ref().is_some_and(|result| {
            result.get("model").and_then(Value::as_str) == Some(target)
                && result
                    .get("accepted")
                    .is_none_or(|accepted| accepted.as_bool() == Some(true))
        })
}

pub(crate) fn acknowledge_pending_model_request(
    pending: &mut Option<Value>,
    reducer: &mut ProjectionReducer,
    view: &mut ViewState,
    response: &kepik_types::RpcResponse,
) -> Option<String> {
    let sent = pending.as_ref()?;
    let request_id = sent.get("id")?;
    if response.req_id.as_ref() != Some(request_id) && response.id.as_ref() != Some(request_id) {
        return None;
    }
    let target = sent.get("model")?.as_str()?.to_owned();
    *pending = None;
    if let Some(result) = response
        .result
        .as_ref()
        .filter(|_| model_was_confirmed(response, &target))
        .filter(|result| {
            let session = view.session_id.as_deref().or(reducer.session_id.as_deref());
            session.is_none_or(|session| {
                result
                    .get("session_id")
                    .is_none_or(|value| value.as_str() == Some(session))
            })
        })
    {
        // Only a correlated daemon confirmation reaches the revision gate.
        reducer.apply_model_ack(target, result, view);
        view.model_picker = None;
        Some("model change acknowledged".into())
    } else {
        if let Some(picker) = view.model_picker.as_mut() {
            picker.clear_applying();
            picker.set_detail("daemon did not confirm the model change");
        }
        Some(
            "daemon did not confirm model change; model unchanged · Enter retry · Esc cancel"
                .into(),
        )
    }
}

pub(crate) fn help_notice(input: &str) -> String {
    let query = input
        .strip_prefix("/help")
        .map(str::trim)
        .unwrap_or_default();
    let matches = filter_commands(query);
    let heading = if query.is_empty() {
        "commands:"
    } else {
        "commands matching query:"
    };
    let mut notice = String::from(heading);
    for (name, description) in matches {
        let line = format!("\n  {name} - {description}");
        if notice.chars().count() + line.chars().count() > MAX_HELP_NOTICE_CHARS {
            notice.push_str("\n  ...");
            break;
        }
        notice.push_str(&line);
    }
    if notice == heading {
        notice.push_str("\n  no matching commands");
    }
    notice
}

#[allow(dead_code)]
pub(crate) fn help_dispatch(input: &str) -> Option<String> {
    is_help_command(input).then(|| help_notice(input))
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum InputAction {
    Ignore,
    Help,
    ClearDraft,
    Interrupt,
    Find,
    EndFind { clear: bool },
    Detach,
    BlockedDetach,
    Newline,
    Models,
    Tasks,
    Context,
    Review,
    Report,
    ToggleThinking,
    ToggleNearestThinking,
    ToggleActivityDetails,
    Debug,
    Undo,
    Redo,
    HistoryOlder,
    JumpEnd,
    Key(KeyEvent),
}

/// Modifier namespaces that are never plain text.
///
/// Control and Alt carry the local verbs; modern terminals can additionally
/// deliver Super, Hyper, and Meta (kitty CSI-u encoding). A chord carrying any
/// of these must either match an explicit binding or be dropped — it must
/// never degrade into composer characters, or an unknown terminal chord would
/// read as accepted text.
pub(crate) fn reserved_modifiers() -> KeyModifiers {
    KeyModifiers::CONTROL
        | KeyModifiers::ALT
        | KeyModifiers::SUPER
        | KeyModifiers::HYPER
        | KeyModifiers::META
}

pub(crate) fn route_key(key: KeyEvent, finding: bool, pending_gate: bool) -> InputAction {
    if key.kind == KeyEventKind::Release {
        return InputAction::Ignore;
    }

    // Keep this separate from the composer navigation below: terminals report
    // Ctrl-PageUp as a modified non-character key, so it must not become a
    // local scroll operation.
    if key.code == KeyCode::PageUp && key.modifiers == KeyModifiers::CONTROL {
        return InputAction::HistoryOlder;
    }
    if key.code == KeyCode::End && key.modifiers == KeyModifiers::CONTROL {
        return InputAction::JumpEnd;
    }
    // Always-reachable fallbacks: legacy terminals encode Ctrl-M as Enter,
    // Ctrl-I as Tab, and Ctrl-H as Backspace, so those chords can be dead.
    if key.code == KeyCode::F(1) && key.modifiers.is_empty() {
        return InputAction::Help;
    }
    if key.modifiers == KeyModifiers::ALT {
        match key.code {
            KeyCode::Char('m') => return InputAction::Models,
            KeyCode::Char('i') => return InputAction::Context,
            KeyCode::Char('w') => return InputAction::ToggleNearestThinking,
            _ => {}
        }
    }

    if let KeyCode::Char(character) = key.code {
        if key.modifiers.intersects(reserved_modifiers()) {
            return if key.modifiers == KeyModifiers::CONTROL {
                match character {
                    'c' => InputAction::ClearDraft,
                    'h' => InputAction::Help,
                    'd' if pending_gate => InputAction::BlockedDetach,
                    'd' => InputAction::Detach,
                    'f' if !pending_gate => InputAction::Find,
                    'j' => InputAction::Newline,
                    'm' => InputAction::Models,
                    't' => InputAction::Tasks,
                    'i' => InputAction::Context,
                    'r' => InputAction::Review,
                    // Ctrl-O: one action turns this session into a prefilled
                    // GitHub issue draft. Free in every surface; Ctrl-B would
                    // collide with the default tmux prefix.
                    'o' => InputAction::Report,
                    'w' => InputAction::ToggleThinking,
                    'e' => InputAction::ToggleActivityDetails,
                    'g' => InputAction::Debug,
                    'z' => InputAction::Undo,
                    // Ctrl-U (kill line) belongs to the composer/find match,
                    // which clears the draft; route it through instead of
                    // ignoring it (r10/family finding 5).
                    'u' => InputAction::Key(key),
                    'y' if !pending_gate => InputAction::Redo,
                    'y' => InputAction::Key(key),
                    _ => InputAction::Ignore,
                }
            } else {
                InputAction::Ignore
            };
        }
        if character.is_control() {
            return InputAction::Ignore;
        }
        if character == 'q' && key.modifiers.is_empty() && pending_gate {
            return InputAction::BlockedDetach;
        }
    }

    // Modified editing controls are not alternate bindings. In particular,
    // terminals may encode an Alt-prefixed Escape as `Esc + Alt`; forwarding
    // that event to a gate would dismiss it as if plain Escape had been
    // pressed. Keep Shift+Tab available as BackTab, but reject all other
    // modifier combinations for controls whose meaning is mode-local.
    if key.modifiers.intersects(reserved_modifiers())
        && matches!(
            key.code,
            KeyCode::Backspace
                | KeyCode::Enter
                | KeyCode::Esc
                | KeyCode::Delete
                | KeyCode::Tab
                | KeyCode::BackTab
        )
    {
        return InputAction::Ignore;
    }

    if finding && !pending_gate {
        match key.code {
            KeyCode::Enter => return InputAction::EndFind { clear: false },
            KeyCode::Esc => return InputAction::EndFind { clear: true },
            _ => {}
        }
    }

    // Only codes consumed by the application are forwarded. Crossterm can
    // expose protocol-only keys (function keys, locks, media, and keypad
    // variants); treating those as editable input makes unknown terminal
    // sequences look like accepted text to downstream surfaces.
    if !matches!(
        key.code,
        KeyCode::Backspace
            | KeyCode::Enter
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Up
            | KeyCode::Down
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::PageUp
            | KeyCode::PageDown
            | KeyCode::Tab
            | KeyCode::BackTab
            | KeyCode::Delete
            | KeyCode::Char(_)
            | KeyCode::Esc
    ) {
        return InputAction::Ignore;
    }
    InputAction::Key(key)
}

#[derive(Default)]
pub(crate) struct FindInput {
    pub(crate) saved_draft: Option<ComposerDraft>,
}

impl FindInput {
    pub(crate) fn is_active(&self) -> bool {
        self.saved_draft.is_some()
    }

    pub(crate) fn begin(&mut self, draft: &mut ComposerDraft, query: &str) {
        if !self.is_active() {
            self.saved_draft = Some(std::mem::replace(draft, ComposerDraft::from(query)));
        }
    }

    pub(crate) fn finish(&mut self, draft: &mut ComposerDraft) {
        if let Some(saved) = self.saved_draft.take() {
            *draft = saved;
        }
    }
}

/// Enter the existing local find flow. The draft is saved by `FindInput` and
/// replaced with the query, so no prompt can reach the daemon while finding.
pub(crate) fn enter_find_mode(
    find_input: &mut FindInput,
    draft: &mut ComposerDraft,
    view_state: &mut ViewState,
    query: &str,
) -> &'static str {
    find_input.begin(draft, query);
    view_state.set_find_query(draft.as_str());
    FIND_NOTICE
}

/// Consume the exact local alias without accepting a sender callback. Keeping
/// this helper sender-free makes the no-RPC guarantee part of the dispatch
/// shape, while retaining Ctrl-F's `FindInput` and notice behavior.
pub(crate) fn find_alias_notice(
    input: &str,
    find_input: &mut FindInput,
    draft: &mut ComposerDraft,
    view_state: &mut ViewState,
) -> Option<&'static str> {
    if find_dispatch(input) == FindDispatch::Find {
        // The alias itself is a transient command, not a composer draft to
        // restore when find mode ends.
        draft.clear();
        Some(enter_find_mode(find_input, draft, view_state, ""))
    } else {
        None
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PendingSend {
    pub(crate) request_id: Value,
    pub(crate) draft: ComposerDraft,
}

/// Enqueue at most one prompt until its response arrives. The composer remains
/// editable, and a local enqueue failure must not consume its text or cursor.
pub(crate) fn enqueue_pending_send(
    pending: &mut Option<PendingSend>,
    draft: &ComposerDraft,
    send: impl FnOnce(&str) -> io::Result<Value>,
) -> io::Result<bool> {
    if pending.is_some() {
        return Ok(false);
    }
    let request_id = send(draft.as_str())?;
    *pending = Some(PendingSend {
        request_id,
        draft: draft.clone(),
    });
    Ok(true)
}

pub(crate) fn prompt_was_accepted(response: &kepik_types::RpcResponse) -> bool {
    response.error.is_none()
        && response.result.as_ref().is_some_and(|result| {
            ["started", "queued", "accepted"]
                .iter()
                .any(|key| result.get(key).and_then(Value::as_bool) == Some(true))
        })
}

/// Responses acknowledge delivery, not the turn's lifecycle. Live events remain
/// authoritative even when they arrive before the matching response.
pub(crate) fn acknowledge_pending_send(
    pending: &mut Option<PendingSend>,
    draft: &mut ComposerDraft,
    response: &kepik_types::RpcResponse,
) -> bool {
    let Some(sent) = pending.as_ref() else {
        return false;
    };
    if response.req_id.as_ref() != Some(&sent.request_id)
        && response.id.as_ref() != Some(&sent.request_id)
    {
        return false;
    }
    if prompt_was_accepted(response) && draft.as_str() == sent.draft.as_str() {
        draft.clear();
    }
    *pending = None;
    true
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GateAction {
    Allow,
    AllowSimilar,
    AllowFamily,
    Deny,
    Dismiss,
    Answer {
        index: usize,
        text: String,
    },
    /// Several checked options of a `multiple` ask, in option order.
    Choose {
        indices: Vec<usize>,
        labels: Vec<String>,
    },
    /// The user's own words, always offered next to the options.
    Text(String),
}

impl GateAction {
    fn status(&self) -> String {
        match self {
            Self::Allow => "allow".into(),
            Self::AllowSimilar => "allow_similar".into(),
            Self::AllowFamily => "allow_family".into(),
            Self::Deny => "deny".into(),
            Self::Dismiss => "dismissed".into(),
            Self::Answer { text, .. } | Self::Text(text) => text.clone(),
            Self::Choose { labels, .. } => labels.join(", "),
        }
    }
}

#[derive(Debug, PartialEq)]
pub(crate) struct PendingGateSend {
    pub(crate) request_id: Value,
    pub(crate) gate: kepik_types::PendingGate,
    pub(crate) generation: u64,
    pub(crate) action: GateAction,
}

/// One gate delivery at a time. Enqueue changes no daemon-owned gate state.
pub(crate) fn enqueue_pending_gate_send(
    pending: &mut Option<PendingGateSend>,
    gate: &kepik_types::PendingGate,
    generation: u64,
    action: GateAction,
    python_protocol: bool,
    send: impl FnOnce(&str, Value) -> io::Result<Value>,
) -> io::Result<bool> {
    if pending.is_some() {
        return Ok(false);
    }
    let method = match gate.kind {
        kepik_types::GateKind::Approval => "approve",
        kepik_types::GateKind::Ask => "answer",
    };
    let payload = if python_protocol {
        let id = gate.gate_id.parse::<u64>().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "gate has no numeric Python id; response not sent",
            )
        })?;
        match &action {
            GateAction::Allow => json!({"id": id, "allow": true}),
            GateAction::AllowSimilar | GateAction::AllowFamily => {
                json!({"id": id, "allow": true, "persist": "always"})
            }
            GateAction::Deny => json!({"id": id, "allow": false}),
            GateAction::Dismiss => json!({"id": id, "dismissed": true}),
            GateAction::Answer { index, .. } => json!({"id": id, "choice": [index]}),
            GateAction::Choose { indices, .. } => json!({"id": id, "choice": indices}),
            GateAction::Text(text) => json!({"id": id, "text": text}),
        }
    } else {
        match &action {
            GateAction::Answer { text, .. } | GateAction::Text(text) => {
                json!({"ask_id": gate.gate_id, "answer": text})
            }
            // The Rust daemon carries one answer string; join the checked
            // labels so no selection is dropped.
            GateAction::Choose { labels, .. } => {
                json!({"ask_id": gate.gate_id, "answer": labels.join(", ")})
            }
            GateAction::Dismiss => json!({"ask_id": gate.gate_id, "decision": "deny"}),
            _ => json!({"approval_id": gate.gate_id, "decision": action.status()}),
        }
    };
    let request_id = send(method, payload)?;
    *pending = Some(PendingGateSend {
        request_id,
        gate: gate.clone(),
        generation,
        action,
    });
    Ok(true)
}

pub(crate) fn gate_send_notice(result: io::Result<bool>) -> String {
    match result {
        Ok(true) => "gate response sent; waiting for daemon acknowledgement".into(),
        Ok(false) => "awaiting gate response acknowledgement; no duplicate sent".into(),
        Err(error) => format!("gate response not enqueued: {error}"),
    }
}

/// Only positive daemon facts can complete the original gate. An unfamiliar
/// response leaves delivery uncertain and blocks repeat keys until reconnect.
pub(crate) fn acknowledge_pending_gate_send(
    pending: &mut Option<PendingGateSend>,
    reducer: &mut ProjectionReducer,
    view: &mut ViewState,
    theme: &Theme,
    response: &kepik_types::RpcResponse,
) -> Option<String> {
    let sent = pending.as_ref()?;
    if response.req_id.as_ref() != Some(&sent.request_id)
        && response.id.as_ref() != Some(&sent.request_id)
    {
        return None;
    }
    let acceptance_key = match sent.gate.kind {
        kepik_types::GateKind::Approval => "approved",
        kepik_types::GateKind::Ask => "answered",
    };
    let fact = |key: &str| {
        response
            .result
            .as_ref()
            .and_then(|result| result.get(key))
            .and_then(Value::as_bool)
    };
    let refusal = if let Some(error) = &response.error {
        Some(format!("{}: {}", error.code, error.message))
    } else if fact("unknown_id") == Some(true) {
        Some("unknown_id".into())
    } else if fact("already_answered") == Some(true) {
        Some("already_answered; this decision was not applied".into())
    } else if fact(acceptance_key) == Some(false) || fact("accepted") == Some(false) {
        Some("daemon refused the gate response".into())
    } else {
        None
    };
    if let Some(reason) = refusal {
        *pending = None;
        return Some(format!("gate response refused: {reason}; gate unchanged"));
    }
    if fact(acceptance_key) != Some(true) && fact("accepted") != Some(true) {
        return Some(
            "daemon did not confirm gate response; delivery uncertain, reconnect to verify".into(),
        );
    }
    let sent = pending.take().expect("matched pending gate response");
    let completed = reducer.complete_gate(
        &sent.gate,
        sent.generation,
        &sent.action.status(),
        view,
        theme,
    );
    Some(if completed {
        "gate response acknowledged".into()
    } else {
        "earlier gate response acknowledged; current gate unchanged".into()
    })
}

pub(crate) fn ask_option_index(key: char, option_count: usize) -> Option<usize> {
    let index = key.to_digit(10)?.checked_sub(1)? as usize;
    (index < option_count).then_some(index)
}

pub(crate) fn blocked_mutation_notice(
    view_only: bool,
    steer_supported: bool,
    method: &str,
) -> Option<&'static str> {
    if view_only {
        Some("read-only view; daemon owns this session, mutation not sent")
    } else if method == "queue" && !steer_supported {
        Some("daemon does not advertise queue.v0 or steer.v1; message not queued")
    } else {
        None
    }
}

#[cfg(test)]
mod key_boundary_tests {
    use super::{route_key, InputAction};
    use crate::composer::{ComposerDraft, ComposerEditHistory};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    #[test]
    fn modified_escape_and_enter_cannot_dismiss_a_gate_or_submit_a_draft() {
        for modifiers in [
            KeyModifiers::ALT,
            KeyModifiers::CONTROL,
            KeyModifiers::SUPER,
        ] {
            for code in [KeyCode::Esc, KeyCode::Enter] {
                assert_eq!(
                    route_key(KeyEvent::new(code, modifiers), true, true),
                    InputAction::Ignore,
                    "{modifiers:?} + {code:?} must not act as a plain key"
                );
            }
        }
        let escape = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(
            route_key(escape, true, false),
            InputAction::EndFind { clear: true }
        );
        assert_eq!(route_key(escape, true, true), InputAction::Key(escape));
    }

    #[test]
    fn alt_w_toggles_the_nearest_reasoning_and_never_types_a_letter() {
        let key = KeyEvent::new(KeyCode::Char('w'), KeyModifiers::ALT);
        for (finding, gate) in [(false, false), (true, false), (false, true), (true, true)] {
            assert_eq!(
                route_key(key, finding, gate),
                InputAction::ToggleNearestThinking
            );
        }
        let other = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT);
        assert_eq!(route_key(other, false, false), InputAction::Ignore);
        let all = KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL);
        assert_eq!(route_key(all, false, false), InputAction::ToggleThinking);
    }

    #[test]
    fn unknown_and_super_modified_keys_never_become_composer_text() {
        for code in [KeyCode::Null, KeyCode::F(24), KeyCode::CapsLock] {
            assert_eq!(
                route_key(KeyEvent::new(code, KeyModifiers::NONE), false, false),
                InputAction::Ignore
            );
        }
        for modifiers in [
            KeyModifiers::SUPER,
            KeyModifiers::META,
            KeyModifiers::HYPER,
            KeyModifiers::SHIFT | KeyModifiers::SUPER,
        ] {
            assert_eq!(
                route_key(KeyEvent::new(KeyCode::Char('x'), modifiers), false, false),
                InputAction::Ignore
            );
        }
        assert_eq!(
            route_key(
                KeyEvent::new(KeyCode::Char('X'), KeyModifiers::SHIFT),
                false,
                false
            ),
            InputAction::Key(KeyEvent::new(KeyCode::Char('X'), KeyModifiers::SHIFT))
        );
    }

    #[test]
    fn paste_at_utf8_boundary_is_data_not_enter_or_escape() {
        let mut exact = ComposerDraft::new();
        let mut edits = ComposerEditHistory::default();
        let payload = "line\n\u{1b}[31m";
        let exact_result = edits.insert_paste(&mut exact, payload);
        assert!(!exact_result.truncated);
        assert_eq!(exact.as_str(), payload);

        let mut draft = ComposerDraft::from("prefix");
        let paste = format!(
            "{}🦔\n\u{1b}[31m",
            "é".repeat(ComposerDraft::MAX_PASTE_CHARS - 6)
        );
        let result = edits.insert_paste(&mut draft, &paste);
        assert!(result.truncated);
        assert_eq!(
            draft.as_str().chars().count(),
            ComposerDraft::MAX_PASTE_CHARS
        );
        assert!(draft.as_str().ends_with("é"));
        assert!(!draft.as_str().contains("🦔"));
        // Bracketed-paste framing makes these ordinary payload characters;
        // app.rs sanitizes controls at the surface boundary, outside this
        // routing module. The key layer must not interpret them as keys.
    }
}

#[cfg(test)]
mod pending_gate_send_tests {
    use super::{acknowledge_pending_gate_send, enqueue_pending_gate_send, GateAction};
    use crate::{ProjectionReducer, Theme, ViewState};
    use kepik_types::{GateKind, PendingGate, RpcResponse, WireEvent};
    use serde_json::{json, Value};
    use std::io;

    fn gate(kind: GateKind, id: &str) -> PendingGate {
        PendingGate {
            gate_id: id.into(),
            session_id: "session".into(),
            kind,
            description: "operator decision".into(),
            call_id: None,
            fingerprint: None,
            preview: None,
            options: vec!["keep exact answer 🦀".into(), "replace".into()],
            multiple: false,
        }
    }

    fn response(alias: &str, request_id: Value, result: Value) -> RpcResponse {
        serde_json::from_value(json!({alias: request_id, "result": result})).unwrap()
    }

    #[test]
    fn multiple_choice_and_free_text_answers_use_each_daemon_wire_shape() {
        let ask = gate(GateKind::Ask, "9");
        let cases = [
            (
                GateAction::Choose {
                    indices: vec![0, 1],
                    labels: vec!["a".into(), "b".into()],
                },
                json!({"id": 9, "choice": [0, 1]}),
                json!({"ask_id": "9", "answer": "a, b"}),
            ),
            (
                GateAction::Text("my own words".into()),
                json!({"id": 9, "text": "my own words"}),
                json!({"ask_id": "9", "answer": "my own words"}),
            ),
        ];
        for (action, python, rust) in cases {
            for (python_protocol, expected) in [(true, &python), (false, &rust)] {
                let mut pending = None;
                let mut sent = None;
                assert!(enqueue_pending_gate_send(
                    &mut pending,
                    &ask,
                    1,
                    action.clone(),
                    python_protocol,
                    |method, payload| {
                        assert_eq!(method, "answer");
                        sent = Some(payload);
                        Ok(json!("req"))
                    },
                )
                .unwrap());
                assert_eq!(sent.as_ref(), Some(expected));
            }
        }
    }

    #[test]
    fn numeric_python_gate_ack_completes_actual_action_in_place_not_on_enqueue() {
        for (kind, action, payload, result, status) in [
            (
                GateKind::Approval,
                GateAction::Deny,
                json!({"id": 17, "allow": false}),
                json!({"approved": true}),
                "deny",
            ),
            (
                GateKind::Approval,
                GateAction::AllowFamily,
                json!({"id": 17, "allow": true, "persist": "always"}),
                json!({"approved": true}),
                "allow_family",
            ),
            (
                GateKind::Ask,
                GateAction::Dismiss,
                json!({"id": 17, "dismissed": true}),
                json!({"answered": true}),
                "dismissed",
            ),
            (
                GateKind::Ask,
                GateAction::Answer {
                    index: 0,
                    text: "keep exact answer 🦀".into(),
                },
                json!({"id": 17, "choice": [0]}),
                json!({"answered": true}),
                "keep exact answer 🦀",
            ),
        ] {
            let theme = Theme::load();
            let mut view = ViewState::new(80, 24);
            let mut reducer = ProjectionReducer::default();
            let gate = gate(kind, "17");
            reducer.restore_gate(gate.clone(), &mut view, &theme);
            let mut pending = None;
            assert!(enqueue_pending_gate_send(
                &mut pending,
                &gate,
                reducer.pending_gate_generation(),
                action,
                true,
                |method, actual| {
                    assert_eq!(
                        method,
                        if gate.kind == GateKind::Approval {
                            "approve"
                        } else {
                            "answer"
                        }
                    );
                    assert_eq!(actual, payload);
                    Ok(json!(42))
                },
            )
            .unwrap());
            assert_eq!(reducer.pending_gate.as_ref(), Some(&gate));
            assert!(view.entries[0]
                .status
                .as_deref()
                .unwrap()
                .starts_with("waiting for"));
            let original_text = view.entries[0].raw_text.clone();
            let notice = acknowledge_pending_gate_send(
                &mut pending,
                &mut reducer,
                &mut view,
                &theme,
                &response("req_id", json!(42), result),
            )
            .unwrap();
            assert_eq!(notice, "gate response acknowledged");
            assert!(pending.is_none());
            assert!(reducer.pending_gate.is_none());
            assert_eq!(view.entries.len(), 1);
            // An ask records the decision word as the status and keeps the
            // answer as a body fact; approvals keep their daemon decision.
            if gate.kind == GateKind::Ask {
                assert_eq!(view.entries[0].status.as_deref(), Some("answered"));
                assert!(
                    view.entries[0]
                        .raw_text
                        .starts_with(&format!("{original_text}\n\nanswer: {status}")),
                    "answer fact missing: {}",
                    view.entries[0].raw_text
                );
            } else {
                assert_eq!(view.entries[0].raw_text, original_text);
                assert_eq!(view.entries[0].status.as_deref(), Some(status));
            }
        }
    }

    #[test]
    fn rust_accepted_ack_keeps_exact_answer_and_gate_id() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let gate = gate(GateKind::Ask, "opaque gate / 17");
        reducer.restore_gate(gate.clone(), &mut view, &theme);
        let mut pending = None;
        enqueue_pending_gate_send(
            &mut pending,
            &gate,
            reducer.pending_gate_generation(),
            GateAction::Answer {
                index: 0,
                text: "keep exact answer 🦀".into(),
            },
            false,
            |method, payload| {
                assert_eq!(method, "answer");
                assert_eq!(
                    payload,
                    json!({"ask_id": "opaque gate / 17", "answer": "keep exact answer 🦀"})
                );
                Ok(json!("delivery"))
            },
        )
        .unwrap();
        acknowledge_pending_gate_send(
            &mut pending,
            &mut reducer,
            &mut view,
            &theme,
            &response("id", json!("delivery"), json!({"accepted": true})),
        )
        .unwrap();
        assert!(reducer.pending_gate.is_none());
        // The decision word is the status; the exact answer rides the body.
        assert_eq!(view.entries[0].status.as_deref(), Some("answered"));
        assert!(
            view.entries[0]
                .raw_text
                .ends_with("answer: keep exact answer 🦀"),
            "{}",
            view.entries[0].raw_text
        );
    }

    #[test]
    fn duplicate_gate_keys_do_not_send_or_replace_original_action() {
        let gate = gate(GateKind::Approval, "17");
        let mut pending = None;
        enqueue_pending_gate_send(&mut pending, &gate, 3, GateAction::Allow, true, |_, _| {
            Ok(json!(42))
        })
        .unwrap();
        for action in [GateAction::AllowFamily, GateAction::Deny] {
            assert!(
                !enqueue_pending_gate_send(&mut pending, &gate, 3, action, true, |_, _| {
                    panic!("duplicate gate key sent a decision")
                })
                .unwrap()
            );
        }
        let sent = pending.unwrap();
        assert_eq!(sent.request_id, json!(42));
        assert_eq!(sent.action, GateAction::Allow);
        assert_eq!(sent.gate, gate);
    }

    #[test]
    fn local_enqueue_failure_does_not_install_delivery_state() {
        let gate = gate(GateKind::Approval, "17");
        let mut pending = None;
        let error =
            enqueue_pending_gate_send(&mut pending, &gate, 1, GateAction::Deny, true, |_, _| {
                Err(io::Error::new(io::ErrorKind::WouldBlock, "outbox full"))
            })
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert!(pending.is_none());
        let mut non_numeric = gate.clone();
        non_numeric.gate_id = "opaque".into();
        non_numeric.kind = GateKind::Ask;
        assert!(enqueue_pending_gate_send(
            &mut pending,
            &non_numeric,
            1,
            GateAction::Dismiss,
            true,
            |_, _| { panic!("invalid Python gate id sent") }
        )
        .is_err());
        assert!(pending.is_none());
    }

    #[test]
    fn gate_response_matches_opaque_request_id_without_coercion_on_either_alias() {
        for request_id in [json!(42), json!("42"), json!({"opaque": [42, "id"]})] {
            for alias in ["req_id", "id"] {
                let theme = Theme::load();
                let mut view = ViewState::new(80, 24);
                let mut reducer = ProjectionReducer::default();
                let gate = gate(GateKind::Approval, "17");
                reducer.restore_gate(gate.clone(), &mut view, &theme);
                let mut pending = None;
                enqueue_pending_gate_send(
                    &mut pending,
                    &gate,
                    reducer.pending_gate_generation(),
                    GateAction::Deny,
                    true,
                    |_, _| Ok(request_id.clone()),
                )
                .unwrap();
                let wrong_id = if request_id == json!("42") {
                    json!(42)
                } else {
                    json!("42")
                };
                assert!(acknowledge_pending_gate_send(
                    &mut pending,
                    &mut reducer,
                    &mut view,
                    &theme,
                    &response(alias, wrong_id, json!({"approved": true})),
                )
                .is_none());
                assert_eq!(pending.as_ref().unwrap().request_id, request_id);
                assert_eq!(reducer.pending_gate.as_ref(), Some(&gate));
                acknowledge_pending_gate_send(
                    &mut pending,
                    &mut reducer,
                    &mut view,
                    &theme,
                    &response(alias, request_id.clone(), json!({"approved": true})),
                )
                .unwrap();
                assert!(pending.is_none());
                assert!(reducer.pending_gate.is_none());
            }
        }
    }

    #[test]
    fn definitive_refusals_keep_gate_open_and_allow_only_deliberate_retry() {
        for result in [
            json!({"approved": false}),
            json!({"accepted": false}),
            json!({"approved": false, "unknown_id": true}),
            json!({"approved": false, "already_answered": true, "result": true}),
            json!({"approved": true, "unknown_id": true}),
        ] {
            let theme = Theme::load();
            let mut view = ViewState::new(80, 24);
            let mut reducer = ProjectionReducer::default();
            let gate = gate(GateKind::Approval, "17");
            reducer.restore_gate(gate.clone(), &mut view, &theme);
            let mut pending = None;
            enqueue_pending_gate_send(
                &mut pending,
                &gate,
                reducer.pending_gate_generation(),
                GateAction::Deny,
                true,
                |_, _| Ok(json!(42)),
            )
            .unwrap();
            let notice = acknowledge_pending_gate_send(
                &mut pending,
                &mut reducer,
                &mut view,
                &theme,
                &response("req_id", json!(42), result),
            )
            .unwrap();
            assert!(notice.contains("refused"));
            assert!(pending.is_none());
            assert_eq!(reducer.pending_gate.as_ref(), Some(&gate));
            assert!(view.entries[0]
                .status
                .as_deref()
                .unwrap()
                .starts_with("waiting for"));
            assert!(enqueue_pending_gate_send(
                &mut pending,
                &gate,
                reducer.pending_gate_generation(),
                GateAction::Allow,
                true,
                |_, _| Ok(json!(43)),
            )
            .unwrap());
        }
    }

    #[test]
    fn rpc_refusal_or_uncertain_ack_does_not_claim_completion() {
        for (response, definitive) in [
            (
                serde_json::from_value(
                    json!({"req_id":42, "error":{"code":"refused","message":"read only"}}),
                )
                .unwrap(),
                true,
            ),
            (response("req_id", json!(42), json!({})), false),
            (
                response("req_id", json!(42), json!({"answered":true})),
                false,
            ),
        ] {
            let theme = Theme::load();
            let mut view = ViewState::new(80, 24);
            let mut reducer = ProjectionReducer::default();
            let gate = gate(GateKind::Approval, "17");
            reducer.restore_gate(gate.clone(), &mut view, &theme);
            let mut pending = None;
            enqueue_pending_gate_send(
                &mut pending,
                &gate,
                reducer.pending_gate_generation(),
                GateAction::Deny,
                true,
                |_, _| Ok(json!(42)),
            )
            .unwrap();
            let notice = acknowledge_pending_gate_send(
                &mut pending,
                &mut reducer,
                &mut view,
                &theme,
                &response,
            )
            .unwrap();
            assert!(notice.contains(if definitive { "refused" } else { "uncertain" }));
            assert_eq!(pending.is_none(), definitive);
            assert_eq!(reducer.pending_gate.as_ref(), Some(&gate));
        }
    }

    #[test]
    fn live_gate_completion_then_ack_is_idempotent() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let gate = gate(GateKind::Ask, "17");
        reducer.restore_gate(gate.clone(), &mut view, &theme);
        let mut pending = None;
        enqueue_pending_gate_send(
            &mut pending,
            &gate,
            reducer.pending_gate_generation(),
            GateAction::Dismiss,
            true,
            |_, _| Ok(json!(42)),
        )
        .unwrap();
        reducer.reduce(
            &WireEvent::live(
                "session",
                2,
                "ask_response",
                json!({"id":17, "answer":"daemon answer"}),
            ),
            &mut view,
            &theme,
        );
        acknowledge_pending_gate_send(
            &mut pending,
            &mut reducer,
            &mut view,
            &theme,
            &response("req_id", json!(42), json!({"answered": true})),
        )
        .unwrap();
        assert!(pending.is_none());
        assert!(reducer.pending_gate.is_none());
        assert_eq!(view.entries.len(), 1);
        // The live ask_response already recorded the decision word and the
        // answer fact; the ack is idempotent and changes nothing.
        assert_eq!(view.entries[0].status.as_deref(), Some("answered"));
        assert!(view.entries[0].raw_text.ends_with("answer: daemon answer"));
    }

    #[test]
    fn old_ack_cannot_complete_newer_gate_with_same_or_different_kind_and_id() {
        for (kind, id, changed_text) in [
            (GateKind::Approval, "17", true),
            (GateKind::Ask, "17", false),
            (GateKind::Approval, "18", false),
            (GateKind::Ask, "18", false),
        ] {
            for accepted in [false, true] {
                let theme = Theme::load();
                let mut view = ViewState::new(80, 24);
                let mut reducer = ProjectionReducer::default();
                let old_gate = gate(GateKind::Approval, "17");
                reducer.restore_gate(old_gate.clone(), &mut view, &theme);
                let mut pending = None;
                enqueue_pending_gate_send(
                    &mut pending,
                    &old_gate,
                    reducer.pending_gate_generation(),
                    GateAction::Deny,
                    true,
                    |_, _| Ok(json!(42)),
                )
                .unwrap();
                let mut new_gate = gate(kind.clone(), id);
                if changed_text {
                    new_gate.description = "new decision on reused id".into();
                }
                reducer.restore_gate(new_gate.clone(), &mut view, &theme);
                let original_entries = view.entries.clone();
                acknowledge_pending_gate_send(
                    &mut pending,
                    &mut reducer,
                    &mut view,
                    &theme,
                    &response("req_id", json!(42), json!({"approved": accepted})),
                )
                .unwrap();
                assert!(pending.is_none());
                assert_eq!(reducer.pending_gate.as_ref(), Some(&new_gate));
                assert_eq!(view.entries.len(), original_entries.len());
                for (current, original) in view.entries.iter().zip(&original_entries) {
                    assert_eq!(current.id, original.id);
                    assert_eq!(current.raw_text, original.raw_text);
                    assert_eq!(current.status, original.status);
                }
            }
        }
    }

    #[test]
    fn disconnect_drops_only_delivery_state_and_never_resends_or_clears_gate() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let gate = gate(GateKind::Approval, "17");
        reducer.restore_gate(gate.clone(), &mut view, &theme);
        let mut pending = None;
        enqueue_pending_gate_send(
            &mut pending,
            &gate,
            reducer.pending_gate_generation(),
            GateAction::Deny,
            true,
            |_, _| Ok(json!(42)),
        )
        .unwrap();
        assert!(pending.take().is_some());
        assert!(acknowledge_pending_gate_send(
            &mut pending,
            &mut reducer,
            &mut view,
            &theme,
            &response("req_id", json!(42), json!({"approved": true})),
        )
        .is_none());
        assert_eq!(reducer.pending_gate.as_ref(), Some(&gate));
        reducer
            .apply_attach_result(&json!({"pending_gates":[]}), &mut view, &theme)
            .unwrap();
        assert!(reducer.pending_gate.is_none());
        assert_eq!(
            view.entries[0].status.as_deref(),
            Some("no longer pending · outcome unknown")
        );
    }
}

#[cfg(test)]
mod composer_model_ack_tests {
    use super::acknowledge_pending_model_request;
    use crate::state::{ComposerEffectsPosture, ComposerEffort};
    use crate::{ProjectionReducer, Theme, ViewState};
    use kepik_types::{RpcRequest, RpcResponse, WireEvent};
    use serde_json::{json, Value};

    #[test]
    fn composer_requires_a_confirmed_model_and_does_not_roll_back_on_late_ack() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer
            .apply_attach_result(&json!({"model":"a"}), &mut view, &theme)
            .unwrap();
        let request = RpcRequest::new(5, "model", json!({"model":"b"}));
        let composer = json!({"model":"b","model_revision":4,"effects_posture":"staged",
                              "planned_effort":"medium"});
        let mut pending = Some(json!({"id":5, "model":"b"}));
        let wrong_id = RpcRequest::new(6, "model", json!({"model":"b"}));
        let wrong_response = RpcResponse::ok(
            &wrong_id,
            json!({"model":"b", "accepted":true, "composer":composer}),
        );
        assert!(acknowledge_pending_model_request(
            &mut pending,
            &mut reducer,
            &mut view,
            &wrong_response,
        )
        .is_none());
        assert_eq!(view.model.as_deref(), Some("a"));
        assert_eq!(view.composer_metadata(), None);

        let rejected = RpcResponse::ok(
            &request,
            json!({"model":"b", "accepted":false, "composer":composer}),
        );
        assert!(acknowledge_pending_model_request(
            &mut pending,
            &mut reducer,
            &mut view,
            &rejected,
        )
        .is_some());
        assert!(pending.is_none());
        assert_eq!(view.model.as_deref(), Some("a"));
        assert_eq!(view.composer_metadata(), None);

        let accepted = RpcResponse::ok(
            &request,
            json!({"model":"b", "accepted":true, "composer":composer}),
        );
        pending = Some(json!({"id":5, "model":"b"}));
        assert!(acknowledge_pending_model_request(
            &mut pending,
            &mut reducer,
            &mut view,
            &accepted,
        )
        .is_some());
        assert_eq!(view.model.as_deref(), Some("b"));
        assert_eq!(
            view.composer_metadata().unwrap().planned_effort,
            Some(ComposerEffort::Medium)
        );

        reducer.reduce(
            &WireEvent::live(
                "session",
                2,
                "meta",
                json!({"model":"a", "context_boundary_n":8, "composer":{
                    "model":"a", "model_revision":8, "effects_posture":"off"
                }}),
            ),
            &mut view,
            &theme,
        );
        for payload in [
            composer,
            Value::Null,
            json!({"model":"wrong","model_revision":9}),
        ] {
            pending = Some(json!({"id":5, "model":"b"}));
            let late = RpcResponse::ok(
                &request,
                json!({"model":"b", "accepted":true, "composer":payload}),
            );
            assert!(acknowledge_pending_model_request(
                &mut pending,
                &mut reducer,
                &mut view,
                &late
            )
            .is_some());
            assert_eq!(view.model.as_deref(), Some("a"));
            let current = view.composer_metadata().unwrap();
            assert_eq!(current.model_revision, 8);
            assert_eq!(current.effects_posture, ComposerEffectsPosture::Off);
            assert_eq!(current.planned_effort, None);
        }
    }

    #[test]
    fn legacy_confirmed_ack_still_updates_the_model_without_composer_facts() {
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let mut pending = Some(json!({"id":4, "model":"legacy"}));
        let request = RpcRequest::new(4, "model", json!({}));
        let response = RpcResponse::ok(&request, json!({"model":"legacy"}));
        assert!(acknowledge_pending_model_request(
            &mut pending,
            &mut reducer,
            &mut view,
            &response
        )
        .is_some());
        assert_eq!(view.model.as_deref(), Some("legacy"));
        assert_eq!(view.composer_metadata(), None);
    }
}

#[cfg(test)]
mod pending_send_tests {
    use super::{acknowledge_pending_send, enqueue_pending_send, FindInput};
    use crate::{ComposerDraft, GenerationState, ProjectionReducer, Theme, ViewState};
    use kepik_types::{RpcRequest, RpcResponse, WireEvent};
    use serde_json::json;
    use std::io;

    #[test]
    fn missing_or_negative_acceptance_retains_the_draft() {
        for result in [
            json!({}),
            json!({"accepted": false}),
            json!({"delivery": "indeterminate"}),
            json!({"started": false}),
            json!({"queued": false}),
            serde_json::Value::Null,
        ] {
            let mut draft = ComposerDraft::from("unconfirmed prompt 🦀");
            draft.move_left();
            let original = draft.clone();
            let mut pending = None;
            enqueue_pending_send(&mut pending, &draft, |_| Ok(json!(7))).unwrap();
            let response = RpcResponse::ok(&RpcRequest::new(7, "chat", json!({})), result);
            assert!(acknowledge_pending_send(
                &mut pending,
                &mut draft,
                &response
            ));
            assert!(pending.is_none());
            assert_eq!(draft, original);
        }
        for result in [
            json!({"accepted": true}),
            json!({"started": true}),
            json!({"queued": true}),
        ] {
            let mut draft = ComposerDraft::from("confirmed prompt");
            let mut pending = None;
            enqueue_pending_send(&mut pending, &draft, |_| Ok(json!(7))).unwrap();
            let response = RpcResponse::ok(&RpcRequest::new(7, "chat", json!({})), result);
            assert!(acknowledge_pending_send(
                &mut pending,
                &mut draft,
                &response
            ));
            assert!(draft.is_empty());
        }
    }

    #[test]
    fn enqueue_failure_preserves_exact_draft_cursor_and_generation() {
        for kind in [io::ErrorKind::WouldBlock, io::ErrorKind::NotConnected] {
            let mut draft = ComposerDraft::from("first line\na\u{301}👩\u{200d}💻 end");
            draft.move_left();
            draft.move_left();
            let original = draft.clone();
            let mut pending = None;
            let view = ViewState::new(80, 24);
            let error = enqueue_pending_send(&mut pending, &draft, |text| {
                assert_eq!(text, original.as_str());
                Err(io::Error::new(kind, "not enqueued"))
            })
            .unwrap_err();
            assert_eq!(error.kind(), kind);
            assert_eq!(draft, original);
            assert!(pending.is_none());
            assert_eq!(view.generation, GenerationState::Idle);
        }
    }

    #[test]
    fn success_keeps_draft_until_ack_and_clears_only_the_same_source() {
        let mut draft = ComposerDraft::from("exact\nprompt 🦀");
        draft.move_left();
        let original = draft.clone();
        let mut pending = None;
        let view = ViewState::new(80, 24);
        assert!(enqueue_pending_send(&mut pending, &draft, |text| {
            assert_eq!(text, original.as_str());
            Ok(json!(7))
        })
        .unwrap());
        assert_eq!(draft, original);
        assert_eq!(pending.as_ref().unwrap().draft, original);
        assert_eq!(view.generation, GenerationState::Idle);
        // Cursor movement alone does not change the sent source.
        draft.move_home();
        let response = RpcResponse::ok(
            &RpcRequest::new(7, "chat", json!({})),
            json!({"accepted": true}),
        );
        assert!(acknowledge_pending_send(
            &mut pending,
            &mut draft,
            &response
        ));
        assert!(pending.is_none());
        assert_eq!(draft, ComposerDraft::new());
    }

    #[test]
    fn success_does_not_erase_a_newly_edited_draft_or_its_cursor() {
        let mut draft = ComposerDraft::from("sent prompt");
        let mut pending = None;
        enqueue_pending_send(&mut pending, &draft, |_| Ok(json!(7))).unwrap();
        draft.move_home();
        draft.insert_str("new ");
        let edited = draft.clone();
        let response = RpcResponse::ok(
            &RpcRequest::new(7, "chat", json!({})),
            json!({"accepted": true}),
        );
        assert!(acknowledge_pending_send(
            &mut pending,
            &mut draft,
            &response
        ));
        assert!(pending.is_none());
        assert_eq!(draft, edited);
    }

    #[test]
    fn refusal_preserves_current_draft_and_cursor_even_after_editing() {
        for edit in [false, true] {
            let mut draft = ComposerDraft::from("first\nsecond 🦀");
            draft.move_left();
            let mut pending = None;
            enqueue_pending_send(&mut pending, &draft, |_| Ok(json!(7))).unwrap();
            if edit {
                draft.insert_str("more ");
            }
            let current = draft.clone();
            let response = RpcResponse::failure(
                &RpcRequest::new(7, "chat", json!({})),
                "refused",
                "session is read-only",
            );
            assert!(acknowledge_pending_send(
                &mut pending,
                &mut draft,
                &response
            ));
            assert!(pending.is_none());
            assert_eq!(draft, current);
        }
    }

    #[test]
    fn duplicate_enter_does_not_send_or_replace_the_pending_request() {
        let mut draft = ComposerDraft::from("first");
        let mut pending = None;
        enqueue_pending_send(&mut pending, &draft, |_| Ok(json!(7))).unwrap();
        draft.insert_str(" edited");
        draft.move_left();
        let current = draft.clone();
        let mut view = ViewState::new(80, 24);
        view.set_generation(GenerationState::Generating);
        assert!(!enqueue_pending_send(&mut pending, &draft, |_| {
            panic!("duplicate Enter sent a second request")
        })
        .unwrap());
        let sent = pending.as_ref().unwrap();
        assert_eq!(sent.request_id, json!(7));
        assert_eq!(sent.draft.as_str(), "first");
        assert_eq!(draft, current);
        assert_eq!(view.generation, GenerationState::Generating);
    }

    #[test]
    fn opaque_response_ids_match_either_alias_without_string_coercion() {
        for request_id in [json!(7), json!("7"), json!({"opaque": [7, "id"]})] {
            for alias in ["req_id", "id"] {
                let mut draft = ComposerDraft::from("prompt");
                let mut pending = None;
                enqueue_pending_send(&mut pending, &draft, |_| Ok(request_id.clone())).unwrap();
                let original = draft.clone();
                let wrong_id = if request_id == json!("7") {
                    json!(7)
                } else {
                    json!("7")
                };
                let mut response: RpcResponse = serde_json::from_value(json!({
                    alias: wrong_id,
                    "result": {"accepted": true}
                }))
                .unwrap();
                assert!(!acknowledge_pending_send(
                    &mut pending,
                    &mut draft,
                    &response
                ));
                assert_eq!(draft, original);
                assert_eq!(pending.as_ref().unwrap().request_id, request_id);
                if alias == "req_id" {
                    response.req_id = Some(request_id.clone());
                } else {
                    response.id = Some(request_id.clone());
                }
                assert!(acknowledge_pending_send(
                    &mut pending,
                    &mut draft,
                    &response
                ));
                assert!(pending.is_none());
                assert!(draft.is_empty());
            }
        }
    }

    #[test]
    fn send_and_ack_preserve_idle_suspended_and_error_turn_states() {
        for generation in [
            GenerationState::Idle,
            GenerationState::Suspended,
            GenerationState::Error,
        ] {
            for refused in [false, true] {
                let mut view = ViewState::new(80, 24);
                view.set_generation(generation);
                let mut draft = ComposerDraft::from("prompt");
                let mut pending = None;
                enqueue_pending_send(&mut pending, &draft, |_| Ok(json!(7))).unwrap();
                assert_eq!(view.generation, generation);
                let request = RpcRequest::new(7, "chat", json!({}));
                let response = if refused {
                    RpcResponse::failure(&request, "refused", "not sent")
                } else {
                    RpcResponse::ok(&request, json!({"accepted": true}))
                };
                assert!(acknowledge_pending_send(
                    &mut pending,
                    &mut draft,
                    &response
                ));
                assert_eq!(view.generation, generation);
            }
        }
    }

    #[test]
    fn queue_enqueue_and_late_ack_do_not_regress_live_generation() {
        let theme = Theme::load();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        reducer.reduce(
            &WireEvent::new("session", 1, "turn_start", json!({})),
            &mut view,
            &theme,
        );
        reducer.reduce(
            &WireEvent::new("session", 2, "text", json!({"text": "answer"})),
            &mut view,
            &theme,
        );
        assert_eq!(view.generation, GenerationState::Generating);
        let mut draft = ComposerDraft::from("queued prompt");
        let mut pending = None;
        enqueue_pending_send(&mut pending, &draft, |_| Ok(json!(7))).unwrap();
        assert_eq!(view.generation, GenerationState::Generating);
        let response = RpcResponse::ok(
            &RpcRequest::new(7, "queue", json!({})),
            json!({"accepted": true}),
        );
        assert!(acknowledge_pending_send(
            &mut pending,
            &mut draft,
            &response
        ));
        assert_eq!(view.generation, GenerationState::Generating);

        draft.insert_str("another prompt");
        enqueue_pending_send(&mut pending, &draft, |_| Ok(json!(8))).unwrap();
        reducer.reduce(
            &WireEvent::new("session", 3, "turn_end", json!({})),
            &mut view,
            &theme,
        );
        assert_eq!(view.generation, GenerationState::Idle);
        let response = RpcResponse::ok(
            &RpcRequest::new(8, "queue", json!({})),
            json!({"accepted": true}),
        );
        assert!(acknowledge_pending_send(
            &mut pending,
            &mut draft,
            &response
        ));
        assert_eq!(view.generation, GenerationState::Idle);
    }

    #[test]
    fn reconnect_drops_pending_identity_without_clearing_or_resending_the_draft() {
        let mut draft = ComposerDraft::from("uncertain delivery 🦀");
        draft.move_left();
        let original = draft.clone();
        let mut pending = None;
        enqueue_pending_send(&mut pending, &draft, |_| Ok(json!(7))).unwrap();
        let uncertain = pending.take();
        assert!(uncertain.is_some());
        assert_eq!(draft, original);
        let response = RpcResponse::ok(
            &RpcRequest::new(7, "chat", json!({})),
            json!({"accepted": true}),
        );
        assert!(!acknowledge_pending_send(
            &mut pending,
            &mut draft,
            &response
        ));
        assert_eq!(draft, original);
    }

    #[test]
    fn ack_during_find_clears_only_the_saved_composer_not_the_query() {
        let mut draft = ComposerDraft::from("sent prompt");
        let mut pending = None;
        enqueue_pending_send(&mut pending, &draft, |_| Ok(json!(7))).unwrap();
        let mut find = FindInput::default();
        find.begin(&mut draft, "query");
        draft.move_left();
        let query = draft.clone();
        let response = RpcResponse::ok(
            &RpcRequest::new(7, "chat", json!({})),
            json!({"accepted": true}),
        );
        assert!(acknowledge_pending_send(
            &mut pending,
            find.saved_draft.as_mut().unwrap_or(&mut draft),
            &response,
        ));
        assert_eq!(draft, query);
        find.finish(&mut draft);
        assert_eq!(draft, ComposerDraft::new());
    }
}

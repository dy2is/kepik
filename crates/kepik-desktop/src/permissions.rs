//! Per-conversation permission choices and their daemon acknowledgements.

use super::*;
use crate::design::icons as ic;
use serde::{Deserialize, Serialize};

mod selector;
pub(super) use selector::dismiss_selector;

/// The 3-mode permission posture for a chat or global default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PermissionMode {
    /// Ask before writing or editing project files.
    Ask,
    /// Workspace-confined writes/edits and sandboxed commands run automatically.
    #[default]
    Auto,
    /// Local file and network access. Windows commands run under the current account.
    FullAccess,
}

impl PermissionMode {
    pub(crate) const ALL: [Self; 3] = [Self::Ask, Self::Auto, Self::FullAccess];

    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Ask => 0,
            Self::Auto => 1,
            Self::FullAccess => 2,
        }
    }

    pub(crate) const fn wire_name(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Auto => "auto",
            Self::FullAccess => "full_access",
        }
    }

    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ask" => Some(Self::Ask),
            "auto" => Some(Self::Auto),
            "full_access" | "full-access" | "full" => Some(Self::FullAccess),
            _ => None,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Ask => tr("Ask"),
            Self::Auto => tr("Auto"),
            Self::FullAccess => tr("Full access"),
        }
    }

    pub(crate) fn short_label(self) -> &'static str {
        match self {
            Self::Ask => tr("Ask"),
            Self::Auto => tr("Auto"),
            Self::FullAccess => tr("Full"),
        }
    }

    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::Ask => tr("Ask before changing project files. Commands are off."),
            Self::Auto => {
                tr("Allow project edits and sandboxed commands. Some actions still need approval.")
            }
            Self::FullAccess => tr(full_access_description(cfg!(windows))),
        }
    }

    pub(crate) const fn icon(self) -> &'static str {
        match self {
            Self::Ask => ic::QUESTION,
            Self::Auto => ic::CHECK_CIRCLE,
            Self::FullAccess => ic::TERMINAL,
        }
    }
}

const KEPT_ACCESS: &str =
    "Could not confirm the new defaults. This chat keeps the access you chose.";
pub(super) const ADMIN_KEPT_ACCESS: &str =
    "Could not confirm the new defaults. This chat still has Admin access.";

fn full_access_description(windows: bool) -> &'static str {
    if windows {
        "Commands run directly on Windows with your account’s current permissions. They can use the network and read or change private files outside the project. Kepik grants no administrator rights. Its file tools still restrict access to its internal data. High-risk actions still require approval."
    } else {
        "Kepik’s file tools can change private files outside the project. They still restrict access to Kepik’s internal data. Commands stay in the project sandbox with network access. High-risk actions still require approval."
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingPermission {
    pub(crate) id: u64,
    previous: PermissionMode,
    was_override: bool,
    draft: Option<Value>,
}

/// Per-conversation permission state synchronized with the daemon.
#[derive(Debug, Default, Clone)]
pub struct SessionPermissions {
    pub pending: Option<PendingPermission>,
    pub mode: PermissionMode,
    pub is_override: bool,
    #[allow(dead_code)]
    pub allowlist: Vec<String>,
    #[allow(dead_code)]
    pub session_id: String,
    pub error: String,
    /// The error comes from this chat's own request. Only a new choice or a
    /// fresh snapshot settles it, never a reply about the defaults.
    pub choice_failed: bool,
}

impl SessionPermissions {
    pub(super) fn submitting_draft(&self) -> bool {
        self.pending.as_ref().is_some_and(|p| p.draft.is_some())
    }

    pub fn with_default(default_mode: PermissionMode) -> Self {
        Self {
            mode: default_mode,
            ..Self::default()
        }
    }

    pub fn from_snapshot(v: &Value, default_mode: PermissionMode) -> Self {
        let mode = v["mode"]
            .as_str()
            .and_then(PermissionMode::parse)
            .unwrap_or(default_mode);
        let is_override = v["override"]
            .as_str()
            .is_some_and(|raw| raw != "default" && !raw.is_empty());
        let allowlist = v["allowlist"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        Self {
            pending: None,
            mode,
            is_override,
            allowlist,
            session_id: v["session_id"].as_str().unwrap_or_default().to_owned(),
            error: String::new(),
            choice_failed: false,
        }
    }
}

impl Desktop {
    /// Only a local selection on an unsent draft can cross a reconnect or a
    /// folder change. An attached session always needs its own fresh snapshot.
    pub(super) fn reset_permissions(&mut self, carry_draft: bool) {
        let carry = carry_draft
            && self.session.is_empty()
            && self.permissions.session_id.is_empty()
            && self.permissions.pending.is_none()
            && self.permissions.is_override;
        self.permissions = if carry {
            SessionPermissions {
                mode: self.permissions.mode,
                is_override: true,
                ..Default::default()
            }
        } else {
            SessionPermissions::with_default(self.prefs.permission_mode)
        };
    }

    fn permission_failure(&mut self, reason: String) {
        self.permissions.error = reason;
        self.error =
            tr("Kepik could not confirm this access mode. Check permissions before sending.")
                .into();
    }

    pub(super) fn clear_permission_failure(&mut self) {
        self.permissions.error.clear();
        self.permissions.choice_failed = false;
        if self.error
            == tr("Kepik could not confirm this access mode. Check permissions before sending.")
            || (!self.permissions.is_override && self.error == tr(KEPT_ACCESS))
            || (!self.elevation.paired() && self.error == tr(ADMIN_KEPT_ACCESS))
        {
            self.error.clear();
        }
    }

    pub(super) fn kept_access_notice(&self) -> &'static str {
        if self.elevation.paired() {
            tr(ADMIN_KEPT_ACCESS)
        } else {
            tr(KEPT_ACCESS)
        }
    }

    /// The daemon refused the saved default. Only a global acknowledgement
    /// settles this. An administrator chat has its own verified grant.
    pub(super) fn default_access_refused(&self) -> bool {
        self.online && self.sync_permissions_on_ready && !self.elevation.paired()
    }

    /// Without a choice of its own, a chat or draft could still run with the
    /// daemon's previous default. Changing drafts does not settle that. An
    /// explicit mode has its own acknowledgement before anything is sent.
    pub(super) fn default_access_unconfirmed(&self) -> bool {
        self.default_access_refused() && !self.permissions.is_override
    }

    fn global_permission_failure(&mut self, reason: String) {
        self.sync_permissions_on_ready = true;
        if self.permissions.choice_failed {
            // A late global reply must not hide a failed chat request.
            self.permission_failure(self.permissions.error.clone());
        } else if self.elevation.paired() || self.permissions.is_override {
            // An Admin grant is still verified. Reconcile the saved defaults
            // with the next standard connection, leaving this draft usable.
            self.announce_kept_access();
        } else {
            self.permission_failure(reason);
        }
    }

    /// Report the refused default once this chat's own access is settled. A
    /// pending choice is not confirmed yet and announces this when it is.
    fn announce_kept_access(&mut self) {
        let settled = self.permissions.is_override && self.permissions.pending.is_none();
        if self.sync_permissions_on_ready
            && self.global_permissions_pending.is_none()
            && (self.elevation.paired() || settled)
        {
            self.error = self.kept_access_notice().into();
        }
    }

    /// Whether the banner still reports the refused default.
    pub(super) fn refused_default_shown(&self) -> bool {
        self.sync_permissions_on_ready
            && [
                KEPT_ACCESS,
                ADMIN_KEPT_ACCESS,
                "Kepik could not confirm this access mode. Check permissions before sending.",
            ]
            .iter()
            .any(|notice| self.error == tr(notice))
    }

    /// Loading a chat replaces the banner. Keep an unread refusal visible
    /// when the loaded chat has its own access.
    pub(super) fn restore_refused_default(&mut self) {
        if self.error.is_empty() {
            self.announce_kept_access();
        }
    }

    pub(crate) fn sync_global_permissions(&mut self) {
        if !self.online || self.global_permissions_pending.is_some() {
            return;
        }
        self.global_permissions_pending = self.request(
            "permissions",
            json!({
                "scope": "global",
                "mode": self.prefs.permission_mode.wire_name(),
                "allow_network_in_auto": self.prefs.allow_network_in_auto,
                "allow_read_outside_project": self.prefs.allow_read_outside_project,
            }),
        );
        if self.global_permissions_pending.is_none() {
            self.global_permission_failure(self.error.clone());
        }
    }

    /// A blank draft has no session ID yet. Carry its choice to the new
    /// conversation only, without changing the defaults used by other chats.
    pub(crate) fn set_session_permission_mode(&mut self, mode: PermissionMode) {
        self.request_session_mode(mode, false);
    }

    /// Permission handoffs can take several frames. Bind a deferred send to
    /// the exact session, prompt and ordered files the user chose to send.
    pub(super) fn permission_draft(&self) -> Value {
        let mut draft = json!({"text":self.draft,"session":self.session});
        self.include_attachments(&mut draft);
        draft
    }

    pub(super) fn submit_permission_draft(&mut self, sent: Value) {
        if self.permission_draft() == sent && !self.conversation.busy() && self.ready_to_send() {
            self.submit();
        } else {
            self.error =
                tr("The conversation changed. Review your draft before sending it again.").into();
            self.focus = true;
        }
    }

    pub(super) fn request_session_mode(&mut self, mode: PermissionMode, submit: bool) {
        if !self.online
            || self.permissions.pending.is_some()
            || self.global_permissions_pending.is_some()
        {
            return;
        }
        if self.session.is_empty() {
            // After a failed global sync even a choice matching the saved
            // preference needs an explicit acknowledgement before first send.
            self.permissions.is_override = mode != self.prefs.permission_mode
                || !self.permissions.error.is_empty()
                || self.default_access_refused();
            self.clear_permission_failure();
        } else {
            let Some(id) = self.request(
                "set_session_permissions",
                json!({
                    "session_id": self.session,
                    "mode": mode.wire_name(),
                }),
            ) else {
                self.permission_failure(self.error.clone());
                self.permissions.choice_failed = true;
                return;
            };
            self.permissions.pending = Some(PendingPermission {
                id,
                previous: self.permissions.mode,
                was_override: self.permissions.is_override,
                draft: submit.then(|| self.permission_draft()),
            });
            self.permissions.is_override = true;
            if self.error == tr(KEPT_ACCESS) {
                // That notice described the previous choice.
                self.error.clear();
            }
        }
        self.permissions.mode = mode;
    }

    pub(crate) fn permissions_reply(&mut self, id: u64, result: Result<Value, String>) {
        if let Some(change) = self.permissions.pending.take_if(|change| change.id == id) {
            let expected = self.permissions.mode.wire_name();
            if let Ok(v) = &result {
                if v["session_id"] == self.session
                    && v["mode"] == expected
                    && v["override"] == expected
                {
                    self.permissions =
                        SessionPermissions::from_snapshot(v, self.prefs.permission_mode);
                    self.clear_permission_failure();
                    self.announce_kept_access();
                    if let Some(draft) = change.draft {
                        self.submit_permission_draft(draft);
                    }
                    return;
                }
            }
            self.permissions.mode = change.previous;
            self.permissions.is_override = change.was_override;
            self.permission_failure(
                result
                    .err()
                    .unwrap_or_else(|| tr("Command access is unconfirmed.").into()),
            );
            self.permissions.choice_failed = true;
            return;
        }
        if self.global_permissions_pending == Some(id) {
            self.global_permissions_pending = None;
            match result {
                Ok(v)
                    if v["scope"] == "global"
                        && v["mode"] == self.prefs.permission_mode.wire_name() =>
                {
                    self.sync_permissions_on_ready = false;
                    if self.error == tr(KEPT_ACCESS) || self.error == tr(ADMIN_KEPT_ACCESS) {
                        self.error.clear();
                    }
                    if self.permissions.pending.is_none() {
                        if !self.permissions.choice_failed {
                            self.clear_permission_failure();
                        }
                        if !self.permissions.is_override && !self.elevation.paired() {
                            self.permissions.mode = self.prefs.permission_mode;
                        }
                    }
                    self.capabilities_report = None;
                    if self.scope.expected.is_some() {
                        self.scope.refresh_after_attach = true;
                    } else {
                        self.request("capabilities", json!({}));
                    }
                }
                Ok(_) => {
                    self.global_permission_failure(tr("Command access is unconfirmed.").into())
                }
                Err(msg) => self.global_permission_failure(msg),
            }
        }
    }

    /// Only the settled permission mode of the attached session can justify a
    /// broader choice. A pending preference change is not an active grant.
    pub(crate) fn approval_mode(&self) -> Option<PermissionMode> {
        (self.online
            && !self.session.is_empty()
            && self.permissions.session_id == self.session
            && self.permissions.pending.is_none()
            && self.permissions.error.is_empty()
            && self.global_permissions_pending.is_none())
        .then_some(self.permissions.mode)
    }

    fn can_extend_approval(&self, gate_id: &str) -> bool {
        matches!(
            self.approval_mode(),
            Some(PermissionMode::Auto | PermissionMode::Ask)
        ) && self
            .conversation
            .can_extend_approval(&self.session, gate_id)
    }

    pub(crate) fn respond_approval(&mut self, gate_id: &str, decision: &str) {
        if !self.online || gate_id.is_empty() {
            return;
        }
        if decision == "allow_similar" && !self.can_extend_approval(gate_id) {
            return;
        }
        let _ = self.request(
            "approve",
            json!({
                "gate_id": gate_id,
                "decision": decision,
            }),
        );
    }

    /// Answer an ask gate. The daemon uses the answer string as the question's
    /// result; an empty answer would resolve nothing, so it never leaves here.
    pub(crate) fn respond_answer(&mut self, gate_id: &str, answer: &str) {
        if !self.online || gate_id.is_empty() || answer.trim().is_empty() {
            return;
        }
        let _ = self.request(
            "answer",
            json!({
                "gate_id": gate_id,
                "answer": answer,
            }),
        );
    }

    /// Dismiss an ask gate without supplying an answer.
    pub(crate) fn dismiss_ask(&mut self, gate_id: &str) {
        if !self.online || gate_id.is_empty() {
            return;
        }
        let _ = self.request(
            "answer",
            json!({
                "gate_id": gate_id,
                "decision": "deny",
            }),
        );
    }

    pub(crate) fn switch_full_access_and_approve(&mut self, gate_id: &str) {
        if !self.can_extend_approval(gate_id) {
            return;
        }
        self.set_session_permission_mode(PermissionMode::FullAccess);
        if self.permissions.pending.is_some() {
            self.respond_approval(gate_id, "allow");
        }
    }
}

/// Interpolate between measured slots, squashing spatial overshoot at the ends.
fn sliding_pill_rect(segments: &[Rect], pos: f32) -> Rect {
    let last = segments.len() - 1;
    let clamped = pos.clamp(0., last as f32);
    let i = clamped as usize;
    let mut pill = segments[i].lerp_towards(&segments[(i + 1).min(last)], clamped.fract());
    let squash = ((pos - clamped).abs() * 4.).min(1.) * (pill.width() * 0.12).min(8.);
    if pos < 0. {
        pill.max.x -= squash;
    } else {
        pill.min.x += squash;
    }
    pill
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::fixture;
    use crate::preferences::AccessLevel;

    #[test]
    fn three_mode_selector_switches_to_full_access_without_double_confirmation() {
        let ctx = egui::Context::default();
        let (bridge, mut peer) = fixture::pair();
        let dir = tempfile::tempdir().unwrap();
        let mut app = Desktop::with_bridge(
            &ctx,
            dir.path().to_path_buf(),
            bridge,
            Preferences::default(),
        );
        app.online = true;
        app.session = "chat-1".into();

        // Default is Auto.
        assert_eq!(app.permissions.mode, PermissionMode::Auto);
        assert!(app.panel.is_none());

        // Single click switches immediately to FullAccess with zero confirmation modal.
        app.set_session_permission_mode(PermissionMode::FullAccess);
        assert_eq!(app.permissions.mode, PermissionMode::FullAccess);
        assert!(app.permissions.is_override);
        assert!(app.panel.is_none());

        let (_, method, params) = peer.next().expect("expected set_session_permissions RPC");
        assert_eq!(method, "set_session_permissions");
        assert_eq!(
            params,
            json!({"session_id": "chat-1", "mode": "full_access"})
        );
    }

    #[test]
    fn three_mode_labels_and_approval_card_copy_are_localized_fr_and_en() {
        // French translations must be distinct and natural.
        for (en, fr) in [
            ("Ask", "Demander"),
            ("Auto", "Auto"),
            ("Full access", "Accès complet"),
            ("Advanced", "Avancé"),
            ("Approval required", "Approbation requise"),
            (
                "Approval required even with Full access",
                "Confirmation requise même en Accès complet",
            ),
            (
                "modifying OS boot, registry, or antivirus security settings",
                "Cette commande peut modifier les paramètres de démarrage, le registre ou l’antivirus.",
            ),
            ("Allow once", "Autoriser une fois"),
            ("Allow for this chat", "Autoriser pour ce chat"),
            (
                "Always allow similar (session)",
                "Autoriser les actions similaires pour cette conversation",
            ),
            ("Switch to Full access", "Passer en Accès complet"),
            ("Deny", "Refuser"),
            ("Kepik needs your input", "Kepik attend votre réponse"),
            ("Type your answer", "Saisissez votre réponse"),
            ("Send", "Envoyer"),
            (
                "Allow network access in Auto mode",
                "Autoriser le réseau en mode Auto",
            ),
            (
                "Allow reading files outside the project",
                "Autoriser la lecture de fichiers hors du projet",
            ),
        ] {
            assert_eq!(crate::preferences::locale::french(en), fr, "for {en:?}");
        }
    }

    #[test]
    fn approval_card_actions_and_scope_pill_wire_to_daemon_rpcs() {
        let ctx = egui::Context::default();
        let (bridge, mut peer) = fixture::pair();
        let dir = tempfile::tempdir().unwrap();
        let mut app = Desktop::with_bridge(
            &ctx,
            dir.path().to_path_buf(),
            bridge,
            Preferences::default(),
        );
        app.online = true;
        app.session = "chat-ssh".into();
        app.permissions.session_id = app.session.clone();

        // Attach a pending gate carrying a normalized scope pill.
        app.conversation.attach(&json!({
            "session": {"session_id": "chat-ssh"},
            "pending_gates": [{
                "gate_id": "g-ssh",
                "kind": "approval",
                "description": "ssh admin@10.42.0.10 uptime",
                "scope_key": "ssh:10.42.0.10",
                "scope_label": "ssh → 10.42.0.10"
            }, {
                "gate_id": "g-once",
                "gate_kind": "approval",
                "description": "Irreversible action (test): example",
                "scope_key": "example",
                "scope_label": "example"
            }]
        }));
        assert!(app.conversation.blocked());

        // A stale event, an already active grant and a pending change cannot
        // turn a single approval into a session permission.
        app.switch_full_access_and_approve("expired");
        app.switch_full_access_and_approve("g-once");
        app.respond_approval("g-once", "allow_similar");
        app.permissions.mode = PermissionMode::FullAccess;
        app.switch_full_access_and_approve("g-ssh");
        app.respond_approval("g-ssh", "allow_similar");
        app.permissions.mode = PermissionMode::Auto;
        app.global_permissions_pending = Some(42);
        app.switch_full_access_and_approve("g-ssh");
        app.global_permissions_pending = None;
        assert!(peer.next().is_none());

        // 1. Allow once
        app.respond_approval("g-ssh", "allow");
        let (_, m1, p1) = peer.next().unwrap();
        assert_eq!(m1, "approve");
        assert_eq!(p1, json!({"gate_id": "g-ssh", "decision": "allow"}));

        // 2. Always allow similar (session)
        app.respond_approval("g-ssh", "allow_similar");
        let (_, m2, p2) = peer.next().unwrap();
        assert_eq!(m2, "approve");
        assert_eq!(p2, json!({"gate_id": "g-ssh", "decision": "allow_similar"}));

        // 3. Switch to Full access + approve in 1 click (zero double-confirmation)
        app.switch_full_access_and_approve("g-ssh");
        assert_eq!(app.permissions.mode, PermissionMode::FullAccess);
        assert!(app.panel.is_none());
        let (_, m3a, p3a) = peer.next().unwrap();
        assert_eq!(m3a, "set_session_permissions");
        assert_eq!(
            p3a,
            json!({"session_id": "chat-ssh", "mode": "full_access"})
        );
        let (_, m3b, p3b) = peer.next().unwrap();
        assert_eq!(m3b, "approve");
        assert_eq!(p3b, json!({"gate_id": "g-ssh", "decision": "allow"}));

        // 4. Deny
        app.respond_approval("g-ssh", "deny");
        let (_, m4, p4) = peer.next().unwrap();
        assert_eq!(m4, "approve");
        assert_eq!(p4, json!({"gate_id": "g-ssh", "decision": "deny"}));
    }

    #[test]
    fn answer_gate_sends_the_exact_answer_rpc_and_refuses_empty_or_offline() {
        let ctx = egui::Context::default();
        let (bridge, mut peer) = fixture::pair();
        let dir = tempfile::tempdir().unwrap();
        let mut app = Desktop::with_bridge(
            &ctx,
            dir.path().to_path_buf(),
            bridge,
            Preferences::default(),
        );
        app.online = true;
        app.session = "chat-ask".into();

        app.respond_answer("g-ask", "raise it to 5");
        let (_, method, params) = peer.next().expect("expected answer RPC");
        assert_eq!(method, "answer");
        assert_eq!(
            params,
            json!({"gate_id": "g-ask", "answer": "raise it to 5"})
        );

        // Whitespace-only and empty identifiers never reach the daemon.
        app.respond_answer("g-ask", "   ");
        app.respond_answer("", "keep 3");
        assert!(peer.next().is_none());

        // Offline state is refused exactly like an approval.
        app.online = false;
        app.respond_answer("g-ask", "keep 3");
        assert!(peer.next().is_none());
    }

    #[test]
    fn dismiss_ask_sends_deny_decision_and_refuses_empty_or_offline() {
        let ctx = egui::Context::default();
        let (bridge, mut peer) = fixture::pair();
        let dir = tempfile::tempdir().unwrap();
        let mut app = Desktop::with_bridge(
            &ctx,
            dir.path().to_path_buf(),
            bridge,
            Preferences::default(),
        );
        app.online = true;
        app.session = "chat-ask".into();

        app.dismiss_ask("g-ask");
        let (_, method, params) = peer.next().expect("expected answer RPC");
        assert_eq!(method, "answer");
        assert_eq!(params, json!({"gate_id": "g-ask", "decision": "deny"}));

        app.dismiss_ask("");
        assert!(peer.next().is_none());

        app.online = false;
        app.dismiss_ask("g-ask");
        assert!(peer.next().is_none());
    }

    #[test]
    fn preferences_set_permission_mode_maps_cleanly_without_extra_opt_in() {
        let mut prefs = Preferences::default();
        assert_eq!(prefs.permission_mode, PermissionMode::Auto);

        prefs.set_permission_mode(PermissionMode::FullAccess);
        assert_eq!(prefs.permission_mode, PermissionMode::FullAccess);
        assert_eq!(prefs.effective_access(), AccessLevel::Machine);
        assert_eq!(prefs.exec_net_full, Some(true));
        assert_eq!(prefs.exec_root_machine, Some(true));

        prefs.set_permission_mode(PermissionMode::Ask);
        assert_eq!(prefs.permission_mode, PermissionMode::Ask);
        assert_eq!(prefs.effective_access(), AccessLevel::Project);
        assert_eq!(prefs.exec_net_full, Some(false));
    }

    #[test]
    fn sliding_pill_interpolates_across_segments_and_stays_inside_track_bounds() {
        let segments = [
            Rect::from_min_size(pos2(10., 4.), vec2(76., 26.)),
            Rect::from_min_size(pos2(88., 4.), vec2(48., 26.)),
            Rect::from_min_size(pos2(138., 4.), vec2(102., 26.)),
        ];
        assert_eq!(sliding_pill_rect(&segments, 0.), segments[0]);
        assert_eq!(sliding_pill_rect(&segments, 1.), segments[1]);
        assert_eq!(sliding_pill_rect(&segments, 2.), segments[2]);

        let mid_01 = sliding_pill_rect(&segments, 0.5);
        assert!(mid_01.left() > segments[0].left() && mid_01.left() < segments[1].left());
        assert!(mid_01.width() > segments[1].width() && mid_01.width() < segments[0].width());

        let mid_12 = sliding_pill_rect(&segments, 1.5);
        assert!(mid_12.left() > segments[1].left() && mid_12.left() < segments[2].left());
        assert!(mid_12.width() > segments[1].width() && mid_12.width() < segments[2].width());

        for over in [-0.15, -0.5, 2.15, 2.5] {
            let pill = sliding_pill_rect(&segments, over);
            assert!(pill.left() >= segments[0].left(), "over={over}: {pill:?}");
            assert!(pill.right() <= segments[2].right(), "over={over}: {pill:?}");
            assert!(pill.width() >= 40., "over={over}: {pill:?}");
        }
    }

    #[test]
    fn full_access_distinguishes_windows_permissions_from_sandbox_access_in_both_languages() {
        let windows = full_access_description(true);
        assert!(windows.contains("directly on Windows"));
        assert!(windows.contains("no administrator rights"));
        let french = crate::preferences::locale::french(windows);
        assert!(french.contains("droits actuels de votre compte"));
        assert!(french.contains("aucun droit administrateur"));
        let admin = crate::elevation::ADMIN_COMMANDS;
        assert!(admin.contains("directly on Windows as administrator"));
        assert!(crate::preferences::locale::french(admin).contains("droits administrateur"));
        let other = full_access_description(false);
        assert!(other.contains("project sandbox"));
        assert!(!other.contains("Windows"));
        assert!(crate::preferences::locale::french(other).contains("bac à sable du projet"));
        for description in [windows, admin, other] {
            assert!(description.contains("private files outside the project"));
            assert!(description.contains("file tools"));
            assert!(description.contains("internal data"));
            let french = crate::preferences::locale::french(description);
            assert!(french.contains("fichiers privés hors du projet"));
            assert!(french.contains("outils de fichiers"));
            assert!(french.contains("données internes"));
        }
        assert_eq!(
            PermissionMode::FullAccess.description(),
            tr(full_access_description(cfg!(windows)))
        );
    }

    fn type_during_permission_change(ctx: &Context, app: &mut Desktop) -> FullOutput {
        let mut render = |events| {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(460., 530.))),
                    events,
                    ..Default::default()
                },
                |ctx| app.paint(ctx),
            )
        };
        // The first frame gives an editable composer focus.
        let _ = render(vec![]);
        render(vec![
            Event::Text(" next".into()),
            Event::Paste(" private".into()),
        ])
    }

    #[test]
    fn blank_composer_pins_only_the_new_chat_before_sending_its_first_draft() {
        for reply in [
            Ok(json!({"session_id":"fresh","mode":"full_access","override":"full_access"})),
            Ok(json!({"session_id":"another","mode":"full_access","override":"full_access"})),
            Ok(json!({"session_id":"fresh","mode":"auto","override":"auto"})),
            Ok(json!({"session_id":"fresh","mode":"full_access","override":"default"})),
            Err("permission request refused".into()),
        ] {
            let ctx = egui::Context::default();
            fonts(&ctx);
            let (bridge, mut peer) = fixture::pair();
            let mut app = Desktop::with_bridge(
                &ctx,
                PathBuf::from("chosen"),
                bridge,
                Preferences::default(),
            );
            app.online = true;
            app.theme.motion = false;
            app.accounts.info = json!({"default_available":true,"default_model":"model"});
            app.draft = "first question".into();
            app.set_session_permission_mode(PermissionMode::FullAccess);
            assert_eq!(app.prefs, Preferences::default());
            assert!(
                peer.next().is_none(),
                "a draft should not change global permissions"
            );
            app.submit();
            let (id, method, _) = peer.next().unwrap();
            assert_eq!(method, "new");
            peer.reply(id, &method, Ok(json!({"session":{"session_id":"fresh"}})));
            app.receive(&ctx);
            let (id, method, _) = peer.next().unwrap();
            assert_eq!(method, "attach");
            peer.reply(id, &method, Ok(json!({
                "attached":true,"running":false,"recovery_required":false,
                "live_tail":[],"replay":[],
                "session":{"session_id":"fresh","model":"model","cwd":"chosen","folderless":false},
                "permissions":{"session_id":"fresh","mode":"auto","override":"default"}
            })));
            app.receive(&ctx);
            assert!(!app.ready_to_send());
            assert!(app.permissions.submitting_draft());
            let _ = type_during_permission_change(&ctx, &mut app);
            assert_eq!(app.draft, "first question");
            app.submit();
            let mut pending = None;
            while let Some((id, method, params)) = peer.next() {
                match method.as_str() {
                    "library" => {}
                    "set_session_permissions" => {
                        assert_eq!(params, json!({"session_id":"fresh","mode":"full_access"}));
                        assert!(pending.replace(id).is_none());
                    }
                    _ => panic!("unexpected RPC before mode acknowledgement: {method}"),
                }
            }
            let confirmed = reply
                .as_ref()
                .is_ok_and(|v| v["session_id"] == "fresh" && v["override"] == "full_access");
            peer.reply(pending.unwrap(), "set_session_permissions", reply);
            app.receive(&ctx);
            if confirmed {
                let (_, method, params) = peer.next().unwrap();
                assert_eq!(method, "chat");
                assert_eq!(
                    params,
                    json!({"session_id":"fresh","text":"first question"})
                );
                assert_eq!(app.permissions.mode, PermissionMode::FullAccess);
            } else {
                assert_eq!(app.permissions.mode, PermissionMode::Auto);
                assert!(!app.permissions.is_override);
                assert!(!app.permissions.error.is_empty());
                assert_eq!(app.draft, "first question");
            }
            assert!(peer.next().is_none());
            assert_eq!(app.prefs, Preferences::default());
        }
    }

    #[test]
    fn permission_handoff_spends_only_the_matching_first_prompt_and_files() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let rel = "attachments-abcdef1234/1/notes.txt";
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "evidence").unwrap();
        let file = attachments::from_imported_path(root, rel.into()).unwrap();
        for case in ["first", "text changed", "file removed", "mode only"] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            fonts(&ctx);
            let (bridge, mut peer) = fixture::pair();
            let mut app =
                Desktop::with_bridge(&ctx, root.to_owned(), bridge, Preferences::default());
            app.online = true;
            app.theme.motion = false;
            app.accept_snapshot(
                &json!({
                    "session":{"session_id":"fresh","model":"model","cwd":root},
                    "permissions":{"session_id":"fresh","mode":"auto","override":"default"},
                    "live_tail":[],"replay":[],"running":false
                }),
                Some(root.to_owned()),
                false,
            );
            app.draft = "first question".into();
            app.attachments.push(file.clone());
            let sending = case != "mode only";
            app.request_session_mode(PermissionMode::Ask, sending);
            let (id, method, _) = peer.next().unwrap();
            assert_eq!(method, "set_session_permissions");
            let reply = json!({"session_id":"fresh","mode":"ask","override":"ask"});
            app.permissions_reply(id + 1, Ok(reply.clone()));
            assert!(app.permissions.pending.is_some());
            assert!(!app.can_add_to_conversation());
            app.import_paths(&ctx, vec![path.clone()]);
            assert!(app.importing.is_none());
            let out = type_during_permission_change(&ctx, &mut app);
            let tree = out.platform_output.accesskit_update.unwrap();
            let remove = format!("{} · notes.txt", tr("Remove attachment"));
            assert_eq!(
                tree.nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some(remove.as_str())),
                !sending
            );
            if sending {
                assert_eq!(app.draft, "first question");
            } else {
                assert!(app.draft.contains("next") && app.draft.contains("private"));
            }
            // A late local change must cancel the deferred send even if
            // it came from somewhere other than a composer interaction.
            match case {
                "text changed" => app.draft.push_str(" private"),
                "file removed" => app.attachments.clear(),
                _ => {}
            }
            let draft = app.draft.clone();
            let files = app.attachments.clone();
            peer.reply(id, &method, Ok(reply));
            app.receive(&ctx);
            assert!(app.permissions.pending.is_none());
            assert_eq!(app.permissions.mode, PermissionMode::Ask);
            if case == "first" {
                let (_, method, params) = peer.next().expect("one first send");
                assert_eq!(method, "chat");
                assert_eq!(params["session_id"], "fresh");
                assert_eq!(params["text"], "first question");
                assert_eq!(params["attachments"], json!([file.to_wire_json()]));
            } else {
                assert_eq!(!app.error.is_empty(), sending);
                assert!(app.ready_to_send());
            }
            assert!(peer.next().is_none());
            assert_eq!(app.draft, draft);
            assert_eq!(app.attachments, files);
        }
    }

    #[test]
    fn set_session_permissions_reply_clears_pending_and_live_frames_apply() {
        let ctx = egui::Context::default();
        let (bridge, mut peer) = fixture::pair();
        let dir = tempfile::tempdir().unwrap();
        let mut app = Desktop::with_bridge(
            &ctx,
            dir.path().to_path_buf(),
            bridge,
            Preferences::default(),
        );
        app.online = true;
        app.session = "chat-perm-1".into();

        app.set_session_permission_mode(PermissionMode::Ask);
        let (id, method, params) = peer.next().expect("expected set_session_permissions RPC");
        assert_eq!(method, "set_session_permissions");
        assert_eq!(params, json!({"session_id": "chat-perm-1", "mode": "ask"}));
        assert_eq!(app.permissions.pending.as_ref().map(|p| p.id), Some(id));

        // RPC reply arrives via Bridge -> Desktop::receive -> Desktop::response.
        peer.reply(
            id,
            &method,
            Ok(json!({
                "session_id": "chat-perm-1",
                "mode": "ask",
                "override": "ask",
                "allowlist": ["git:status"]
            })),
        );
        app.receive(&ctx);
        assert_eq!(app.permissions.pending, None);
        assert_eq!(app.permissions.mode, PermissionMode::Ask);
        assert!(app.permissions.is_override);
        assert_eq!(app.permissions.allowlist, vec!["git:status".to_owned()]);

        // Subsequent live permissions event frames are no longer blocked by pending.
        peer.push(bridge::Notice::Frame(json!({
            "event": "permissions",
            "session_id": "chat-perm-1",
            "mode": "full_access",
            "override": "full_access",
            "allowlist": ["git:status", "cargo:test"]
        })));
        app.receive(&ctx);
        assert_eq!(app.permissions.mode, PermissionMode::FullAccess);
        assert!(app.permissions.is_override);
        assert_eq!(
            app.permissions.allowlist,
            vec!["git:status".to_owned(), "cargo:test".to_owned()]
        );
    }

    #[test]
    fn failed_mode_change_blocks_send_until_the_reselected_mode_is_confirmed() {
        let ctx = egui::Context::default();
        let (bridge, mut peer) = fixture::pair();
        let mut app = Desktop::with_bridge(
            &ctx,
            PathBuf::from("chosen"),
            bridge,
            Preferences::default(),
        );
        app.online = true;
        app.session = "retry".into();
        app.draft = "keep this".into();
        assert!(app.ready_to_send());
        app.set_session_permission_mode(PermissionMode::Ask);
        let (id, method, _) = peer.next().unwrap();
        peer.reply(id, &method, Err("permission request refused".into()));
        app.receive(&ctx);
        assert!(!app.error.is_empty());
        assert!(!app.ready_to_send());
        app.submit();
        assert!(peer.next().is_none());
        assert_eq!(app.permissions.mode, PermissionMode::Auto);
        app.set_session_permission_mode(PermissionMode::Auto);
        let (id, method, params) = peer.next().unwrap();
        assert_eq!(params["mode"], "auto");
        assert!(!app.ready_to_send());
        peer.reply(
            id,
            &method,
            Ok(json!({"session_id":"retry","mode":"auto","override":"auto"})),
        );
        app.receive(&ctx);
        assert!(app.error.is_empty() && app.permissions.error.is_empty());
        assert!(app.ready_to_send());
        assert_eq!(app.draft, "keep this");
        assert!(peer.next().is_none());
    }

    #[test]
    fn global_permissions_reply_handles_ok_and_err_without_clobbering_session() {
        let ctx = egui::Context::default();
        let (bridge, mut peer) = fixture::pair();
        let dir = tempfile::tempdir().unwrap();
        let mut prefs = Preferences::default();
        prefs.set_permission_mode(PermissionMode::FullAccess);
        let mut app = Desktop::with_bridge(&ctx, dir.path().to_path_buf(), bridge, prefs);
        app.online = true;
        app.session = "chat-active".into();
        app.permissions = SessionPermissions {
            pending: None,
            mode: PermissionMode::Ask,
            is_override: true,
            allowlist: vec!["cargo:test".into()],
            session_id: "chat-active".into(),
            error: "stale error".into(),
            choice_failed: false,
        };

        app.sync_global_permissions();
        let (id_ok, method_ok, _) = peer.next().expect("expected permissions RPC");
        assert_eq!(method_ok, "permissions");
        assert_eq!(app.global_permissions_pending, Some(id_ok));

        // Global reply has scope=global and no session_id; it must preserve active session state.
        peer.reply(
            id_ok,
            &method_ok,
            Ok(json!({
                "scope": "global",
                "mode": "full_access",
                "default_mode": "full_access",
                "posture": "machine"
            })),
        );
        app.receive(&ctx);
        assert_eq!(app.global_permissions_pending, None);
        assert_eq!(app.permissions.mode, PermissionMode::Ask);
        assert!(app.permissions.is_override);
        assert_eq!(app.permissions.allowlist, vec!["cargo:test".to_owned()]);
        assert!(app.permissions.error.is_empty());
        assert_eq!(peer.next().unwrap().1, "capabilities");

        // Even the first refusal must be visible. The confirmed chat still
        // has its own mode, independent of the rejected default.
        app.sync_global_permissions();
        let (id_err, method_err, _) = peer.next().expect("expected permissions RPC");
        peer.reply(id_err, &method_err, Err("permission sync denied".into()));
        app.receive(&ctx);
        assert_eq!(app.global_permissions_pending, None);
        assert_eq!(app.error, tr(KEPT_ACCESS));
        assert!(app.permissions.error.is_empty());
        assert!(app.default_access_refused() && !app.access_unconfirmed());
        assert_eq!(app.approval_mode(), Some(PermissionMode::Ask));
        assert_eq!(app.permissions.allowlist, vec!["cargo:test".to_owned()]);
        assert_eq!(app.permissions.mode, PermissionMode::Ask);
        app.draft = "unsent".into();
        assert!(app.ready_to_send());
        app.sync_global_permissions();
        let (id, method, _) = peer.next().unwrap();
        peer.reply(
            id,
            &method,
            Ok(json!({"scope":"global","mode":"full_access"})),
        );
        app.receive(&ctx);
        assert!(app.permissions.error.is_empty() && app.error.is_empty());
        assert_eq!(app.permissions.mode, PermissionMode::Ask);
        assert!(app.ready_to_send());
        assert_eq!(peer.next().unwrap().1, "capabilities");

        // A failed change rolls back to the previous override. A global
        // refusal arriving later must not mask that chat-specific error.
        app.set_session_permission_mode(PermissionMode::Auto);
        let (own, own_method, _) = peer.next().unwrap();
        app.sync_global_permissions();
        let (global, global_method, _) = peer.next().unwrap();
        peer.reply(own, &own_method, Err("mode denied".into()));
        peer.reply(global, &global_method, Err("permission sync denied".into()));
        app.receive(&ctx);
        assert_eq!(app.permissions.mode, PermissionMode::Ask);
        assert!(app.permissions.is_override);
        assert_eq!(app.permissions.error, "mode denied");
        assert!(!app.error.is_empty() && app.error != tr(KEPT_ACCESS));
        assert!(app.access_unconfirmed() && !app.ready_to_send());
        app.submit();
        assert!(peer.next().is_none());
    }

    #[test]
    fn refused_default_never_confirms_a_pending_or_revoked_chat_mode() {
        for outcome in ["confirmed", "denied", "revoked"] {
            let ctx = egui::Context::default();
            let (bridge, mut peer) = fixture::pair();
            let mut app = Desktop::with_bridge(
                &ctx,
                PathBuf::from("chosen"),
                bridge,
                Preferences::default(),
            );
            app.online = true;
            app.session = "chosen-chat".into();
            app.draft = "private draft".into();
            app.set_session_permission_mode(PermissionMode::Ask);
            let (own, own_method, _) = peer.next().unwrap();
            assert_eq!(own_method, "set_session_permissions");
            app.sync_global_permissions();
            let (global, global_method, _) = peer.next().unwrap();
            assert_eq!(global_method, "permissions");
            let confirmed = json!({"session_id":"chosen-chat","mode":"ask","override":"ask"});
            if outcome == "confirmed" {
                peer.reply(own, &own_method, Ok(confirmed.clone()));
            }
            peer.reply(global, &global_method, Err("permission sync denied".into()));
            app.receive(&ctx);
            // Nothing is kept until the chat's own request is acknowledged.
            assert_eq!(app.error == tr(KEPT_ACCESS), outcome == "confirmed");
            assert!(app.permissions.error.is_empty());
            if outcome == "confirmed" {
                assert_eq!(app.approval_mode(), Some(PermissionMode::Ask));
                app.submit();
                let (_, method, params) = peer.next().unwrap();
                assert_eq!(method, "chat");
                assert_eq!(
                    params,
                    json!({"session_id":"chosen-chat","text":"private draft"})
                );
                assert!(peer.next().is_none());
                continue;
            }
            assert!(!app.ready_to_send());
            app.submit();
            assert!(peer.next().is_none());
            if outcome == "denied" {
                peer.reply(own, &own_method, Err("chat mode denied".into()));
                app.receive(&ctx);
                assert_eq!(app.permissions.error, "chat mode denied");
            } else {
                peer.reply(own, &own_method, Ok(confirmed));
                app.receive(&ctx);
                assert_eq!(app.error, tr(KEPT_ACCESS));
                assert!(app.ready_to_send());
                peer.push(bridge::Notice::Frame(json!({
                    "event":"permissions","session_id":"chosen-chat","mode":"auto","override":"default"
                })));
                app.receive(&ctx);
                assert!(!app.permissions.is_override);
            }
            assert_ne!(app.error, tr(KEPT_ACCESS));
            assert!(app.access_unconfirmed() && !app.ready_to_send());
            app.submit();
            assert_eq!(app.draft, "private draft");
            assert!(peer.next().is_none());
        }
    }

    #[test]
    fn kept_access_notice_waits_for_the_chats_own_confirmation() {
        for outcome in ["confirmed", "denied"] {
            let ctx = egui::Context::default();
            let (bridge, mut peer) = fixture::pair();
            let mut app = Desktop::with_bridge(
                &ctx,
                PathBuf::from("chosen"),
                bridge,
                Preferences::default(),
            );
            app.online = true;
            app.session = "chat".into();
            app.permissions.mode = PermissionMode::Ask;
            app.permissions.is_override = true;
            app.sync_global_permissions();
            let (id, method, _) = peer.next().unwrap();
            peer.reply(id, &method, Err("refused".into()));
            app.receive(&ctx);
            assert_eq!(app.error, tr(KEPT_ACCESS));

            // The notice about Ask says nothing about the new, unconfirmed
            // choice, even when the default is refused again meanwhile.
            app.set_session_permission_mode(PermissionMode::FullAccess);
            assert!(app.error.is_empty(), "stale notice: {}", app.error);
            let (own, own_method, _) = peer.next().unwrap();
            app.sync_global_permissions();
            let (global, global_method, _) = peer.next().unwrap();
            peer.reply(global, &global_method, Err("refused".into()));
            app.receive(&ctx);
            assert!(app.error.is_empty(), "premature notice: {}", app.error);
            assert!(!app.ready_to_send());

            if outcome == "denied" {
                peer.reply(own, &own_method, Err("chat mode denied".into()));
                app.receive(&ctx);
                assert_eq!(app.permissions.error, "chat mode denied");
                assert_eq!(
                    app.error,
                    tr("Kepik could not confirm this access mode. Check permissions before sending.")
                );
                assert!(app.access_unconfirmed());
                continue;
            }
            let confirmed = |mode: &str| json!({"session_id":"chat","mode":mode,"override":mode});
            peer.reply(own, &own_method, Ok(confirmed("full_access")));
            app.receive(&ctx);
            assert_eq!(app.error, tr(KEPT_ACCESS));
            assert_eq!(app.permissions.mode, PermissionMode::FullAccess);

            // While the default is being checked again its result is unknown.
            app.set_session_permission_mode(PermissionMode::Ask);
            let (own, own_method, _) = peer.next().unwrap();
            app.sync_global_permissions();
            let (global, global_method, _) = peer.next().unwrap();
            peer.reply(own, &own_method, Ok(confirmed("ask")));
            app.receive(&ctx);
            assert!(app.error.is_empty(), "early refusal: {}", app.error);
            peer.reply(global, &global_method, Err("refused".into()));
            app.receive(&ctx);
            assert_eq!(app.error, tr(KEPT_ACCESS));
        }
    }

    #[test]
    fn a_reply_about_the_defaults_never_hides_a_failed_chat_mode() {
        let failure =
            tr("Kepik could not confirm this access mode. Check permissions before sending.");
        for (accepted, chat, paired) in [
            (true, "ask", false),
            (true, "default", false),
            (false, "default", false),
            (false, "ask", true),
        ] {
            let ctx = egui::Context::default();
            let (bridge, mut peer) = fixture::pair();
            let mut app = Desktop::with_bridge(
                &ctx,
                PathBuf::from("chosen"),
                bridge,
                Preferences::default(),
            );
            app.online = true;
            app.session = "chat".into();
            app.draft = "unsent".into();
            app.permissions.is_override = chat != "default";
            app.set_session_permission_mode(PermissionMode::FullAccess);
            let (id, method, _) = peer.next().unwrap();
            peer.reply(id, &method, Err("chat mode denied".into()));
            app.receive(&ctx);
            if paired {
                app.elevation.bind("chat");
            }
            // Deliver only the reply. An Admin chat sends this elsewhere.
            app.global_permissions_pending = Some(900);
            app.permissions_reply(
                900,
                if accepted {
                    Ok(json!({"scope":"global","mode":"auto"}))
                } else {
                    Err("defaults denied".into())
                },
            );
            let case = format!("accepted={accepted} chat={chat} paired={paired}");
            assert_eq!(app.error, failure, "{case}");
            assert_eq!(app.permissions.error, "chat mode denied", "{case}");
            assert!(app.access_unconfirmed() && !app.ready_to_send(), "{case}");
        }
    }

    #[test]
    fn an_unsent_chat_mode_stays_the_reported_failure_when_the_defaults_fail_too() {
        let ctx = egui::Context::default();
        let (bridge, peer) = fixture::pair();
        let mut app = Desktop::with_bridge(
            &ctx,
            PathBuf::from("chosen"),
            bridge,
            Preferences::default(),
        );
        app.online = true;
        app.session = "chat".into();
        app.permissions.is_override = true;
        drop(peer);
        app.set_session_permission_mode(PermissionMode::Ask);
        assert!(app.permissions.pending.is_none());
        let reason = app.permissions.error.clone();
        assert!(!reason.is_empty());
        app.sync_global_permissions();
        assert!(app.sync_permissions_on_ready);
        assert_eq!(app.permissions.error, reason);
        assert_eq!(
            app.error,
            tr("Kepik could not confirm this access mode. Check permissions before sending.")
        );
        assert!(app.access_unconfirmed() && !app.ready_to_send());
    }

    #[test]
    fn reconnect_checks_access_before_reporting_a_refused_default() {
        let checking = tr("Checking access with Kepik…");
        for (reset, reply) in [
            (true, "accepted"),
            (false, "accepted"),
            (true, "refused before the chat"),
            (false, "refused after the chat"),
        ] {
            let ctx = egui::Context::default();
            fonts(&ctx);
            let (bridge, mut peer) = fixture::pair();
            let root = PathBuf::from("chosen");
            let mut app = Desktop::with_bridge(&ctx, root.clone(), bridge, Preferences::default());
            app.theme.motion = false;
            app.online = true;
            let snapshot = json!({
                "session":{"session_id":"chat","folderless":false,"cwd":"chosen","model":"model"},
                "attached":true,"running":false,"recovery_required":false,
                "replay":[],"live_tail":[],
                "permissions":{"session_id":"chat","mode":"ask","override":"ask"}
            });
            app.accept_snapshot(&snapshot, Some(root), false);
            app.draft = "unsent".into();
            app.sync_global_permissions();
            assert_eq!(peer.next().unwrap().1, "permissions");
            if reset {
                app.reset_connection();
            } else {
                peer.push(bridge::Notice::Offline("lost link".into()));
                app.receive(&ctx);
            }
            let (replacement, mut peer) = fixture::pair();
            app.bridge = replacement;
            peer.push(bridge::Notice::Ready);
            app.receive(&ctx);
            let mut sent = BTreeMap::new();
            while let Some((id, method, _)) = peer.next() {
                sent.insert(method, id);
            }

            let painted = |app: &mut Desktop| {
                let mut lines = vec![];
                let out = ctx.run(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(990., 850.))),
                        ..Default::default()
                    },
                    |ctx| app.paint(ctx),
                );
                for shape in out.shapes {
                    if let Shape::Text(line) = shape.shape {
                        lines.push(line.galley.text().to_owned());
                    }
                }
                lines
            };
            // Between Ready and the reply the default is neither refused nor
            // confirmed. Nothing can be sent and nothing asks for a retry.
            app.error.clear();
            let lines = painted(&mut app);
            assert!(lines.iter().any(|line| line == checking), "{lines:?}");
            assert!(!lines.iter().any(|line| line == tr("Check access")));
            assert!(!app.ready_to_send() && !app.access_unconfirmed());

            let attach = |app: &mut Desktop| {
                peer.reply(sent["attach"], "attach", Ok(snapshot.clone()));
                app.receive(&ctx);
            };
            if reply == "refused after the chat" {
                attach(&mut app);
                assert!(app.error.is_empty());
                assert_eq!(app.folder_capability().0, checking);
            }
            let result = if reply == "accepted" {
                Ok(json!({"scope":"global","mode":"auto"}))
            } else {
                Err("refused".into())
            };
            peer.reply(sent["permissions"], "permissions", result);
            app.receive(&ctx);
            if reply != "refused after the chat" {
                attach(&mut app);
            }
            let report = json!({"effects_posture":"project","enabled_tools":["read","edit"]});
            // Answer the request from Ready and any later refresh.
            let mut reports: Vec<_> = sent.get("capabilities").copied().into_iter().collect();
            while let Some((id, method, _)) = peer.next() {
                if method == "capabilities" {
                    reports.push(id);
                }
            }
            for id in reports {
                peer.reply(id, "capabilities", Ok(report.clone()));
            }
            app.receive(&ctx);

            let accepted = reply == "accepted";
            assert_eq!(app.sync_permissions_on_ready, !accepted);
            assert_eq!(app.error, if accepted { "" } else { tr(KEPT_ACCESS) });
            assert!(app.ready_to_send() && !app.access_unconfirmed(), "{reply}");
            assert_eq!(
                app.folder_capability().0,
                PermissionMode::Ask.description(),
                "{reply}"
            );
            assert!(!painted(&mut app).iter().any(|line| line == checking));

            // A dismissed notice does not come back with every reload.
            app.error.clear();
            app.attach("chat");
            while let Some((id, method, _)) = peer.next() {
                if method == "attach" {
                    peer.reply(id, &method, Ok(snapshot.clone()));
                }
            }
            app.receive(&ctx);
            assert!(app.opening.is_none() && app.error.is_empty());
        }
    }

    #[test]
    fn refused_default_blocks_every_draft_until_a_global_acknowledgement() {
        let ctx = egui::Context::default();
        let (bridge, mut peer) = fixture::pair();
        let root = Some(PathBuf::from("chosen"));
        let mut prefs = Preferences::default();
        prefs.set_permission_mode(PermissionMode::Ask);
        let mut app = Desktop::with_bridge(&ctx, root.clone(), bridge, prefs);
        app.online = true;
        app.accounts.info = json!({"default_available":true,"default_model":"model"});
        app.draft = "first".into();
        app.sync_global_permissions();
        let (id, method, _) = peer.next().unwrap();
        peer.reply(id, &method, Err("permission sync denied".into()));
        app.receive(&ctx);
        assert_eq!(app.global_permissions_pending, None);
        assert_eq!(app.permissions.error, "permission sync denied");
        assert_eq!(app.permissions.mode, PermissionMode::Ask);
        assert!(!app.ready_to_send());
        assert!(app.access_unconfirmed());

        // The selector would show Ask here while the daemon still uses the
        // previous default, so another draft must stay blocked as well.
        app.activate_blank("@second", root, false);
        app.draft = "second".into();
        assert_eq!(app.permissions.mode, PermissionMode::Ask);
        assert!(!app.ready_to_send() && app.access_unconfirmed());
        app.submit();
        assert!(peer.next().is_none());

        app.sync_global_permissions();
        let (id, method, _) = peer.next().unwrap();
        peer.reply(id, &method, Ok(json!({"scope":"global","mode":"ask"})));
        app.receive(&ctx);
        assert_eq!(peer.next().unwrap().1, "capabilities");
        assert!(app.ready_to_send() && !app.access_unconfirmed());
        app.submit();
        assert_eq!(peer.next().unwrap().1, "new");
        assert_eq!(app.draft, "second");
    }

    #[test]
    fn disconnect_mid_global_sync_keeps_auto_default_unconfirmed_until_acknowledged() {
        let ctx = egui::Context::default();
        let (bridge, mut peer) = fixture::pair();
        let root = Some(PathBuf::from("chosen"));
        // Default Auto so Notice::Ready only syncs because of sync_permissions_on_ready.
        let mut app = Desktop::with_bridge(&ctx, root, bridge, Preferences::default());
        app.sync_permissions_on_ready = true;
        peer.push(bridge::Notice::Ready);
        app.receive(&ctx);
        let (_, method, params) = peer.next().expect("Ready triggers global sync");
        assert_eq!(method, "permissions");
        assert_eq!(params["mode"], "auto");
        assert!(app.global_permissions_pending.is_some());
        // Drop the socket before the daemon replies.
        peer.push(bridge::Notice::Offline("restarting".into()));
        app.receive(&ctx);
        assert!(app.global_permissions_pending.is_none());
        assert!(
            app.sync_permissions_on_ready,
            "a disconnect before confirmation must keep the pending global sync"
        );
        // On a replacement bridge's Ready, Desktop must ask again instead of dropping the flag.
        let (replacement, mut peer) = fixture::pair();
        app.bridge = replacement;
        peer.push(bridge::Notice::Ready);
        app.receive(&ctx);
        let mut sync_id = None;
        while let Some((id, method, params)) = peer.next() {
            if method == "permissions" && params["scope"] == "global" {
                sync_id = Some(id);
            }
        }
        let id = sync_id.expect("second Ready must retry global sync");
        peer.reply(
            id,
            "permissions",
            Ok(json!({"scope":"global","mode":"auto"})),
        );
        app.receive(&ctx);
        assert!(!app.sync_permissions_on_ready);
    }

    #[test]
    fn ready_reconciles_non_default_permissions_and_offline_resets_session_state() {
        let ctx = egui::Context::default();
        let (bridge, mut peer) = fixture::pair();
        let dir = tempfile::tempdir().unwrap();
        let mut prefs = Preferences::default();
        prefs.set_permission_mode(PermissionMode::Ask);
        let mut app = Desktop::with_bridge(&ctx, dir.path().to_path_buf(), bridge, prefs);
        app.permissions.pending = Some(PendingPermission {
            id: 99,
            previous: PermissionMode::Ask,
            was_override: false,
            draft: None,
        });
        app.permissions.is_override = true;
        app.permissions.error = "prior error".into();

        // Notice::Ready reconciles non-default global preferences with daemon.
        peer.push(bridge::Notice::Ready);
        app.receive(&ctx);
        let mut saw_permissions = false;
        while let Some((_, method, params)) = peer.next() {
            if method == "permissions" {
                saw_permissions = true;
                assert_eq!(params["scope"], "global");
                assert_eq!(params["mode"], "ask");
            }
        }
        assert!(
            saw_permissions,
            "Notice::Ready should sync non-default permissions"
        );

        // Notice::Offline resets stale pending/override/error state.
        peer.push(bridge::Notice::Offline("lost link".into()));
        app.receive(&ctx);
        assert_eq!(app.permissions.pending, None);
        assert!(!app.permissions.is_override);
        assert!(app.permissions.error.is_empty());
        assert_eq!(app.permissions.mode, PermissionMode::Ask);
    }
}

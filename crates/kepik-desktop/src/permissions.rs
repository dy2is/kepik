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

fn full_access_description(windows: bool) -> &'static str {
    if windows {
        "Allow changes outside the project and network access. Commands run directly on Windows with your account’s current permissions. Kepik grants no administrator rights. High-risk actions still require approval."
    } else {
        "Allow file changes outside the project and network access. Commands stay in the project sandbox and use your existing permissions. High-risk actions still require approval."
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PendingPermission {
    pub(crate) id: u64,
    previous: PermissionMode,
    was_override: bool,
    submit: bool,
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
}

impl SessionPermissions {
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
        if self.error
            == tr("Kepik could not confirm this access mode. Check permissions before sending.")
        {
            self.error.clear();
        }
    }

    fn global_permission_failure(&mut self, reason: String) {
        if self.elevation.paired() {
            // The chat grant is still verified. Reconcile the saved defaults
            // with the next standard connection, leaving this draft usable.
            self.sync_permissions_on_ready = true;
            self.error =
                tr("Could not confirm the new defaults. This chat still has Admin access.").into();
        } else {
            self.permission_failure(reason);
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
            self.permissions.is_override =
                mode != self.prefs.permission_mode || !self.permissions.error.is_empty();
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
                return;
            };
            self.permissions.pending = Some(PendingPermission {
                id,
                previous: self.permissions.mode,
                was_override: self.permissions.is_override,
                submit,
            });
            self.permissions.is_override = true;
        }
        self.permissions.mode = mode;
    }

    pub(crate) fn permissions_reply(&mut self, id: u64, result: Result<Value, String>) {
        if let Some(change) = self.permissions.pending.filter(|change| change.id == id) {
            self.permissions.pending = None;
            let expected = self.permissions.mode.wire_name();
            if let Ok(v) = &result {
                if v["session_id"] == self.session
                    && v["mode"] == expected
                    && v["override"] == expected
                {
                    self.permissions =
                        SessionPermissions::from_snapshot(v, self.prefs.permission_mode);
                    self.clear_permission_failure();
                    if change.submit {
                        self.submit();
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
                    if self.permissions.pending.is_none() {
                        self.clear_permission_failure();
                        if !self.permissions.is_override && !self.elevation.paired() {
                            self.permissions.mode = self.prefs.permission_mode;
                        }
                    }
                    self.capabilities_report = None;
                    self.request("capabilities", json!({}));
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
        let other = full_access_description(false);
        assert!(other.contains("project sandbox"));
        assert!(crate::preferences::locale::french(other).contains("bac à sable du projet"));
        assert_eq!(
            PermissionMode::FullAccess.description(),
            tr(full_access_description(cfg!(windows)))
        );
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
            let (bridge, mut peer) = fixture::pair();
            let mut app = Desktop::with_bridge(
                &ctx,
                PathBuf::from("chosen"),
                bridge,
                Preferences::default(),
            );
            app.online = true;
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
        assert_eq!(app.permissions.pending.map(|change| change.id), Some(id));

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

        // Global errors must not be silently dropped.
        app.sync_global_permissions();
        let (id_err, method_err, _) = peer.next().expect("expected permissions RPC");
        peer.reply(id_err, &method_err, Err("permission sync denied".into()));
        app.receive(&ctx);
        assert_eq!(app.global_permissions_pending, None);
        assert_eq!(app.permissions.error, "permission sync denied");
        assert_eq!(app.permissions.mode, PermissionMode::Ask);
        app.draft = "unsent".into();
        assert!(!app.ready_to_send());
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
            submit: false,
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

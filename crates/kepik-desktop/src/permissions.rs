//! Per-conversation permission choices and their daemon acknowledgements.

use super::*;
use crate::design::{icons as ic, shape, type_scale};
use serde::{Deserialize, Serialize};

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

    #[allow(dead_code)]
    pub(crate) const fn icon(self) -> &'static str {
        match self {
            Self::Ask => ic::LOCK,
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
            self.permission_failure(self.error.clone());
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
                    if self.permissions.pending.is_none() {
                        self.clear_permission_failure();
                        if !self.permissions.is_override {
                            self.permissions.mode = self.prefs.permission_mode;
                        }
                    }
                    self.capabilities_report = None;
                    self.request("capabilities", json!({}));
                }
                Ok(_) => self.permission_failure(tr("Command access is unconfirmed.").into()),
                Err(msg) => self.permission_failure(msg),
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

    /// Sleek Material 3 Expressive 3-mode permission slider rendered in the
    /// composer footer strip. Switches immediately with 1 click (zero
    /// double-confirmation) and glides smoothly between modes via spring physics.
    pub(crate) fn permission_selector(&mut self, ui: &mut Ui, compact: bool) -> Rect {
        use crate::design::motion::{self, Spring};

        let t = self.theme;
        let height = 32.;
        let margin = 3.;
        let gap = 2.;
        let inner_h = height - 2. * margin;
        let pad = if compact { 16. } else { 20. };
        let min_seg = if compact { 42. } else { 46. };

        let regular_font = type_scale::label_medium();
        let active_font = type_scale::emphasized(regular_font.clone());
        let labels = PermissionMode::ALL.map(|mode| {
            if compact {
                mode.short_label()
            } else {
                mode.label()
            }
        });
        // Measure with the emphasized face so total track width and segment
        // bounds stay rock-steady when switching the active mode.
        let widths = labels.map(|label| {
            let text_w = ui
                .painter()
                .layout_no_wrap(label.into(), active_font.clone(), t.text)
                .size()
                .x;
            (text_w + pad).max(min_seg)
        });
        let track_w = margin * 2. + widths.iter().sum::<f32>() + gap * 2.;
        let (track_rect, _) = ui.allocate_exact_size(vec2(track_w, height), Sense::hover());

        let mut segments = [Rect::NOTHING; 3];
        let mut x = track_rect.left() + margin;
        let top = track_rect.top() + margin;
        for i in 0..3 {
            segments[i] = Rect::from_min_size(pos2(x, top), vec2(widths[i], inner_h));
            x += widths[i] + gap;
        }

        let slider_id = ui.id().with("permission-selector");
        let mut chosen = None;
        let mut responses: [Option<Response>; 3] = [None, None, None];
        for (i, mode) in PermissionMode::ALL.into_iter().enumerate() {
            let response = ui.interact(segments[i], slider_id.with(i), Sense::click());
            let enabled = response.enabled();
            if response.clicked()
                && (self.permissions.mode != mode || !self.permissions.error.is_empty())
            {
                chosen = Some(mode);
            }
            let response = if enabled {
                response.on_hover_cursor(CursorIcon::PointingHand)
            } else {
                response
            };
            let text = if self.project.is_none() {
                tr("No folder attached. File access and commands are off.")
            } else if self.text_only_connection() {
                tr("The selected connection only supports text.")
            } else if self.prefs.effective_access() == crate::preferences::AccessLevel::ReadOnly {
                crate::preferences::AccessLevel::ReadOnly.description()
            } else if self.permissions.pending.is_some() && self.permissions.mode == mode {
                tr("Checking access with Kepik…")
            } else {
                mode.description()
            };
            ui.ctx()
                .accesskit_node_builder(response.id, |node| node.set_description(text));
            let response = response.on_hover_text(text);
            responses[i] = Some(response);
        }

        // Commit before sampling springs so reduced motion settles on the click
        // frame and animated transitions start with zero frame latency.
        if let Some(mode) = chosen {
            self.set_session_permission_mode(mode);
        }

        let current = self.permissions.mode;
        let mut hovers = [0.; 3];
        let mut presses = [0.; 3];
        let mut focused = [false; 3];
        for (i, mode) in PermissionMode::ALL.into_iter().enumerate() {
            let r = responses[i].as_ref().expect("segment response");
            let active = current == mode;
            r.widget_info(|| {
                WidgetInfo::selected(WidgetType::RadioButton, r.enabled(), active, mode.label())
            });
            hovers[i] = Spring::FastEffects.sample(
                ui.ctx(),
                r.id.with("hover"),
                r.enabled() && r.hovered(),
                t.motion,
            );
            presses[i] = motion::press(r, t.motion);
            focused[i] = r.has_focus();
        }

        let pos = Spring::FastSpatial.sample_value(
            ui.ctx(),
            slider_id.with("pos"),
            current.index() as f32,
            t.motion,
        );
        let full_tone = Spring::FastEffects.sample(
            ui.ctx(),
            slider_id.with("full-tone"),
            current == PermissionMode::FullAccess,
            t.motion,
        );

        let p = ui.painter();
        // 1. Track pill with a subtle Material 3 Expressive hairline outline.
        p.rect(
            track_rect,
            shape::full(height),
            t.container,
            Stroke::new(1_f32, t.control_outline.gamma_multiply(0.35)),
            StrokeKind::Inside,
        );

        let pill = sliding_pill_rect(segments, pos);
        let pill_fill = t.accent.lerp_to_gamma(t.tertiary_container, full_tone);
        let active_fg = t
            .on_accent
            .lerp_to_gamma(t.on_tertiary_container, full_tone);
        let coverages = segments.map(|seg| segment_coverage(pill, seg));

        // 2. Subtle hover/press wash on uncovered segments (behind the pill).
        let seg_radius = shape::full(inner_h);
        for i in 0..3 {
            let wash = (0.08 * hovers[i]).max(0.10 * presses[i]) * (1. - coverages[i]);
            if wash > 0.002 {
                p.rect_filled(segments[i], seg_radius, t.text.gamma_multiply(wash));
            }
        }

        // 3. Gliding active pill with subtle press corner morph & state wash.
        let active_press = presses[current.index()];
        let active_hover = hovers[current.index()];
        let pill_radius = CornerRadius::same(
            lerp(
                f32::from(seg_radius)..=f32::from(shape::SMALL),
                active_press,
            )
            .round() as u8,
        );
        p.rect_filled(pill, pill_radius, pill_fill);
        let pill_state = (0.08 * active_hover).max(0.10 * active_press);
        if pill_state > 0.002 {
            p.rect_filled(pill, pill_radius, active_fg.gamma_multiply(pill_state));
        }

        // 4. Segment labels with smooth color transition as the pill sweeps by.
        for i in 0..3 {
            let cov = coverages[i];
            let inactive_fg = t.muted.lerp_to_gamma(t.text, hovers[i]);
            let fg = inactive_fg.lerp_to_gamma(active_fg, cov);
            let font = if cov >= 0.5 {
                active_font.clone()
            } else {
                regular_font.clone()
            };
            p.text(
                segments[i].center(),
                Align2::CENTER_CENTER,
                labels[i],
                font,
                fg,
            );
            if focused[i] {
                let ring = if cov >= 0.5 { active_fg } else { t.primary };
                p.rect_stroke(
                    segments[i].shrink(1.),
                    seg_radius.saturating_sub(1),
                    Stroke::new(2_f32, ring),
                    StrokeKind::Inside,
                );
            }
        }

        track_rect
    }
}

/// Interpolate the active indicator rect across the three measured segment
/// slots, morphing width smoothly while keeping spatial overshoot strictly
/// inside the track's inner bounds.
pub(crate) fn sliding_pill_rect(segments: [Rect; 3], pos: f32) -> Rect {
    let [r0, r1, r2] = segments;
    let (left, right) = if pos < 0. {
        let over = (-pos).min(0.25);
        let max_squash = (r0.width() * 0.12).min(8.);
        (r0.left(), r0.right() - over * max_squash * 4.)
    } else if pos <= 1. {
        (
            lerp(r0.left()..=r1.left(), pos),
            lerp(r0.right()..=r1.right(), pos),
        )
    } else if pos <= 2. {
        let k = pos - 1.;
        (
            lerp(r1.left()..=r2.left(), k),
            lerp(r1.right()..=r2.right(), k),
        )
    } else {
        let over = (pos - 2.).min(0.25);
        let max_squash = (r2.width() * 0.12).min(8.);
        (r2.left() + over * max_squash * 4., r2.right())
    };
    let left = left.clamp(r0.left(), r2.right());
    let right = right.clamp(left, r2.right());
    Rect::from_min_max(pos2(left, r0.top()), pos2(right, r0.bottom()))
}

fn segment_coverage(pill: Rect, seg: Rect) -> f32 {
    let w = seg.width();
    if w <= 0. {
        return 0.;
    }
    let overlap = (pill.right().min(seg.right()) - pill.left().max(seg.left())).max(0.);
    (overlap / w).clamp(0., 1.)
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
        assert_eq!(sliding_pill_rect(segments, 0.), segments[0]);
        assert_eq!(sliding_pill_rect(segments, 1.), segments[1]);
        assert_eq!(sliding_pill_rect(segments, 2.), segments[2]);

        let mid_01 = sliding_pill_rect(segments, 0.5);
        assert!(mid_01.left() > segments[0].left() && mid_01.left() < segments[1].left());
        assert!(mid_01.width() > segments[1].width() && mid_01.width() < segments[0].width());

        let mid_12 = sliding_pill_rect(segments, 1.5);
        assert!(mid_12.left() > segments[1].left() && mid_12.left() < segments[2].left());
        assert!(mid_12.width() > segments[1].width() && mid_12.width() < segments[2].width());

        for over in [-0.15, -0.5, 2.15, 2.5] {
            let pill = sliding_pill_rect(segments, over);
            assert!(pill.left() >= segments[0].left(), "over={over}: {pill:?}");
            assert!(pill.right() <= segments[2].right(), "over={over}: {pill:?}");
            assert!(pill.width() >= 40., "over={over}: {pill:?}");
        }
    }

    #[test]
    fn permission_slider_animates_smoothly_and_snaps_with_reduced_motion() {
        for motion in [true, false] {
            let ctx = egui::Context::default();
            crate::design::fonts(&ctx);
            let (bridge, _peer) = fixture::pair();
            let dir = tempfile::tempdir().unwrap();
            let mut app = Desktop::with_bridge(
                &ctx,
                dir.path().to_path_buf(),
                bridge,
                Preferences::default(),
            );
            app.online = true;
            app.session = "chat-motion".into();
            app.theme.motion = motion;

            let theme = app.theme;
            let render = |app: &mut Desktop, time: f64, click: Option<Pos2>| {
                let mut input = RawInput {
                    time: Some(time),
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(480., 120.))),
                    ..Default::default()
                };
                if let Some(pos) = click {
                    input.events.push(Event::PointerMoved(pos));
                    for pressed in [true, false] {
                        input.events.push(Event::PointerButton {
                            pos,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        });
                    }
                }
                let mut track = Rect::NOTHING;
                let out = ctx.run(input, |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        track = app.permission_selector(ui, false);
                    });
                });
                let text_center = |label: &str| {
                    out.shapes
                        .iter()
                        .find_map(|s| match &s.shape {
                            Shape::Text(t) if t.galley.job.text == label => {
                                Some(Rect::from_min_size(t.pos, t.galley.size()).center())
                            }
                            _ => None,
                        })
                        .expect("permission segment label")
                };
                // Active pill is the opaque inner filled rect (`height == 26.`).
                let pill = out
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        Shape::Rect(r)
                            if (r.rect.height() - 26.).abs() < 0.5 && r.fill.a() == 255 =>
                        {
                            Some((r.rect, r.fill))
                        }
                        _ => None,
                    })
                    .expect("sliding permission pill");
                (track, pill, text_center(PermissionMode::FullAccess.label()))
            };

            let (track_auto, (pill_auto, fill_auto), full_pos) = render(&mut app, 0., None);
            assert_eq!(fill_auto, theme.accent);

            let (track_click, (pill_click, _), _) = render(&mut app, 0.10, Some(full_pos));
            assert_eq!(app.permissions.mode, PermissionMode::FullAccess);
            assert_eq!(track_click.width(), track_auto.width());

            let (_, (pill_mid, _), _) = render(&mut app, 0.145, None);
            let (track_end, (pill_end, fill_end), _) = render(&mut app, 1.0, None);
            assert_eq!(track_end.width(), track_auto.width());
            assert_eq!(fill_end, theme.tertiary_container);
            assert!(pill_end.center().x > pill_auto.center().x);

            if motion {
                assert!(
                    pill_click.center().x < pill_mid.center().x
                        && pill_mid.center().x < pill_end.center().x,
                    "expected smooth glide: click={pill_click:?} mid={pill_mid:?} end={pill_end:?}"
                );
            } else {
                assert_eq!(pill_click, pill_end);
                assert_eq!(pill_mid, pill_end);
            }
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

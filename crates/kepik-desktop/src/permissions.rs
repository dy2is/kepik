//! Clean 3-mode permission system (`Ask` / `Auto` / `FullAccess`) with
//! per-chat 1-click switching (zero double-confirmation) and session sync.

use super::*;
use crate::design::{icons as ic, shape, type_scale};
use serde::{Deserialize, Serialize};

/// The 3-mode permission posture for a chat or global default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PermissionMode {
    /// Interactive approval prompt before workspace writes, edits, and commands.
    Ask,
    /// Workspace-confined writes/edits and sandboxed commands run automatically.
    #[default]
    Auto,
    /// Direct host execution and full file access without container friction.
    FullAccess,
}

impl PermissionMode {
    pub(crate) const ALL: [Self; 3] = [Self::Ask, Self::Auto, Self::FullAccess];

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
            Self::Ask => tr("Ask before workspace edits, writes, and commands."),
            Self::Auto => tr(
                "Run workspace edits and sandboxed commands automatically; ask before crossing the sandbox.",
            ),
            Self::FullAccess => {
                tr("Direct host execution and full file access without container friction.")
            }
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

/// Per-conversation permission state synchronized with the daemon.
#[derive(Debug, Default, Clone)]
pub struct SessionPermissions {
    pub pending: Option<u64>,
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
    pub(crate) fn sync_global_permissions(&mut self) {
        if !self.online {
            return;
        }
        let _ = self.request(
            "permissions",
            json!({
                "scope": "global",
                "mode": self.prefs.permission_mode.wire_name(),
                "allow_network_in_auto": self.prefs.allow_network_in_auto,
                "allow_read_outside_project": self.prefs.allow_read_outside_project,
            }),
        );
    }

    /// 1-click per-chat permission mode switch with ZERO double-confirmation.
    pub(crate) fn set_session_permission_mode(&mut self, mode: PermissionMode) {
        self.permissions.mode = mode;
        self.permissions.is_override = true;
        self.permissions.error.clear();
        if self.session.is_empty() {
            // Blank conversation: apply as the active preference immediately.
            self.prefs.set_permission_mode(mode);
            let _ = self.persist_preferences();
            self.sync_global_permissions();
            return;
        }
        if self.online {
            self.permissions.pending = self.request(
                "set_session_permissions",
                json!({
                    "session_id": self.session,
                    "mode": mode.wire_name(),
                }),
            );
        }
    }

    pub(crate) fn permissions_reply(&mut self, id: u64, result: Result<Value, String>) {
        if self.permissions.pending != Some(id) {
            return;
        }
        self.permissions.pending = None;
        match result {
            Ok(v) if v["session_id"] == self.session => {
                self.permissions =
                    SessionPermissions::from_snapshot(&v, self.prefs.permission_mode);
            }
            Ok(_) => {}
            Err(msg) => self.permissions.error = msg,
        }
    }

    pub(crate) fn respond_approval(&mut self, gate_id: &str, decision: &str) {
        if !self.online || gate_id.is_empty() {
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

    pub(crate) fn switch_full_access_and_approve(&mut self, gate_id: &str) {
        // Immediate 1-click switch to Full access + approve the waiting gate.
        self.set_session_permission_mode(PermissionMode::FullAccess);
        self.respond_approval(gate_id, "allow");
    }

    /// Compact 3-mode permission selector rendered in the composer bar.
    /// Switches immediately with 1 click and zero double-confirmation dialogs.
    pub(crate) fn permission_selector(&mut self, ui: &mut Ui, compact: bool) {
        let t = self.theme;
        let current = self.permissions.mode;
        let height = 36.;
        let pill_fill = t.raised;
        let mut chosen = None;

        Frame::NONE
            .fill(pill_fill)
            .corner_radius(shape::full(height))
            .inner_margin(Margin::symmetric(3, 3))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.;
                    for mode in PermissionMode::ALL {
                        let active = current == mode;
                        let label = if compact {
                            mode.short_label()
                        } else {
                            mode.label()
                        };
                        let font = if active {
                            type_scale::emphasized(type_scale::label_medium())
                        } else {
                            type_scale::label_medium()
                        };
                        let text_w = ui
                            .painter()
                            .layout_no_wrap(label.into(), font.clone(), t.text)
                            .size()
                            .x;
                        let seg_w = (text_w + if compact { 16. } else { 20. }).max(42.);
                        let (rect, response) =
                            ui.allocate_exact_size(vec2(seg_w, height - 6.), Sense::click());
                        let (bg, fg) = if active {
                            if mode == PermissionMode::FullAccess {
                                (t.tertiary_container, t.on_tertiary_container)
                            } else {
                                (t.accent, t.on_accent)
                            }
                        } else if response.hovered() {
                            (t.primary.gamma_multiply(0.08), t.text)
                        } else {
                            (Color32::TRANSPARENT, t.muted)
                        };
                        ui.painter().rect_filled(rect, shape::full(height - 6.), bg);
                        ui.painter()
                            .text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
                        ui.ctx().accesskit_node_builder(response.id, |node| {
                            node.set_label(mode.label());
                        });
                        if response.on_hover_text(mode.description()).clicked() && !active {
                            chosen = Some(mode);
                        }
                    }
                });
            });

        if let Some(mode) = chosen {
            self.set_session_permission_mode(mode);
        }
    }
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
            ("Allow once", "Autoriser une fois"),
            ("Always allow", "Toujours autoriser"),
            (
                "Always allow similar (session)",
                "Toujours autoriser similaire (session)",
            ),
            ("Switch to Full access", "Passer en Accès complet"),
            ("Deny", "Refuser"),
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

        // Attach a pending gate carrying a normalized scope pill.
        app.conversation.attach(&json!({
            "session": {"session_id": "chat-ssh"},
            "pending_gates": [{
                "gate_id": "g-ssh",
                "kind": "approval",
                "description": "ssh admin@10.42.0.10 uptime",
                "scope_key": "ssh:10.42.0.10",
                "scope_label": "ssh → 10.42.0.10"
            }]
        }));
        assert!(app.conversation.blocked());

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
}

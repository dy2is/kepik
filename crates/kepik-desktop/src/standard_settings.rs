//! An administrator chat retains its own catalog and turn state. Account
//! management and default permissions run as the Desktop user on demand.
//! This worker has no project, chat attachment, tools or elevated token.
use super::*;

#[derive(Default)]
pub(super) struct Worker {
    bridge: Option<Bridge>,
    pending: BTreeMap<u64, String>,
}

impl Worker {
    #[cfg(test)]
    pub(super) fn with_bridge(bridge: Bridge) -> Self {
        Self {
            bridge: Some(bridge),
            ..Self::default()
        }
    }

    pub(super) fn handles(&self, method: &str, p: &Value) -> bool {
        match method {
            "permissions" => p["scope"] == "global",
            "settings" => match p["op"].as_str() {
                Some("connect") => matches!(
                    p["provider"].as_str(),
                    Some("usage" | "logout" | "forget_router")
                ),
                Some("cancel_pending") => p["request_id"]
                    .as_u64()
                    .is_some_and(|id| self.pending.contains_key(&id)),
                Some(
                    "add_account" | "save_key" | "forget_key" | "select_account" | "remove_account"
                    | "auto_switch" | "sign_out" | "preview_provider" | "save_provider"
                    | "remove_provider" | "set_model_override",
                ) => true,
                _ => false,
            },
            _ => false,
        }
    }

    pub(super) fn request(
        &mut self,
        ctx: &Context,
        chat: &Bridge,
        method: &str,
        params: Value,
    ) -> Result<u64, String> {
        let target = self
            .bridge
            .get_or_insert_with(|| Bridge::open(None, ctx.clone(), Default::default()));
        let id = chat.request_via(target, method, params)?;
        self.pending.insert(id, method.into());
        Ok(id)
    }

    pub(super) fn retire(&mut self) {
        self.pending.clear();
        if let Some(worker) = self.bridge.take() {
            worker.retire();
        }
    }
}

impl Desktop {
    pub(super) fn receive_standard_settings(&mut self) {
        for _ in 0..256 {
            let worker = &mut self.standard_settings;
            match worker.bridge.as_ref().and_then(Bridge::poll) {
                None => return,
                Some(Notice::Frame(value)) if value["event"] == bridge::RECONNECTED => {
                    self.discard_secret_entry();
                }
                Some(Notice::Ready | Notice::Frame(_) | Notice::Unsent { .. }) => {}
                Some(Notice::Response {
                    id,
                    method,
                    mut result,
                }) => {
                    if worker.pending.get(&id) == Some(&method) {
                        worker.pending.remove(&id);
                        // Account snapshots also describe the responding
                        // daemon's local settings. Only the chat owns these.
                        if let Ok(Value::Object(fields)) = &mut result {
                            fields.remove("reference");
                            fields.remove("steps");
                        }
                        self.response(id, &method, result);
                    }
                }
                Some(Notice::Offline(reason)) => {
                    let pending = std::mem::take(&mut worker.pending);
                    worker.retire();
                    self.discard_secret_entry();
                    // No replay on a lost acknowledgement. In particular, do
                    // not reset the conversation or retry a provider change.
                    for (id, method) in pending {
                        self.response(id, &method, Err(reason.clone()));
                    }
                    return;
                }
            }
        }
        self.ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permissions::PermissionMode;

    fn paired() -> (Desktop, bridge::fixture::Peer, bridge::fixture::Peer) {
        let (chat, primary) = bridge::fixture::pair();
        let (accounts, standard) = bridge::fixture::pair();
        let mut app = Desktop::with_bridge(
            &Context::default(),
            Some("project".into()),
            chat,
            Default::default(),
        );
        app.session = "selected".into();
        app.online = true;
        app.elevation.bind("selected");
        app.permissions.mode = PermissionMode::FullAccess;
        app.permissions.session_id = app.session.clone();
        app.draft = "keep writing".into();
        app.standard_settings.bridge = Some(accounts);
        (app, primary, standard)
    }

    #[test]
    fn admin_account_requests_keep_their_own_cancellation_and_ignore_stale_replies() {
        let (mut app, mut chat, mut accounts) = paired();
        let ctx = app.ctx.clone();
        app.panel = Some(Panel::Accounts);
        assert!(app.settings(json!({"op":"add_account","provider":"chatgpt"})));
        let (first, method, params) = accounts.next().unwrap();
        assert_eq!(method, "settings");
        assert_eq!(params["op"], "add_account");
        assert!(chat.next().is_none());
        app.cancel_picker_requests();
        let (cancel, _, params) = accounts.next().unwrap();
        assert_eq!(params["request_id"], first);
        assert!(app.settings(json!({"op":"connect","provider":"fixture"})));
        let (catalog, _, params) = chat.next().unwrap();
        assert_eq!(params["op"], "connect");
        assert_ne!(catalog, first);
        assert_ne!(catalog, cancel);
        accounts.push(Notice::Ready);
        accounts.reply(first, "settings", Err("stale login".into()));
        accounts.reply(cancel, "settings", Ok(json!({})));
        app.receive(&ctx);
        assert_eq!(app.accounts.request.as_ref().unwrap().0, catalog);
        assert!(app.accounts.message.is_empty());
        app.cancel_picker_requests();
        assert_eq!(chat.next().unwrap().2["request_id"], catalog);
        assert!(accounts.next().is_none());
        assert!(app.admin_active());
        assert_eq!(app.draft, "keep writing");
    }

    #[test]
    fn admin_default_change_keeps_current_chat_elevated() {
        let (mut app, mut chat, mut accounts) = paired();
        let ctx = app.ctx.clone();
        assert!(app.can_change_access());
        let before = app.prefs;
        app.prefs.set_permission_mode(PermissionMode::Ask);
        app.apply_saved_access(before, false);
        let (id, method, p) = accounts.next().unwrap();
        assert_eq!(method, "permissions");
        assert_eq!(p["scope"], "global");
        assert_eq!(p["mode"], "ask");
        assert!(chat.next().is_none());
        accounts.reply(
            id,
            "permissions",
            Ok(json!({"scope":"global","mode":"ask"})),
        );
        app.receive(&ctx);
        assert!(app.global_permissions_pending.is_none());
        assert_eq!(app.permissions.mode, PermissionMode::FullAccess);
        assert_eq!(app.prefs.permission_mode, PermissionMode::Ask);
        assert_eq!(chat.next().unwrap().1, "capabilities");
        assert!(app.admin_active());
    }

    #[test]
    fn admin_chat_does_not_lose_access_when_saving_defaults_fails() {
        let (mut app, mut chat, mut accounts) = paired();
        let ctx = app.ctx.clone();
        app.sync_global_permissions();
        let (id, method, _) = accounts.next().unwrap();
        accounts.reply(id, &method, Err("Could not save.".into()));
        app.receive(&ctx);
        assert!(app.admin_active() && app.can_change_access());
        assert_eq!(app.approval_mode(), Some(PermissionMode::FullAccess));
        assert!(app.sync_permissions_on_ready && !app.error.is_empty());
        let notice = tr("Could not confirm the new defaults. This chat still has Admin access.");
        assert_eq!(app.error, notice);
        app.permissions.is_override = true;
        app.sync_global_permissions();
        let (id, method, _) = accounts.next().unwrap();
        accounts.reply(id, &method, Err("Could not save.".into()));
        app.receive(&ctx);
        assert_eq!(app.error, notice);
        assert_eq!(app.approval_mode(), Some(PermissionMode::FullAccess));
        // A later successful global save clears the Admin refusal notice.
        app.sync_global_permissions();
        let (id, method, _) = accounts.next().unwrap();
        accounts.reply(
            id,
            &method,
            Ok(json!({"scope":"global","mode":app.prefs.permission_mode.wire_name()})),
        );
        app.receive(&ctx);
        assert!(!app.sync_permissions_on_ready && app.error.is_empty());
        assert_eq!(chat.next().unwrap().1, "capabilities");
        assert!(chat.next().is_none());
    }

    #[test]
    fn account_changes_preserve_the_admin_reference_folder_and_step_limit() {
        let (mut app, mut chat, mut accounts) = paired();
        let ctx = app.ctx.clone();
        app.accounts.info = json!({"steps":37,"reference":{"name":"Texts"}});
        assert!(app.settings(json!({"op":"auto_switch","provider":"fixture","enabled":true})));
        let (id, method, _) = accounts.next().unwrap();
        accounts.reply(
            id,
            &method,
            Ok(json!({
                "steps": 2, "reference":null, "profiles":{"fixture":{"auto_switch":true}}
            })),
        );
        app.receive(&ctx);
        assert_eq!(app.accounts.info["steps"], 37);
        assert_eq!(app.accounts.info["reference"]["name"], "Texts");
        assert_eq!(
            app.accounts.info["profiles"]["fixture"]["auto_switch"],
            true
        );
        assert!(chat.next().is_none());
    }

    #[test]
    fn account_worker_failure_does_not_disconnect_the_admin_chat() {
        let (mut app, mut chat, mut accounts) = paired();
        let ctx = app.ctx.clone();
        app.panel = Some(Panel::Accounts);
        assert!(app.settings(json!({"op":"select_account","provider":"fixture"})));
        assert_eq!(accounts.next().unwrap().2["op"], "select_account");
        accounts.push(Notice::Offline("Connection lost.".into()));
        app.receive(&ctx);
        assert!(app.accounts.request.is_none());
        assert!(app.standard_settings.bridge.is_none());
        assert!(app.admin_active() && app.online);
        assert_eq!(app.draft, "keep writing");
        assert!(chat.next().is_none());
        assert!(app.settings(json!({"op":"steps","steps":25})));
        assert_eq!(chat.next().unwrap().2["op"], "steps");
    }
}

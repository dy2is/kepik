//! A project is an explicit grant on a conversation, never a global chat mode.
//! Stage another daemon and validate its replay before retiring the current one.
use super::*;
use std::collections::HashSet;
use std::path::Path;

mod dialog;
#[cfg(test)]
mod tests;

pub(super) fn scratch_id() -> String {
    format!("@{}", uuid::Uuid::new_v4().simple())
}

/// An unsent draft can remember an explicit selector choice, never a
/// session's permissions, approval, pending operation or daemon binding.
pub(super) struct DraftAccess {
    mode: Option<permissions::PermissionMode>,
    admin_on_send: bool,
}

pub(super) fn folder_name(path: &Path) -> &str {
    path.file_name()
        .and_then(|s| s.to_str())
        .or_else(|| path.to_str())
        .unwrap_or(tr("Project"))
}

pub(super) fn display_path(path: &Path) -> String {
    let path = path.to_string_lossy();
    if cfg!(windows) {
        if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{unc}");
        }
        if let Some(drive) = path
            .strip_prefix(r"\\?\")
            .filter(|p| p.as_bytes().get(1) == Some(&b':'))
        {
            return drive.to_owned();
        }
    }
    path.into_owned()
}

#[derive(Default)]
pub(super) struct Transition {
    proposal: Option<Proposal>,
    pub(super) pending: Option<Pending>,
    pub(super) expected: Option<String>,
    pub(super) refresh_after_attach: bool,
}

#[derive(Clone)]
pub(super) struct Proposal {
    root: Option<PathBuf>,
    destination: Destination,
    back: Option<Panel>,
}

#[derive(Clone)]
enum Destination {
    /// Keep a typed question when adding the first folder.
    Blank { carry: bool },
    /// Selected from the library, including an unsent local draft.
    Resume(String),
    /// Copy the completed prefix of a folderless conversation once.
    Continue(String),
    /// Fork the selected reply on a normal daemon in the same project.
    Branch { source: String, turn: String },
}

pub(super) struct Pending {
    bridge: Bridge,
    plan: Proposal,
    stage: Stage,
    admin: Option<AdminChange>,
    confirmed_stops: HashSet<String>,
}

pub(super) enum AdminChange {
    Enter(Option<Value>),
    Leave(permissions::PermissionMode),
}

impl AdminChange {
    fn idle(snapshot: &Value, sid: &str) -> bool {
        snapshot["running"] == false
            && snapshot["recovery_required"] == false
            && snapshot["view_only"] != true
            && snapshot["session"]["view_only"] != true
            && snapshot["session"]["running"] != true
            && snapshot["pending_gates"]
                .as_array()
                .is_some_and(Vec::is_empty)
            && snapshot["queue"].as_array().is_some_and(|rows| {
                rows.iter().all(|row| {
                    matches!(
                        row["state"].as_str(),
                        Some("injected" | "cancelled" | "promoted" | "expired")
                    )
                })
            })
            && snapshot["permissions"]["session_id"] == sid
    }

    fn accepts(&self, snapshot: &Value, sid: &str) -> bool {
        let p = &snapshot["permissions"];
        Self::idle(snapshot, sid)
            && match self {
                Self::Enter(draft) => {
                    p["administrator"] == true
                        && p["mode"] == "full_access"
                        && (draft.is_none() || fresh_conversation(snapshot))
                }
                Self::Leave(_) => p["administrator"] == false,
            }
    }
}
enum Stage {
    Starting,
    Forking(u64),
    Attaching(u64, String),
}

enum Progress {
    Waiting,
    Activate(Option<Value>),
}

fn incomplete() -> String {
    tr("Incomplete session snapshot.").into()
}

// Creation and attachment are separate RPCs. A successful attach may be a
// valid *existing* conversation. Never auto-send a first draft into one.
pub(super) fn fresh_conversation(snapshot: &Value) -> bool {
    snapshot["running"] == false
        && snapshot["recovery_required"] == false
        && snapshot["view_only"] != true
        && snapshot["session"]["view_only"] != true
        && snapshot["session"]["running"] != true
        && snapshot["live_tail"].as_array().is_some_and(Vec::is_empty)
        && snapshot["replay"]
            .as_array()
            .is_some_and(|events| events.iter().all(|e| e["event"] == "meta"))
        && ["pending_gates", "queue"].iter().all(|key| {
            snapshot
                .get(*key)
                .is_none_or(|rows| rows.as_array().is_some_and(Vec::is_empty))
        })
}

pub(super) fn valid_snapshot(
    snapshot: &Value,
    expected: Option<&str>,
    root: Option<&Path>,
) -> bool {
    let session = &snapshot["session"];
    let Some(sid) = expected.filter(|s| !s.is_empty() && !s.starts_with('@')) else {
        return false;
    };
    session["session_id"] == sid
        && session["model"].is_string()
        && snapshot["attached"] == true
        && snapshot["running"].is_boolean()
        && snapshot["recovery_required"].is_boolean()
        && snapshot["replay"].is_array()
        && snapshot["live_tail"].is_array()
        && session["folderless"] == root.is_none()
        && session["cwd"].as_str().is_some_and(|cwd| match root {
            None => cwd.is_empty(),
            Some(path) => Path::new(cwd) == path,
        })
}

impl Pending {
    fn attach(&mut self, sid: String) -> Result<Progress, String> {
        let id = self.bridge.request("attach", json!({"session_id":sid}))?;
        self.stage = Stage::Attaching(id, sid);
        Ok(Progress::Waiting)
    }

    fn advance(&mut self, notice: Notice) -> Result<Progress, String> {
        match (&self.stage, notice) {
            (_, Notice::Offline(message)) => Err(tr(&message).into()),
            (_, Notice::Frame(_)) => Ok(Progress::Waiting),
            (Stage::Starting, Notice::Ready) => {
                // Ready is emitted only after the paired scope handshake.
                match &self.plan.destination {
                    Destination::Continue(source) => {
                        self.stage = Stage::Forking(
                            self.bridge
                                .request("continue_in_project", json!({"session_id":source}))?,
                        );
                        Ok(Progress::Waiting)
                    }
                    Destination::Branch { source, .. } => self.attach(source.clone()),
                    Destination::Resume(sid) if !sid.starts_with('@') => self.attach(sid.clone()),
                    _ => Ok(Progress::Activate(None)),
                }
            }
            (Stage::Forking(expected), Notice::Response { id, method, result })
                if id == *expected =>
            {
                let source = match &self.plan.destination {
                    Destination::Continue(source) if method == "continue_in_project" => source,
                    Destination::Branch { source, .. } if method == "fork_at_turn" => source,
                    _ => return Err(incomplete()),
                };
                let reply = result?;
                let child = reply["session_id"]
                    .as_str()
                    .filter(|sid| {
                        !sid.is_empty()
                            && *sid != source
                            && !sid.starts_with('@')
                            && reply["source_session_id"] == *source
                    })
                    .ok_or_else(incomplete)?;
                self.attach(child.to_owned())
            }
            (Stage::Attaching(expected, sid), Notice::Response { id, method, result })
                if id == *expected && method == "attach" =>
            {
                let snapshot = result?;
                if !valid_snapshot(&snapshot, Some(sid), self.plan.root.as_deref())
                    || self
                        .admin
                        .as_ref()
                        .is_some_and(|change| !change.accepts(&snapshot, sid))
                {
                    return Err(incomplete());
                }
                if let Destination::Branch { source, turn } = &self.plan.destination {
                    if !AdminChange::idle(&snapshot, sid)
                        || snapshot["permissions"]["administrator"] != false
                    {
                        return Err(incomplete());
                    }
                    if sid == source {
                        // The daemon validates the selected completed turn. Only
                        // the normal connection can create or open the branch.
                        self.stage = Stage::Forking(self.bridge.request(
                            "fork_at_turn",
                            json!({"session_id":source,"turn_id":turn,"boundary":"after"}),
                        )?);
                        return Ok(Progress::Waiting);
                    }
                }
                Ok(Progress::Activate(Some(snapshot)))
            }
            _ => Err(incomplete()),
        }
    }
}

impl Desktop {
    pub(super) fn changing_admin(&self) -> bool {
        self.scope
            .pending
            .as_ref()
            .is_some_and(|p| p.admin.is_some())
    }

    // The attached provider takes precedence over the new-chat default.
    // Older daemons only report the label. Neither describes image input.
    pub(super) fn text_only_connection(&self) -> bool {
        match self.connection_workspace_tools {
            Some(enabled) => !enabled,
            None if self.route.is_empty() || self.route == "Default" => {
                self.accounts.info["default_workspace_tools"] == false
            }
            None => self.route == "Gemini API (text)",
        }
    }

    pub(super) fn folder_capability(&self) -> (&'static str, &[String]) {
        use permissions::PermissionMode;

        if self.text_only_connection() {
            return (
                tr("This connection cannot use file tools or run commands."),
                &[],
            );
        }
        if self.project.is_none() {
            return (
                tr("No folder attached. File access and commands are off."),
                &[],
            );
        }
        if !self.online
            || self.opening.is_some()
            || self.changing_admin()
            || self.permissions.pending.is_some()
            || self.global_permissions_pending.is_some()
        {
            return (tr("Checking access with Kepik…"), &[]);
        }
        if self.access_unconfirmed() || self.permissions.session_id != self.session {
            return (
                tr("Kepik could not confirm this access mode. Check permissions before sending."),
                &[],
            );
        }
        let Some(report) = &self.capabilities_report else {
            return (tr("Checking access with Kepik…"), &[]);
        };
        if !self.tools.iter().any(|a| a == "edit") {
            return (tr("File editing is unavailable."), &self.tools);
        }
        let default = match report["effects_posture"].as_str() {
            Some("staged") => PermissionMode::Ask,
            Some("project") => PermissionMode::Auto,
            Some("machine") => PermissionMode::FullAccess,
            _ => return (tr("File editing is unavailable."), &[]),
        };
        // The daemon reports tools for its launch/default posture, without
        // the attached session's override. Never advertise those tools as
        // available to an overridden chat, or a draft choice as a grant.
        let (mode, tools): (_, &[String]) = if self.permissions.is_override {
            if self.session.is_empty() {
                return (self.permissions.mode.label(), &[]);
            }
            (self.permissions.mode, &[])
        } else {
            (default, &self.tools)
        };
        let summary = match mode {
            PermissionMode::Ask => mode.description(),
            PermissionMode::FullAccess => {
                tr("Kepik can read and change files in other local folders.")
            }
            PermissionMode::Auto => tr(
                "Kepik can read and change files inside this folder without asking for each edit.",
            ),
        };
        (summary, tools)
    }

    pub(super) fn can_navigate(&self) -> bool {
        self.online && !self.locked() && self.accounts.request.is_none()
    }

    pub(super) fn can_switch_in_scope(&self) -> bool {
        self.online
            && !self.controls_locked()
            && self.accounts.request.is_none()
            && !(self.elevation.paired() && self.conversation.busy())
    }

    // A normal daemon can keep working on other chats in this project.
    // A paired administrator daemon is bound to its original conversation.
    fn keep_running_in_scope(&self) -> bool {
        !self.elevation.paired() && (self.conversation.busy() || self.library.has_running())
    }

    pub(super) fn can_start_conversation(&self) -> bool {
        let available = if self.keep_running_in_scope() {
            self.project.is_some() && self.can_switch_in_scope()
        } else {
            self.can_navigate()
        };
        available
            && (!self.session.is_empty()
                || !self.draft.is_empty()
                || !self.attachments.is_empty()
                || self.explicit_project().is_some())
    }

    pub(super) fn can_carry_draft(&self) -> bool {
        self.pending_override.is_none()
            && self.override_note_inflight.is_none()
            && !self.override_indeterminate_block
    }

    // The library needs a searchable title even for an attachment-only draft.
    // Keep that display label out of the actual prompt.
    pub(super) fn sync_library_drafts(&mut self) {
        if self
            .draft_details
            .values()
            .all(|d| d.attachments.is_empty())
        {
            self.library.sync_drafts(&self.drafts, &self.draft_scopes);
            return;
        }
        let mut labels = self.drafts.clone();
        for (id, details) in &self.draft_details {
            if let Some(first) = details.attachments.first() {
                let label = labels.entry(id.clone()).or_default();
                if label.trim().is_empty() {
                    label.clone_from(&first.name);
                }
            }
        }
        self.library.sync_drafts(&labels, &self.draft_scopes);
    }

    fn draft_access(&self) -> Option<DraftAccess> {
        if !self.session.is_empty()
            || !self.permissions.session_id.is_empty()
            || self.permissions.pending.is_some()
            || self.global_permissions_pending.is_some()
            || !self.permissions.error.is_empty()
            || self.elevation.blocking()
            || self.elevation.is_elevated()
            || (!self.permissions.is_override && self.elevation.on_send.is_none())
        {
            return None;
        }
        let admin_on_send = self.elevation.on_send == Some(true);
        Some(DraftAccess {
            mode: (self.permissions.is_override || !admin_on_send).then_some(self.permissions.mode),
            admin_on_send,
        })
    }

    fn switch_draft(&mut self, id: &str, project: Option<PathBuf>, carry: bool) {
        let key = if self.session.is_empty() {
            self.scratch.clone()
        } else {
            self.session.clone()
        };
        if id == key.as_str() && project == self.project {
            return;
        }
        let access = self.draft_access();
        self.elevation.detach();
        self.report_pending = None;
        self.edit_warning = None;
        // A note or an uncertain delivery belongs only to its original
        // session. Do not copy it into a new conversation as a plain prompt.
        let carry = carry
            && self.can_carry_draft()
            && !self.drafts.contains_key(id)
            && !self.draft_details.contains_key(id)
            && (self.attachments.is_empty() || self.project == project);
        self.close_preview();
        self.pending_override = None;
        self.override_indeterminate_block = false;
        self.override_note_inflight = None;
        let restore = if !carry {
            if !self.draft.is_empty() || !self.attachments.is_empty() {
                self.draft_scopes.insert(key.clone(), self.project.clone());
                if self.editor.expanded || !self.attachments.is_empty() || access.is_some() {
                    self.draft_details.insert(
                        key.clone(),
                        DraftDetails {
                            attachments: std::mem::take(&mut self.attachments),
                            expanded: self.editor.expanded,
                            access,
                        },
                    );
                }
                self.drafts.insert(key, std::mem::take(&mut self.draft));
            }
            let details = self.draft_details.remove(id).unwrap_or_default();
            self.attachments = details.attachments;
            self.draft = self.drafts.remove(id).unwrap_or_default();
            let same_scope = self.draft_scopes.remove(id).as_ref() == Some(&project);
            self.editor = Default::default();
            if details.expanded {
                // In the expanded editor Enter is always a line break.
                self.editor.toggle();
            }
            details.access.filter(|_| same_scope && id.starts_with('@'))
        } else {
            self.editor.clear_cache();
            access
        };
        if id.is_empty() || id.starts_with('@') {
            self.reset_permissions(carry);
            if let Some(choice) = restore {
                self.elevation.on_send = Some(choice.admin_on_send);
                if let Some(mode) = choice.mode {
                    self.permissions.mode = mode;
                    self.permissions.is_override = true;
                }
            }
            self.session.clear();
            self.scratch = if id.is_empty() {
                scratch_id()
            } else {
                id.to_owned()
            };
        } else {
            self.session = id.to_owned();
        }
        self.project = project;
        self.sync_library_drafts();
    }

    pub(super) fn accept_snapshot(
        &mut self,
        snapshot: &Value,
        project: Option<PathBuf>,
        carry: bool,
    ) {
        let session = &snapshot["session"];
        self.switch_draft(session["session_id"].as_str().unwrap(), project, carry);
        self.model = session["model"].as_str().unwrap_or_default().into();
        self.route = snapshot["connection_name"]
            .as_str()
            .unwrap_or_default()
            .into();
        self.connection_workspace_tools = snapshot["connection_workspace_tools"].as_bool();
        self.custom_route = snapshot["custom_provider_id"].as_str().map(str::to_owned);
        self.effort = effort::Effort::from_snapshot(&snapshot["reasoning"]);
        self.inputs = snapshot["composer"]["inputs"].clone();
        self.permissions = permissions::SessionPermissions::from_snapshot(
            &snapshot["permissions"],
            self.prefs.permission_mode,
        );
        self.threads.attached(&self.session);
        self.conversation.share_thumbnails(&self.thumbnails);
        let follow_up_warning = self.reconcile_follow_up(snapshot);
        self.conversation
            .restore_folds(&self.session, self.folds.choices(&self.session));
        self.conversation.attach(snapshot);
        // A reload on the same worker keeps the original report request.
        if self.report_pending.is_some() {
            self.conversation.report_requested();
        }
        if self.library.is_running(&self.session) != self.conversation.busy() {
            let sid = self.session.clone();
            self.library.set_running(&sid, self.conversation.busy());
        }
        self.review = if self.project.is_some() {
            review::Review::from_snapshot(snapshot)
        } else {
            None
        };
        self.conversation.project_review = self.review.is_some();
        // An actor may still be settling after the terminal frame. Reload
        // before offering recovery or allowing a resubmission.
        self.override_indeterminate_block = snapshot["recovery_required"] == true
            && snapshot["running"] == true
            && !self.conversation.busy();
        self.reconcile_stop();
        self.focus = self.panel.is_none();
        self.error = self
            .edit_warning
            .take()
            .filter(|(sid, _)| sid == &self.session)
            .map(|(_, warning)| warning)
            .or(follow_up_warning)
            .unwrap_or_default();
        self.reveal_match();
        if self.override_indeterminate_block {
            self.error = tr("Reload the conversation before reviewing this turn.").into();
        }
    }

    pub(super) fn new_conversation(&mut self, ctx: &Context) {
        if !self.can_start_conversation() {
            return;
        }
        if self.keep_running_in_scope() {
            if self.conversation.busy() {
                self.library.set_running(&self.session, true);
            }
            self.activate_blank(&scratch_id(), self.project.clone(), false);
            self.refresh_sessions();
        } else {
            self.local_space(ctx, false);
        }
    }

    fn local_space(&mut self, ctx: &Context, carry: bool) {
        if !self.can_navigate() {
            return;
        }
        let Ok(path) = spaces::create() else {
            self.panel = None;
            self.error = tr("Conversation storage unavailable.").into();
            return;
        };
        let destination = if carry && !self.session.is_empty() {
            Destination::Continue(self.session.clone())
        } else {
            Destination::Blank { carry }
        };
        self.begin_scope(
            ctx,
            Proposal {
                root: Some(path),
                destination,
                back: self.panel,
            },
        );
    }

    pub(super) fn change_project(&mut self, ctx: &Context) {
        if !self.can_navigate() {
            return;
        }
        let mut picker = rfd::FileDialog::new().set_title(tr("Open a folder for Kepik"));
        if let Some(path) = self.project.as_ref() {
            picker = picker.set_directory(path);
        }
        if let Some(path) = picker.pick_folder() {
            self.propose_folder(path);
            ctx.request_repaint();
        }
    }

    fn propose_folder(&mut self, path: PathBuf) {
        if !self.can_navigate() {
            return;
        }
        let Some(path) = path
            .canonicalize()
            .ok()
            .filter(|p| p.is_dir() && p.to_str().is_some())
        else {
            self.error = tr("Project unavailable.").into();
            self.panel = None;
            return;
        };
        if self.project.as_ref() == Some(&path) {
            self.panel = None;
            self.focus = true;
            return;
        }
        let carry = self.project.is_none()
            || (self.explicit_project().is_none()
                && self.session.is_empty()
                && !self.draft.contains("attachments-")
                && self.attachments.is_empty());
        let destination = if carry && !self.session.is_empty() {
            if let Some(reason) = self.conversation.blocked_reason() {
                self.error = reason.into();
                self.panel = None;
                return;
            }
            Destination::Continue(self.session.clone())
        } else {
            Destination::Blank { carry }
        };
        self.scope.proposal = Some(Proposal {
            root: Some(path),
            destination,
            back: self.panel,
        });
        self.panel = Some(Panel::Grant);
    }

    pub(super) fn resume(&mut self, ctx: &Context, id: &str, root: Option<PathBuf>) {
        if !id.is_empty()
            && root == self.project
            && id == self.session
            && (self.threads.inspecting() || self.conversation.busy())
            && (self.library.reveal.is_none() || !self.can_navigate())
        {
            // Return to the attached transcript without interrupting a live
            // reply. A search result can target an earlier message in it.
            self.threads.root();
            self.threads.expand_on_attach = None;
            self.reveal_match();
            self.panel = None;
            self.focus = true;
            return;
        }
        if id.is_empty() || (id.starts_with('@') && self.draft_scopes.get(id) != Some(&root)) {
            self.threads.expand_on_attach = None;
            self.library.reveal = None;
            return;
        }
        if root == self.project && self.elevation.paired() && id != self.session {
            // Same folder does not mean same authority. Reconnect through a
            // normal daemon even for two chats in the same project.
            if self.can_navigate() {
                self.begin_scope(
                    ctx,
                    Proposal {
                        root,
                        destination: Destination::Resume(id.to_owned()),
                        back: self.panel,
                    },
                );
            }
            return;
        }
        if root == self.project {
            if !self.can_switch_in_scope() {
                self.threads.expand_on_attach = None;
                self.library.reveal = None;
                return;
            }
            self.panel = None;
            if id == self.session {
                // Another window may have completed or edited the selected
                // turn since this window attached. Keep the local draft and
                // reveal against the new snapshot exactly once.
                if self.library.reveal.is_some() || self.conversation.blocked() {
                    self.attach(id);
                } else {
                    self.focus = true;
                }
            } else {
                if self.conversation.busy() && !self.session.is_empty() {
                    let prev = self.session.clone();
                    self.library.set_running(&prev, true);
                }
                if id.starts_with('@') {
                    self.activate_blank(id, root, false);
                    self.refresh_sessions();
                } else {
                    self.attach(id);
                }
            }
            return;
        }
        if !self.can_navigate() || self.library.has_running() {
            self.threads.expand_on_attach = None;
            self.library.reveal = None;
            return;
        }
        let plan = Proposal {
            root,
            destination: Destination::Resume(id.to_owned()),
            back: self.panel,
        };
        if plan.root.as_deref().is_some_and(|p| !spaces::verified(p)) {
            // Search metadata only proposes a scope. Never access a journal's cwd
            // merely to draw search results, including UNC or removable drives.
            self.scope.proposal = Some(plan);
            self.panel = Some(Panel::Grant);
        } else {
            self.begin_scope(ctx, plan);
        }
    }

    fn begin_scope(&mut self, ctx: &Context, plan: Proposal) {
        if !self.can_navigate() {
            return;
        }
        // A folderless conversation can also switch workers via Continue
        // with tools, normally without a folder selection dialog.
        if self.library.has_background_running(&self.session)
            && plan.root.is_some()
            && plan.root != self.project
        {
            self.scope.proposal = Some(plan);
            self.panel = Some(Panel::Grant);
            return;
        }
        self.stage_scope(ctx, plan, HashSet::new());
    }

    fn stage_scope(&mut self, ctx: &Context, plan: Proposal, confirmed_stops: HashSet<String>) {
        self.panel = None;
        self.error.clear();
        self.scope.pending = Some(Pending {
            bridge: Bridge::open(plan.root.clone(), ctx.clone(), self.launch_prefs()),
            plan,
            stage: Stage::Starting,
            admin: None,
            confirmed_stops,
        });
        ctx.request_repaint();
    }

    fn branch_source_active(&self, source: &str, root: Option<&Path>) -> bool {
        self.elevation.paired()
            && self.admin_active()
            && self.project.is_some()
            && self.project.as_deref() == root
            && self.session == source
            && self.conversation.session_id() == source
            && !self.conversation.busy()
            && !self.conversation.blocked()
    }

    fn branch_plan(&self, turn: String) -> Option<Proposal> {
        if turn.is_empty() || !self.branch_source_active(&self.session, self.project.as_deref()) {
            return None;
        }
        Some(Proposal {
            root: self.project.clone(),
            destination: Destination::Branch {
                source: self.session.clone(),
                turn,
            },
            back: None,
        })
    }

    pub(super) fn branch_from_admin(&mut self, ctx: &Context, turn: String) {
        let Some(plan) = self.branch_plan(turn) else {
            self.error = tr("Could not open this branch.").into();
            return;
        };
        self.begin_scope(ctx, plan);
    }

    pub(super) fn can_change_chat_admin(&self) -> bool {
        self.can_navigate()
            && !self.library.has_running()
            && self.can_carry_draft()
            && !self.session.is_empty()
            && !self.conversation.blocked()
            && self.edit_draft.is_none()
            && !self.threads.inspecting()
            && self.session == self.conversation.session_id()
    }

    /// Work that the user can finish or remove before Admin starts or ends.
    /// The new daemon would refuse the handoff only after the Windows prompt.
    pub(super) fn admin_change_blocker(&self) -> Option<String> {
        if let Some(title) = self.library.background_title(&self.session) {
            return Some(
                tr("Wait for the reply in “{}” to finish before changing access.")
                    .replace("{}", &title),
            );
        }
        (!self.conversation.busy() && self.conversation.queue.has_waiting())
            .then(|| tr("Remove the queued message before changing access.").into())
    }

    pub(super) fn begin_admin_change(&mut self, ctx: &Context, change: AdminChange) {
        if let Some(reason) = self.admin_change_blocker() {
            self.error = reason;
            return;
        }
        if !self.can_change_chat_admin() {
            self.error =
                tr("Wait for the current operation to finish before changing access.").into();
            return;
        }
        let Some(root) = self.project.clone() else {
            return;
        };
        let sid = self.session.clone();
        let bridge = match &change {
            AdminChange::Enter(_) if !self.elevation.paired() => {
                Bridge::administrator(root.clone(), ctx.clone(), self.launch_prefs(), sid.clone())
            }
            AdminChange::Leave(_) if self.elevation.paired() => {
                Bridge::open(Some(root.clone()), ctx.clone(), self.launch_prefs())
            }
            _ => return,
        };
        self.panel = None;
        self.error.clear();
        self.scope.pending = Some(Pending {
            plan: Proposal {
                root: Some(root),
                destination: Destination::Resume(sid),
                back: None,
            },
            bridge,
            stage: Stage::Starting,
            admin: Some(change),
            confirmed_stops: HashSet::new(),
        });
        ctx.request_repaint();
    }

    pub(super) fn activate_blank(&mut self, id: &str, root: Option<PathBuf>, carry: bool) {
        self.switch_draft(id, root, carry);
        self.model.clear();
        self.route.clear();
        self.connection_workspace_tools = None;
        self.custom_route = None;
        self.effort = Default::default();
        self.inputs = Value::Null;
        self.conversation = Default::default();
        self.conversation.share_thumbnails(&self.thumbnails);
        self.threads = Default::default();
        self.review = None;
        self.library.reveal = None;
        self.focus = true;
        self.error.clear();
        self.panel = None;
    }

    fn activate_scope(&mut self, pending: Pending, snapshot: Option<Value>) {
        let Proposal {
            root, destination, ..
        } = pending.plan;
        std::mem::replace(&mut self.bridge, pending.bridge).retire();
        self.standard_settings.retire();
        // Request IDs belong to one worker. Do not associate a late reply with
        // a request made to the previous daemon, even when both use ID 1.
        self.scope = Transition::default();
        self.accounts = Default::default();
        self.picker = Default::default();
        self.model_switch = None;
        self.from_picker = false;
        self.tools.clear();
        self.capabilities_report = None;
        self.sessions.clear();
        self.effort = Default::default();
        self.inputs = Value::Null;
        self.submitting = None;
        self.opening = None;
        self.send_on_attach = false;
        self.carry_draft = false;
        self.edit_draft = None;
        self.report_pending = None;
        self.stops.clear();
        self.close_preview();
        self.online = true;
        self.offline = false;
        self.library.reset_requests();
        if let Some(snapshot) = snapshot {
            let carry = matches!(destination, Destination::Continue(_));
            self.accept_snapshot(&snapshot, root, carry);
        } else {
            match destination {
                Destination::Blank { carry } => self.activate_blank("", root, carry),
                Destination::Resume(id) => self.activate_blank(&id, root, false),
                Destination::Continue(_) | Destination::Branch { .. } => {
                    unreachable!("a copy always needs a snapshot")
                }
            }
        }
        self.refresh_connection();
        self.refresh_sessions();
        match pending.admin {
            Some(AdminChange::Enter(draft)) => {
                self.elevation.bind(&self.session);
                if let Some(sent) = draft {
                    self.submit_permission_draft(sent);
                }
            }
            Some(AdminChange::Leave(mode)) => {
                self.elevation.detach();
                self.set_session_permission_mode(mode);
            }
            None => {}
        }
        // Another daemon may still hold the old default. Ask this one too.
        if self.default_access_refused() {
            self.sync_global_permissions();
        }
    }

    pub(super) fn poll_scope(&mut self, ctx: &Context) {
        let Some(mut pending) = self.scope.pending.take() else {
            return;
        };
        if let Destination::Branch { source, .. } = &pending.plan.destination {
            if !self.branch_source_active(source, pending.plan.root.as_deref()) {
                pending.bridge.retire();
                self.error = tr("Could not open this branch.").into();
                return;
            }
        }
        for _ in 0..64 {
            let Some(notice) = pending.bridge.poll() else {
                self.scope.pending = Some(pending);
                return;
            };
            match pending.advance(notice) {
                Ok(Progress::Waiting) => {}
                Ok(Progress::Activate(snapshot)) => {
                    // The former daemon drains all of its actors on retirement.
                    // Let completed replies disappear, but never interrupt a
                    // conversation that started after the folder confirmation.
                    if self.conversation.busy()
                        || self
                            .library
                            .background_sessions(&self.session)
                            .any(|id| !pending.confirmed_stops.contains(id))
                    {
                        pending.bridge.retire();
                        self.threads.expand_on_attach = None;
                        self.library.reveal = None;
                        self.error =
                            tr("Another reply started. Kepik kept the current workspace open.")
                                .into();
                        self.focus = true;
                        self.refresh_sessions();
                        return;
                    }
                    if pending.admin.is_some()
                        && (!self.online
                            || self.project != pending.plan.root
                            || snapshot
                                .as_ref()
                                .is_none_or(|s| s["session"]["session_id"] != self.session))
                    {
                        pending.bridge.retire();
                        self.error = incomplete();
                        return;
                    }
                    panels::clear_key_field(ctx);
                    self.activate_scope(pending, snapshot);
                    ctx.request_repaint();
                    return;
                }
                Err(message) => {
                    pending.bridge.retire();
                    self.threads.expand_on_attach = None;
                    self.library.reveal = None;
                    self.error = message;
                    self.focus = true;
                    // If the continuation succeeded before a lost reply,
                    // make that new journal discoverable. Never retry a fork.
                    if self.online {
                        self.refresh_sessions();
                    }
                    return;
                }
            }
        }
        self.scope.pending = Some(pending);
        ctx.request_repaint();
    }
}

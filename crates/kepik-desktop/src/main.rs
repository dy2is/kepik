#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
//! Conversations run on the local daemon. Projects are optional, explicit grants.
mod agent_mark;
mod agent_threads;
mod attachments;
mod bridge;
mod chrome;
mod preferences;
use preferences::{prefs_path, tr, Preferences};
#[cfg(any(windows, target_os = "linux", target_os = "macos", test))]
mod cadence;
mod conversation;
pub mod design;
mod edit_recovery;
mod editor;
mod effort;
mod elevation;
mod emoji;
mod follow_up;
#[cfg(test)]
mod frame_tests;
mod illustration;
mod imports;
mod keys;
mod library;
mod models;
mod panels;
mod permissions;
mod reasoning_folds;
mod recovery;
mod report;
mod review;
mod scope;
mod spaces;
mod standard_settings;
mod system_theme;
mod updates;
#[cfg(windows)]
mod window_corners;
mod workspace;

use bridge::{Bridge, Notice};
use conversation::Conversation;
#[cfg(test)]
use design::fonts;
use design::Theme;
use egui::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn main() -> eframe::Result {
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    use cadence::run as run_native;
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    use eframe::run_native;
    let argument = std::env::args_os().nth(1);
    let prefs: Preferences = prefs_path()
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let project = initial_project(argument);
    let icon = IconData {
        rgba: include_bytes!(concat!(env!("OUT_DIR"), "/mark.rgba")).to_vec(),
        width: 128,
        height: 128,
    };
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_app_id("Kepik")
            .with_decorations(false)
            .with_icon(icon)
            .with_inner_size([1230., 810.])
            .with_min_inner_size([460., 530.]),
        ..Default::default()
    };
    run_native(
        "Kepik",
        options,
        Box::new(move |cc| {
            #[cfg(windows)]
            window_corners::apply(cc);
            let mut app = Desktop::open(&cc.egui_ctx, project, prefs);
            app.elevation = elevation::State::startup();
            Ok(Box::new(AppShell(Some(app))))
        }),
    )
}

struct AppShell(Option<Desktop>);

impl eframe::App for AppShell {
    fn raw_input_hook(&mut self, ctx: &Context, input: &mut RawInput) {
        let Some(lost) = input
            .events
            .iter()
            .rposition(|e| matches!(e, Event::WindowFocused(false)))
        else {
            return;
        };
        // The native window can lose capture before a release arrives.
        // Cancel the old gesture before egui resolves this batch against
        // last frame's widgets. Keep keyboard and subsequent pointer input.
        // Preserve a completed click that reached us just before focus left.
        let pending = input.events[..lost].iter().rev().find_map(|e| match e {
            Event::PointerButton { pressed, .. } => Some(*pressed),
            _ => None,
        });
        if !pending.unwrap_or_else(|| ctx.input(|i| i.pointer.any_down())) {
            input.events.insert(lost, Event::PointerGone);
            return;
        }
        let held = ctx.is_using_pointer();
        ctx.stop_dragging();
        ctx.input_mut(|i| i.pointer = Default::default());
        let mut index = 0;
        input.events.retain(|e| {
            index += 1;
            index > lost
                || !matches!(
                    e,
                    Event::PointerMoved(_)
                        | Event::PointerButton { .. }
                        | Event::PointerGone
                        | Event::MouseMoved(_)
                )
        });
        // A new press can already be in this pass. Retire the cached
        // interaction first. No button is held, so this cannot click.
        if held {
            if let Some((
                i,
                Event::PointerButton {
                    pos,
                    button,
                    pressed: true,
                    modifiers,
                },
            )) = input
                .events
                .iter()
                .enumerate()
                .find(|(_, e)| matches!(e, Event::PointerButton { .. }))
            {
                input.events.insert(
                    i,
                    Event::PointerButton {
                        pos: *pos,
                        button: *button,
                        modifiers: *modifiers,
                        pressed: false,
                    },
                );
            }
        }
    }

    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        if let Some(app) = &mut self.0 {
            app.update(ctx, frame);
        }
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        if let Some(mut app) = self.0.take() {
            let mut updates = std::mem::take(&mut app.updates);
            // Drop Desktop (and thus its Bridge) and join any previously
            // retired bridges so every kepik-daemon.exe drains and exits
            // cleanly before KepikSetup.exe launches.
            drop(app);
            Bridge::join_retired();
            updates.finish();
        }
    }
}

/// Only an explicit directory argument can grant file access on launch.
/// In particular, ignore the installer/shortcut's inherited working directory.
fn initial_project(argument: Option<std::ffi::OsString>) -> Option<PathBuf> {
    argument
        .filter(|arg| !arg.is_empty())
        .map(PathBuf::from)
        .and_then(|path| path.canonicalize().ok())
        .filter(|path| path.is_dir())
}
#[derive(PartialEq, Eq, Hash, Clone, Copy, Debug)]
enum Panel {
    Models,
    Settings,
    Accounts,
    Display,
    Chat,
    Project,
    Keys,
    Updates,
    Help,
    Effort,
    History,
    Folder,
    Grant,
    Review,
    Rename,
    Usage,
    Exit,
}
impl Panel {
    pub(crate) fn is_popover(self) -> bool {
        matches!(self, Self::Folder | Self::Models | Self::Effort)
    }
}
#[derive(Default)]
struct Accounts {
    /// Said again once the refreshed provider list arrives.
    unsettled: Option<&'static str>,
    info: Value,
    filter: u8,
    query: String,
    provider: String,
    catalog: bool,
    models: Vec<Value>,
    entry: Option<Entry>,
    watch: panels::CatalogWatch,
    edits: models::Edits,
    message: String,
    request: Option<(u64, String)>,
    switch_origin: Option<Panel>,
}
enum Entry {
    Provider(Box<panels::ProviderDraft>),
    Key(String),
    Model(String),
    /// What the named model accepts.
    Facts(String),
    Confirm {
        op: &'static str,
        account_id: Option<String>,
        label: String,
    },
}

struct PendingStop {
    request: u64,
    turn: Option<String>,
}

struct Desktop {
    elevation: elevation::State,
    ctx: Context,
    standard_settings: standard_settings::Worker,
    updates: updates::Updates,
    project: Option<PathBuf>,
    scope: scope::Transition,
    library: library::Library,
    prefs: Preferences,
    theme: Theme,
    system: system_theme::SystemTheme,
    seed: Color32,
    system_dark: bool,
    carry_draft: bool,
    bridge: Bridge,
    online: bool,
    offline: bool,
    sessions: Vec<Value>,
    session: String,

    model: String,
    route: String,
    connection_workspace_tools: Option<bool>,
    custom_route: Option<String>,
    tools: Vec<String>,
    /// Last daemon capabilities report (sandbox/posture truth); the
    /// settings panel renders applied state from this, not from prefs.
    capabilities_report: Option<Value>,
    conversation: Conversation,
    folds: reasoning_folds::Folds,
    threads: agent_threads::Inspector,
    editor: editor::Editor,
    draft: String,
    drafts: BTreeMap<String, String>,
    draft_scopes: BTreeMap<String, Option<PathBuf>>,
    scratch: String,
    attachments: Vec<attachments::Attachment>,
    draft_details: BTreeMap<String, DraftDetails>,
    preview_attachment: Option<attachments::Attachment>,
    preview_remote: Option<attachments::RemotePreview>,
    thumbnails: attachments::ThumbnailCache,
    focus: bool,
    panel: Option<Panel>,
    outgoing: Option<panels::Outgoing>,
    panel_paint: Option<panels::Outgoing>,
    // A committed change outlives the picker, unlike its catalog request.
    model_switch: Option<u64>,
    archived: Option<String>,
    accounts: Accounts,
    picker: models::Picker,
    from_picker: bool,
    sheet: keys::Sheet,
    effort: effort::Effort,
    /// What the model in use accepts, from the daemon. Null when unknown.
    inputs: Value,
    permissions: permissions::SessionPermissions,
    global_permissions_pending: Option<u64>,
    sync_permissions_on_ready: bool,
    advanced_access_open: bool,
    /// Last painted trigger rects for anchored composer popovers (`+`, Model, Effort).
    pub(crate) folder_anchor: Option<Rect>,
    pub(crate) model_anchor: Option<Rect>,
    pub(crate) effort_anchor: Option<Rect>,
    /// Prevent click-outside dismissal on the same frame a trigger toggled a popover.
    pub(crate) popover_toggled: bool,
    importing: Option<spaces::Import>,
    error: String,
    review: Option<review::Review>,
    opening: Option<u64>,
    /// The socket changed while another conversation was opening. The one on
    /// screen needs a new snapshot if that fails.
    reload_after_opening: bool,
    submitting: Option<u64>,
    follow_up: Option<follow_up::Pending>,
    handled_follow_ups: BTreeMap<String, std::collections::BTreeSet<String>>,
    pending_override: Option<PendingOverride>,
    /// An indeterminate chat/override ack leaves the draft intact.
    /// Reattach before another submit can accidentally spend it twice.
    override_indeterminate_block: bool,
    /// Note text of an in-flight note-lane override, so its composer
    /// draft is cleared only on an accepted ack.
    override_note_inflight: Option<String>,
    send_on_attach: bool,
    edit_draft: Option<edit_recovery::PendingEdit>,
    edit_warning: Option<(String, String)>,
    stops: BTreeMap<String, PendingStop>,
    /// The one correlated `report` request. Nothing else is sent while it
    /// holds, and no URL exists until the daemon answers it.
    report_pending: Option<u64>,
    close: bool,
}
/// Window-local state that follows an unsent draft. The editor's selection
/// and undo history already belong to its own widget ID.
#[derive(Default)]
struct DraftDetails {
    attachments: Vec<attachments::Attachment>,
    expanded: bool,
    access: Option<scope::DraftAccess>,
}

/// An armed operator-note override: the next composer submission is
/// sent as the operator note of the override instead of a plain chat.
/// Manual at every step — nothing auto-retries.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PendingOverride {
    /// Session the lane was armed in. Any real session change disarms
    /// it; a same-session reattach (reconnect/suspend) preserves it.
    session: String,
    turn: String,
}

impl Desktop {
    fn open(ctx: &Context, project: Option<PathBuf>, prefs: Preferences) -> Self {
        let project = project.or_else(|| spaces::create().ok());
        prefs.apply(ctx);
        let bridge = Bridge::open(project.clone(), ctx.clone(), Bridge::launch_prefs(&prefs));
        let mut app = Self::with_bridge(ctx, project, bridge, prefs);
        if app.project.is_none() {
            app.error = tr("Conversation storage unavailable.").into();
        }
        app.library.load_marks(prefs_path());
        app.folds = reasoning_folds::Folds::load(prefs_path());
        app
    }

    pub(crate) fn launch_prefs(&self) -> bridge::LaunchPrefs {
        let mut prefs = bridge::LaunchPrefs::from_prefs(&self.prefs);
        if self.sync_permissions_on_ready {
            prefs.pending_mode = Some(self.prefs.permission_mode);
            if self.prefs.permission_mode == permissions::PermissionMode::Auto {
                prefs.exec_net_full = Some(self.prefs.allow_network_in_auto);
            }
        }
        prefs
    }

    fn can_change_access(&self) -> bool {
        !self.locked()
            && self.can_carry_draft()
            && (self.offline || (self.online && self.accounts.request.is_none()))
    }

    /// Only idle connections can be replaced. Discard old capability and
    /// request IDs immediately, keeping the visible conversation and editor.
    fn restart_bridge(&mut self, ctx: &Context) {
        self.reset_connection();
        self.standard_settings.retire();
        self.bridge
            .relaunch(self.project.clone(), ctx.clone(), self.launch_prefs());
    }

    fn reset_connection(&mut self) {
        self.elevation.disconnect(self.session.is_empty());
        // Ready only authenticates the replacement socket. Keep the draft
        // and transcript, but wait for this socket's own session replay.
        self.conversation.offline();
        self.review = None;
        self.threads = Default::default();
        self.stops.clear();
        self.capabilities_report = None;
        self.tools.clear();
        self.accounts.request = None;
        self.accounts.edits = Default::default();
        self.model_switch = None;
        if let Some(info) = self.accounts.info.as_object_mut() {
            info.remove("reference");
        }
        self.library.reset_requests();
        self.scope.expected = None;
        self.scope.refresh_after_attach = false;
        self.permissions.pending = None;
        if self.global_permissions_pending.take().is_some() {
            // Preserve an in-flight global sync across resets so a dropped
            // default update is retried on the next Ready.
            self.sync_permissions_on_ready = true;
        }
        self.report_pending = None;
        if let Some(remote) = &mut self.preview_remote {
            remote.cancel_pending();
        }
        self.online = false;
        self.offline = false;
        self.send_on_attach = false;
        self.carry_draft = false;
        self.error.clear();
    }

    fn with_bridge(
        ctx: &Context,
        project: impl Into<Option<PathBuf>>,
        bridge: Bridge,
        prefs: Preferences,
    ) -> Self {
        let seed = Color32::from_rgb(112, 76, 185);
        let system_dark = ctx.system_theme() == Some(egui::Theme::Dark);
        let theme = prefs.theme(seed, system_dark);
        theme.apply(ctx);
        Self {
            elevation: Default::default(),
            ctx: ctx.clone(),
            standard_settings: Default::default(),
            updates: updates::Updates::for_installation(),
            project: project.into(),
            scope: Default::default(),
            library: Default::default(),
            prefs,
            theme,
            bridge,
            system: Default::default(),
            seed,
            system_dark,
            carry_draft: false,
            online: false,
            offline: false,
            sessions: vec![],
            session: String::new(),
            model: String::new(),
            route: String::new(),
            connection_workspace_tools: None,
            custom_route: None,
            tools: vec![],
            capabilities_report: None,
            conversation: Conversation::default(),
            folds: Default::default(),
            threads: Default::default(),
            editor: Default::default(),
            draft: String::new(),
            drafts: BTreeMap::new(),
            draft_scopes: BTreeMap::new(),
            scratch: scope::scratch_id(),
            attachments: Vec::new(),
            draft_details: BTreeMap::new(),
            preview_attachment: None,
            preview_remote: None,
            thumbnails: Default::default(),
            focus: true,
            panel: None,
            outgoing: None,
            panel_paint: None,
            model_switch: None,
            archived: None,
            accounts: Accounts::default(),
            picker: models::Picker::default(),
            from_picker: false,
            sheet: Default::default(),
            effort: Default::default(),
            inputs: Value::Null,
            permissions: permissions::SessionPermissions::with_default(prefs.permission_mode),
            global_permissions_pending: None,
            sync_permissions_on_ready: false,
            advanced_access_open: false,
            folder_anchor: None,
            model_anchor: None,
            effort_anchor: None,
            popover_toggled: false,
            importing: None,
            error: String::new(),
            review: None,
            opening: None,
            reload_after_opening: false,
            submitting: None,
            follow_up: None,
            handled_follow_ups: BTreeMap::new(),
            pending_override: None,
            override_indeterminate_block: false,
            override_note_inflight: None,
            send_on_attach: false,
            edit_draft: None,
            edit_warning: None,
            stops: BTreeMap::new(),
            report_pending: None,
            close: false,
        }
    }
    fn project_name(&self) -> &str {
        if self.project.as_deref().is_some_and(spaces::managed) {
            return tr("Conversation files");
        }
        self.project
            .as_deref()
            .map(scope::folder_name)
            .unwrap_or(tr("No folder attached"))
    }
    fn request(&mut self, method: &str, params: Value) -> Option<u64> {
        let result = if self.elevation.paired() && self.standard_settings.handles(method, &params) {
            self.standard_settings
                .request(&self.ctx, &self.bridge, method, params)
        } else {
            self.bridge.request(method, params)
        };
        match result {
            Ok(id) => Some(id),
            Err(e) => {
                self.error = e;
                None
            }
        }
    }
    /// Dispatch a settings RPC. Returns false when nothing was sent
    /// (another request already in flight, locked, or no bridge), so
    /// callers that accept user clicks can say so instead of going quiet.
    fn settings(&mut self, mut params: Value) -> bool {
        if self.accounts.request.is_some() {
            return false;
        }
        if params["op"] == "start" && !self.session.is_empty() {
            if self.locked() || self.threads.inspecting() {
                return false;
            }
            params["op"] = json!("switch_model");
            params["session_id"] = json!(self.session);
        }
        let op = if params["op"] == "connect" && params["refresh"] == true {
            "refresh_models".to_owned()
        } else {
            params["op"].as_str().unwrap_or_default().to_owned()
        };
        if op == "reference" && self.project.is_none() {
            return false;
        }
        let catalog = self.panel == Some(Panel::Accounts)
            && op == "connect"
            && params["provider"] == self.accounts.provider;
        self.accounts.message.clear();
        if let Some(id) = self.request("settings", params) {
            if catalog {
                self.accounts.catalog = true;
            }
            if matches!(op.as_str(), "start" | "repeat" | "switch_model") {
                self.accounts.switch_origin = self.panel;
            }
            self.accounts.request = Some((id, op));
            true
        } else {
            false
        }
    }
    fn default_model(&self) -> Option<&str> {
        (self.accounts.info["default_available"] == true)
            .then(|| self.accounts.info["default_model"].as_str())
            .flatten()
    }
    fn locked(&self) -> bool {
        self.controls_locked() || self.conversation.busy()
    }
    fn controls_locked(&self) -> bool {
        self.importing.is_some()
            || self.scope.pending.is_some()
            || self.permissions.pending.is_some()
            || self.global_permissions_pending.is_some()
            || self.conversation.recovery_ui.pending()
            || self.opening.is_some()
            || self.effort.pending.is_some()
            || self.model_switch.is_some()
            || self.submitting.is_some()
            || self
                .accounts
                .request
                .as_ref()
                .is_some_and(|(_, op)| matches!(op.as_str(), "start" | "repeat" | "switch_model"))
    }
    #[cfg(test)]
    fn fresh(&mut self) {
        if self.locked() {
            return;
        }
        if !self.route.is_empty() && self.route != "Default" {
            self.settings(json!({"op":"repeat","session_id":self.session}));
            return;
        }
        self.blank();
    }
    #[cfg(test)]
    fn blank(&mut self) {
        self.activate_blank("", self.project.clone(), false);
        self.refresh_sessions();
    }
    fn unused_session_id(&self, id: &str) -> bool {
        !id.is_empty()
            && !id.starts_with('@')
            && id != self.session
            && !self.drafts.contains_key(id)
            && !self.draft_details.contains_key(id)
    }

    fn attach(&mut self, id: &str) {
        if self.request_attachment(id) {
            self.panel = None;
        }
    }

    fn request_attachment(&mut self, id: &str) -> bool {
        if self.opening.is_some() {
            return false;
        }
        // Only a successful session change disarms a note. A rejected
        // attach must leave the current conversation and its draft intact.
        self.opening = self.request("attach", json!({"session_id":id}));
        self.scope.expected = self.opening.map(|_| id.to_owned());
        if self.opening.is_none() {
            self.send_on_attach = false;
            self.carry_draft = false;
            self.library.reveal = None;
            self.threads.expand_on_attach = None;
            return false;
        }
        true
    }
    fn branch(&mut self, action: conversation::Branch) {
        if self.locked()
            || !self.online
            || self.threads.inspecting()
            || self.override_indeterminate_block
            || self.conversation.blocked()
            || self.session.is_empty()
        {
            return;
        }
        self.error.clear();
        if let Some(text) = action.draft {
            if !self.draft.is_empty() || !self.attachments.is_empty() {
                self.error = tr("Save or clear your draft before editing a message.").into();
                return;
            }
            self.opening = self.request(
                "edit_turn",
                json!({
                    "session_id": self.session, "turn_id": action.turn,
                    "latest_turn_id": self.conversation.latest_turn(),
                }),
            );
            if self.opening.is_some() {
                self.edit_draft = Some(edit_recovery::PendingEdit {
                    attachments: self.conversation.edit_attachments(&action.turn),
                    turn: action.turn,
                    text,
                });
            }
        } else if self.elevation.paired() {
            self.branch_from_admin(&self.ctx.clone(), action.turn);
        } else {
            self.opening = self.request(
                "fork_at_turn",
                json!({
                    "session_id": self.session, "turn_id": action.turn, "boundary":"after",
                }),
            );
        }
        self.send_on_attach = false;
        self.carry_draft = false;
    }

    /// Manual M-06 lane: the operator chose "Force a response" on a message.
    /// The daemon re-asks with an explicit directive; no model output is
    /// classified and nothing in the journal is rewritten.
    fn override_refusal(&mut self, turn: String) {
        self.override_refusal_with(turn, None);
    }

    fn can_override(&self, turn: &str) -> bool {
        self.online
            && self.permissions.error.is_empty()
            && !self.default_access_unconfirmed()
            && !self.threads.inspecting()
            && !self.locked()
            && !self.conversation.blocked()
            && !self.override_indeterminate_block
            && !self.session.is_empty()
            && self.conversation.session_id() == self.session
            && self.conversation.latest_closed_turn() == Some(turn)
    }

    fn override_refusal_with(&mut self, turn: String, note: Option<String>) {
        if !self.can_override(&turn) {
            return;
        }
        self.error.clear();
        let mut params = json!({"session_id": self.session, "turn_id": turn});
        if let Some(note) = &note {
            params["note"] = json!(note);
        }
        self.submitting = self.request("override_refusal", params);
        if self.submitting.is_some() {
            self.pending_override = None;
            self.override_note_inflight = note;
        }
    }

    /// Arm the note lane: the next composer submission becomes the
    /// operator note of the override instead of a plain chat.
    fn arm_override_note(&mut self, turn: String) {
        if !self.can_override(&turn) {
            return;
        }
        self.pending_override = Some(PendingOverride {
            session: self.session.clone(),
            turn,
        });
        self.focus = true;
    }

    fn include_attachments(&self, params: &mut Value) {
        if !self.attachments.is_empty() {
            params["attachments"] = Value::Array(
                self.attachments
                    .iter()
                    .map(attachments::Attachment::to_wire_json)
                    .collect(),
            );
        }
    }

    pub(crate) fn open_preview(&mut self, ctx: &Context, att: attachments::Attachment) {
        self.thumbnails.clear_full_size();
        let remote = if att.local_exists() {
            None
        } else if att.media_type == "inode/directory" || !self.online || self.session.is_empty() {
            Some(attachments::RemotePreview::unavailable(
                self.session.clone(),
                att.relative_path.clone(),
            ))
        } else if let Some(id) = self.request(
            "attachment_preview",
            json!({
                "session_id": self.session,
                "relative_path": att.relative_path,
            }),
        ) {
            Some(attachments::RemotePreview::loading(
                id,
                self.session.clone(),
                att.relative_path.clone(),
            ))
        } else {
            Some(attachments::RemotePreview::unavailable(
                self.session.clone(),
                att.relative_path.clone(),
            ))
        };
        self.preview_attachment = Some(att);
        self.preview_remote = remote;
        ctx.request_repaint();
    }

    pub(crate) fn close_preview(&mut self) {
        self.preview_attachment = None;
        self.preview_remote = None;
        self.thumbnails.clear_full_size();
    }

    fn attachment_preview_reply(&mut self, ctx: &Context, id: u64, result: Result<Value, String>) {
        let Some(att) = self.preview_attachment.as_ref() else {
            return;
        };
        let Some(remote) = self.preview_remote.as_mut() else {
            return;
        };
        if !remote.matches(id, &self.session, &att.relative_path) {
            return;
        }
        remote.settle(ctx, att, result);
    }

    fn submit(&mut self) {
        if !self.ready_to_send() {
            return;
        }
        self.error.clear();
        if self
            .attachments
            .iter()
            .any(|a| !a.belongs_to(self.project.as_deref()))
        {
            self.error = tr("An attachment is unavailable. Remove it or attach it again.").into();
            return;
        }
        if self.admin_selected() {
            // Check a blank chat too, before it creates a session that
            // could not switch to the administrator daemon yet.
            if let Some(reason) = self.admin_change_blocker() {
                self.error = reason;
                return;
            }
            if !self.session.is_empty() {
                self.elevation.request(elevation::Request::Send);
                return;
            }
        }
        if let Some(target) = self.play_target() {
            self.submitting = self.request(
                "chat",
                json!({"session_id":self.session,"continue_turn":true,"turn_id":target,"text":""}),
            );
            return;
        }
        if self.conversation.busy() {
            self.send_follow_up();
            return;
        }
        // Note lane: peek, never consume-and-clear up front. The draft
        // is cleared only when the daemon accepts the override; on an
        // error or indeterminate ack the text stays in the composer.
        if let Some(pending) = self.pending_override.as_ref().cloned() {
            if pending.session != self.session || !self.can_override(&pending.turn) {
                self.pending_override = None;
                self.error =
                    tr("The conversation changed. Review your draft before sending it again.")
                        .into();
                return;
            }
            let note = self.draft.trim().to_owned();
            if note.is_empty() || note.chars().count() > 4000 {
                self.error = tr("Operator note must be 1–4000 characters.").into();
                return;
            }
            self.override_refusal_with(pending.turn, Some(note));
            return;
        }
        if self.session.is_empty() {
            if self.default_model().is_none() {
                self.start_picker();
                return;
            }
            self.opening = self.request("new", json!({}));
            self.send_on_attach = self.opening.is_some();
        } else {
            let mut params = json!({"session_id": self.session, "text": self.draft});
            self.include_attachments(&mut params);
            self.submitting = self.request("chat", params);
        }
    }
    fn stopping(&self) -> bool {
        self.stops.contains_key(&self.session)
    }

    fn stop(&mut self) {
        if !self.online || !self.conversation.busy() || self.stopping() || self.session.is_empty() {
            return;
        }
        if let Some(request) =
            self.request("interrupt", json!({"session_id":self.session,"mode":"now"}))
        {
            self.stops.insert(
                self.session.clone(),
                PendingStop {
                    request,
                    turn: None,
                },
            );
            self.reconcile_stop();
        }
    }

    // A reattach can return to the turn we stopped, a completed conversation,
    // or a new turn that started while the old conversation was hidden.
    fn reconcile_stop(&mut self) {
        let Some(stop) = self.stops.get_mut(&self.session) else {
            return;
        };
        // Between chat acceptance and turn_start, latest_turn can still
        // identify the previous, already closed reply.
        let turn = self
            .conversation
            .latest_turn()
            .filter(|_| self.conversation.can_follow_up(&self.session));
        if !self.conversation.busy() || stop.turn.as_deref().zip(turn).is_some_and(|(a, b)| a != b)
        {
            self.stops.remove(&self.session);
        } else if stop.turn.is_none() {
            stop.turn = turn.map(str::to_owned);
        }
    }

    fn interrupt_reply(&mut self, id: u64, result: Result<Value, String>) {
        let Some((sid, _)) = self.stops.iter().find(|(_, stop)| stop.request == id) else {
            return;
        };
        // An accepted cancellation can still be draining tools. Keep its
        // controls pending until a terminal frame or a new snapshot arrives.
        if let Ok(reply) = &result {
            if reply["session_id"] != *sid
                || (reply["delivery"] != "idle" && reply["terminal_already_emitted"] != true)
            {
                return;
            }
        }
        let sid = sid.clone();
        self.stops.remove(&sid);
        if sid == self.session {
            match result {
                Err(error) => self.error = error,
                Ok(_) => {
                    self.request_attachment(&sid);
                }
            }
        }
    }

    /// Ask the daemon for the prefilled issue draft of the attached session.
    ///
    /// One request at a time. The window never builds a report, never reads a
    /// journal and never posts an issue: it sends the frozen `report` method
    /// for the attached id and opens only the link the daemon returns.
    fn request_report(&mut self) {
        if self.report_pending.is_some() || self.conversation.report_pending() {
            return;
        }
        let Some(params) = report::params(&self.session) else {
            self.error = tr("Open a conversation before reporting a problem.").into();
            return;
        };
        self.error.clear();
        self.report_pending = self.request(report::METHOD, params);
        if self.report_pending.is_some() {
            self.conversation.report_requested();
        }
    }

    /// Settle the correlated `report` reply.
    ///
    /// A success opens the daemon-built page in the system browser and says so
    /// in the transcript. A failure keeps the daemon's message there and never
    /// opens, stores or displays a URL.
    fn report_reply(&mut self, ctx: &Context, id: u64, result: Result<Value, String>) {
        if self.report_pending != Some(id) {
            return;
        }
        self.report_pending = None;
        match report::settle(result) {
            report::Outcome::Open(url) => {
                ctx.open_url(OpenUrl::new_tab(&url));
                self.conversation.report_opened();
            }
            report::Outcome::Failed(message) => self.conversation.report_failed(message),
        }
    }

    fn open_accounts(&mut self) {
        self.accounts.models.clear();
        self.accounts.provider.clear();
        self.accounts.catalog = false;
        self.from_picker = self.panel == Some(Panel::Models);
        self.panel = Some(Panel::Accounts);
        self.accounts.query.clear();
        self.accounts.entry = None;
        self.settings(json!({"op":"status"}));
    }
    fn handle_settings(&mut self, id: u64, result: Result<Value, String>) {
        let Some((expected, op)) = self.accounts.request.take() else {
            return;
        };
        if expected != id {
            self.accounts.request = Some((expected, op));
            return;
        }
        let switch_origin = self.accounts.switch_origin.take();
        let unsettled = self.accounts.unsettled.take();
        let mut value = match result {
            Ok(v) => v,
            Err(e) => {
                if op == "refresh_models" {
                    if self.panel == Some(Panel::Models)
                        || self.panel == Some(Panel::Accounts) && self.accounts.catalog
                    {
                        // Only a successful stale response can vouch for the
                        // same provider, active account and catalog lifetime.
                        self.accounts.models.clear();
                        self.accounts.watch = Default::default();
                        self.accounts.watch.failed();
                        self.accounts.message = preferences::locale::catalog_message(&e);
                    }
                    return;
                }
                if op == "connect" {
                    self.accounts.catalog = false;
                }
                if op == "set_model_override" {
                    self.model_edit_failed();
                }
                if op == "save_provider" && e == bridge::INTERRUPTED {
                    self.accounts.save_interrupted();
                }
                let e = preferences::settings_message(&op, &e);
                if op == "repeat"
                    || self.panel.is_none()
                    || (matches!(op.as_str(), "start" | "switch_model")
                        && self.panel != switch_origin)
                {
                    self.error = e;
                    return;
                }
                self.accounts.message = e;
                return;
            }
        };
        if op == "set_model_override" && !self.accounts.edits.confirms(&value) {
            self.model_edit_failed();
            let message = tr("Could not save this choice. Try again.");
            if self.panel == Some(Panel::Accounts) {
                self.accounts.message = message.into();
            } else {
                self.error = message.into();
            }
            return;
        }
        models::apply_connection_policy(&mut value);
        if matches!(op.as_str(), "compatible_template" | "preview_provider") {
            if self.panel == Some(Panel::Accounts) {
                self.accounts.provider_preview(&op, &value);
            }
            return;
        }
        if op == "switch_model" {
            if let (Some(model), Some(route)) =
                (value["model"].as_str(), value["connection_name"].as_str())
            {
                if value["accepted"] == true
                    && value["session_id"] == self.session
                    && !model.is_empty()
                    && !route.is_empty()
                {
                    self.model = model.into();
                    self.route = route.into();
                    self.connection_workspace_tools = value["connection_workspace_tools"].as_bool();
                    self.custom_route = value["custom_provider_id"].as_str().map(str::to_owned);
                    if self.panel == switch_origin {
                        self.accounts.catalog = false;
                        self.panel = None;
                        self.focus = true;
                    }
                    if !self.override_indeterminate_block {
                        self.error.clear();
                    }
                    self.switched_model_state(&value);
                    self.refresh_sessions();
                    return;
                }
            }
            self.error = tr("Incomplete session snapshot.").into();
            return;
        }
        if matches!(op.as_str(), "start" | "repeat") {
            if let Some(sid) = value["session_id"]
                .as_str()
                .filter(|id| self.unused_session_id(id))
            {
                self.carry_draft = op == "start";
                if self.panel == switch_origin {
                    self.accounts.models.clear();
                    self.accounts.query.clear();
                    self.attach(sid);
                } else {
                    self.request_attachment(sid);
                }
            } else {
                self.accounts.message = tr("Session was not created.").into();
            }
            return;
        }
        if let Some(fields) = value.as_object() {
            for (key, val) in fields {
                if !matches!(
                    key.as_str(),
                    "models"
                        | "notice"
                        | "key"
                        | "saved_provider"
                        | "removed_provider"
                        | "partial"
                        | "stale"
                        | "provider"
                        | "model"
                        | "row"
                        | "composer"
                        | "reasoning"
                        | "session_id"
                        | "reasoning_configurable"
                        | "reasoning_protocol"
                ) {
                    self.accounts.info[key] = val.clone();
                }
            }
        }
        if op == "set_model_override" {
            self.model_edit_saved(&value);
        } else if op == "save_provider"
            && !self.session.is_empty()
            && self
                .custom_route
                .as_ref()
                .is_some_and(|id| value["saved_provider"] == id.as_str())
        {
            // The preview may include new overrides for the active chat.
            self.load_effort();
        }
        if self.panel == Some(Panel::Accounts) {
            self.accounts.provider_saved(&op, &value);
        }
        // Back or Esc can leave the catalog while it is loading. Keep the new
        // account status, but never reopen a catalog the user has left.
        if value["models"].is_array()
            && !(self.panel == Some(Panel::Accounts) && self.accounts.catalog
                || self.panel == Some(Panel::Models) && self.picker.source.is_some())
        {
            return;
        }
        self.accounts.message = preferences::settings_message(&op, {
            let notice = value["notice"].as_str().unwrap_or_default();
            if op == "connect" && !self.session.is_empty() {
                notice
                    .trim_end_matches("Select a model to start a fresh session.")
                    .trim_end()
            } else {
                notice
            }
        });
        if let Some(notice) = unsettled.filter(|_| op == "status") {
            self.accounts.message = tr(notice).into();
        }
        if let Some(models) = value["models"].as_array() {
            let refresh = op == "refresh_models";
            if !refresh {
                self.accounts.query.clear();
                self.accounts.watch = Default::default();
            }
            // Opening a custom provider can also return a verified older
            // catalog when discovery found only the manually entered IDs.
            if value["stale"] == true {
                self.accounts.models = models.clone();
                self.accounts.watch.failed();
                self.accounts.message = if self.panel == Some(Panel::Accounts)
                    && self.accounts.is_custom()
                    && !models.is_empty()
                {
                    // This view already labels the previous list beside Reload.
                    String::new()
                } else {
                    preferences::locale::stale_catalog_message(!models.is_empty())
                };
                return;
            }
            if self.panel == Some(Panel::Models) && value["partial"] == true {
                self.accounts.message =
                    tr("Incomplete catalog. Some details or models may be missing.").into();
            } else if self.panel == Some(Panel::Models)
                || refresh
                || (self.accounts.is_custom() && self.accounts.message.contains("Custom · "))
            {
                self.accounts.message.clear();
            }
            self.accounts.watch.loaded(
                refresh && !self.accounts.models.is_empty(),
                value["partial"] == true,
                &self.accounts.models,
                models,
            );
            self.accounts.models = models.clone();
        }
    }
    fn response(&mut self, id: u64, method: &str, result: Result<Value, String>) {
        if method == "interrupt" {
            self.interrupt_reply(id, result);
            return;
        }
        if matches!(method, "queue" | "queue_cancel") {
            self.follow_up_reply(id, method, result);
            return;
        }
        if method == "subagent_thread" {
            self.threads.receive(id, result);
            return;
        }
        if method == "recover" && self.project.is_none() {
            self.recovery_reply(id, result);
            return;
        }
        if method == "library" {
            self.library_reply(id, result.map_err(|message| tr(&message).to_owned()));
            return;
        }
        if method == "reasoning" {
            self.effort_reply(id, result.map_err(|message| tr(&message).to_owned()));
            return;
        }
        if matches!(method, "permissions" | "set_session_permissions") {
            self.permissions_reply(id, result);
            return;
        }
        if method == "models" {
            if self.picker.pending != Some(id) {
                return;
            }
            self.picker.pending = None;
            if self.panel == Some(Panel::Models) {
                match result {
                    Ok(mut v) => {
                        models::apply_connection_policy(&mut v);
                        self.accounts.models = v["models"].as_array().cloned().unwrap_or_default();
                        self.accounts.message = if v["stale"] == true {
                            preferences::locale::stale_catalog_message(
                                !self.accounts.models.is_empty(),
                            )
                        } else {
                            preferences::locale::catalog_message(
                                v["detail"].as_str().unwrap_or_default(),
                            )
                        };
                    }
                    Err(e) => {
                        self.accounts.models.clear();
                        self.accounts.message = preferences::locale::catalog_message(&e);
                    }
                }
            }
            return;
        }
        if method == "model" {
            if self.model_switch != Some(id) {
                return;
            }
            self.model_switch = None;
            if self.panel == Some(Panel::Models) {
                self.panel = None;
                self.focus = true;
            }
            match result {
                Ok(v)
                    if v["accepted"] == true
                        && v["session_id"] == self.session
                        && v["model"].is_string() =>
                {
                    self.model = v["model"].as_str().unwrap().into();
                    if !self.override_indeterminate_block {
                        self.error.clear();
                    }
                    self.switched_model_state(&v);
                    self.refresh_sessions();
                }
                Ok(_) => self.error = tr("Incomplete session snapshot.").into(),
                Err(e) => self.error = e,
            }
            return;
        }
        if method == "settings" {
            self.handle_settings(id, result);
            self.send_model_edits();
            return;
        }
        if matches!(method, "attach" | "new" | "fork_at_turn" | "edit_turn") {
            if self.opening != Some(id) {
                return;
            }
            self.opening = None;
            if method == "attach"
                && !matches!(&result, Err(e) if e == bridge::INTERRUPTED)
                && std::mem::take(&mut self.scope.refresh_after_attach)
            {
                self.refresh_connection();
            }
        }
        if method == "recover" {
            if self.opening != Some(id) {
                return;
            }
            self.opening = None;
            self.send_on_attach = false;
            self.carry_draft = false;
            match result {
                Ok(v) if v["session_id"] == self.session => self.attach(&self.session.clone()),
                Err(e) if e.contains("changed during review") => self.attach(&self.session.clone()),
                Err(e) => self.error = e,
                _ => self.error = tr("Incomplete session snapshot.").into(),
            }
            return;
        }
        if method == "edit_turn" {
            self.finish_edit(result.map_err(|reason| tr(&reason).into()));
            return;
        }
        if method == "fork_at_turn" {
            match result {
                Ok(v) => {
                    let Some(child) = v["session_id"].as_str().filter(|id| {
                        !id.is_empty()
                            && *id != self.session
                            && v["source_session_id"] == self.session
                    }) else {
                        self.error = tr("Could not open this branch.").into();
                        return;
                    };
                    self.attach(child);
                    self.refresh_sessions();
                }
                Err(e) => self.error = e,
            }
            return;
        }
        if matches!(method, "chat" | "override_refusal") {
            // Non-consuming mismatch guard: a stale ack must not clear
            // the lock tracked for a newer submission.
            if self.submitting != Some(id) {
                return;
            }
            self.submitting = None;
        }
        let v = match result {
            Ok(v) => v,
            Err(e) => {
                if method == "override_refusal" {
                    self.override_note_inflight = None;
                }
                if matches!(method, "chat" | "override_refusal")
                    && e.contains("session requires explicit recovery")
                    && !self.session.is_empty()
                {
                    // A live turn can leave recovery facts after its final frame.
                    // Refresh only. The rejected draft stays editable and unsent.
                    self.send_on_attach = false;
                    self.carry_draft = false;
                    self.attach(&self.session.clone());
                    return;
                }
                if matches!(method, "attach" | "new") {
                    self.scope.expected = None;
                    self.library.reveal = None;
                    self.threads.expand_on_attach = None;
                    self.send_on_attach = false;
                    self.carry_draft = false;
                }
                self.error = e;
                return;
            }
        };
        match method {
            "capabilities" => {
                self.capabilities_report = Some(v.clone());
                self.tools = v["enabled_tools"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|s| s.as_str().map(str::to_owned))
                    .collect()
            }
            "new" => {
                if let Some(sid) = v["session"]["session_id"]
                    .as_str()
                    .filter(|id| self.unused_session_id(id))
                {
                    // The initial model choice already dismissed its picker.
                    // The user may have opened another panel in the meantime.
                    self.request_attachment(sid);
                } else {
                    self.send_on_attach = false;
                    self.carry_draft = false;
                    self.error = tr("Did not receive a new session.").into();
                }
            }
            "attach" => {
                let send = std::mem::take(&mut self.send_on_attach);
                let carry = std::mem::take(&mut self.carry_draft);
                let expected = self.scope.expected.take();
                if !scope::valid_snapshot(&v, expected.as_deref(), self.project.as_deref())
                    || (send && !scope::fresh_conversation(&v))
                    || !self.conversation.recovery_ui.valid_reload(id, &v)
                {
                    self.library.reveal = None;
                    self.threads.expand_on_attach = None;
                    self.error = tr("Incomplete session snapshot.").into();
                    return;
                }
                let take_draft =
                    (carry && scope::fresh_conversation(&v)) || (send && self.session.is_empty());
                let draft_mode =
                    (take_draft && self.session.is_empty() && self.permissions.is_override)
                        .then_some(self.permissions.mode);
                let request_admin = take_draft && self.session.is_empty() && self.admin_selected();
                let refused_default = self.refused_default_shown();
                self.reload_after_opening = false;
                self.accept_snapshot(&v, self.project.clone(), take_draft);
                if refused_default {
                    self.restore_refused_default();
                }
                self.elevation.on_send = request_admin.then_some(true);
                self.refresh_sessions();
                let send = send && !self.override_indeterminate_block;
                if request_admin && send {
                    self.submit();
                } else if let Some(mode) = draft_mode {
                    // Pin the explicit choice to this new session before its
                    // first turn. A failed acknowledgement leaves the draft here.
                    self.request_session_mode(mode, send);
                } else if send {
                    self.submit();
                }
            }
            "chat" | "override_refusal" => {
                let note_inflight = self.override_note_inflight.take();
                // Both sends use the same actor receipt. Do not spend a draft
                // until this session's durable event is confirmed.
                if !self.conversation.accept_delivery(&self.session, &v) {
                    self.error =
                        tr("Delivery is uncertain. Reload this conversation before sending again.")
                            .into();
                    self.override_indeterminate_block = true;
                } else {
                    // A plain override never consumes a separate draft.
                    if method == "chat" || note_inflight.as_deref() == Some(self.draft.trim()) {
                        self.editor = Default::default();
                        self.draft.clear();
                        if method == "chat" {
                            self.attachments.clear();
                        }
                        self.settle_follow_ups();
                    }
                    self.focus = true;
                    if method == "chat" {
                        self.refresh_sessions();
                    }
                }
            }
            _ => {}
        }
    }
    fn refresh_connection(&mut self) {
        self.settings(json!({"op":"status"}));
        // A refused default has no acknowledgement to refresh this later.
        self.request("capabilities", json!({}));
    }

    fn receive(&mut self, ctx: &Context) {
        self.receive_standard_settings();
        for _ in 0..256 {
            let Some(notice) = self.bridge.poll() else {
                return;
            };
            match notice {
                Notice::Ready => {
                    self.online = true;
                    self.offline = false;
                    // Keep `sync_permissions_on_ready` set until the daemon
                    // actually confirms the global defaults in `permissions_reply`.
                    if self.sync_permissions_on_ready
                        || self.prefs.permission_mode != permissions::PermissionMode::Auto
                        || self.prefs.allow_network_in_auto
                        || self.prefs.allow_read_outside_project
                        || (self.prefs.exec_net_full == Some(false)
                            && self.prefs.effective_access() == preferences::AccessLevel::Project)
                    {
                        self.sync_global_permissions();
                    }
                    // Keep the settings page open during reconnect. The daemon queues
                    // the whole snapshot before it can read the next request.
                    if !self.session.is_empty() && self.request_attachment(&self.session.clone()) {
                        self.scope.refresh_after_attach = true;
                    } else {
                        self.refresh_connection();
                    }
                    self.refresh_sessions();
                }
                // The report reply needs the context to open the page, so it
                // settles here instead of in the generic RPC table.
                Notice::Response { id, method, result } if method == report::METHOD => {
                    self.report_reply(ctx, id, result)
                }
                Notice::Response { id, method, result } if method == "attachment_preview" => {
                    self.attachment_preview_reply(ctx, id, result)
                }
                Notice::Unsent { id, method, turn } => {
                    if self.submitting == Some(id) {
                        let warning = tr(bridge::UNSENT).to_owned();
                        if self.opening.is_some() {
                            // Keep the rejection visible after the snapshot arrives.
                            self.edit_warning = Some((self.session.clone(), warning.clone()));
                        }
                        if self.override_note_inflight.is_some() {
                            // A manual retry must not turn a note into a plain chat.
                            self.pending_override = turn.map(|turn| PendingOverride {
                                session: self.session.clone(),
                                turn,
                            });
                        }
                        self.response(id, &method, Err(warning));
                    }
                }
                Notice::Response { id, method, result } => self.response(id, &method, result),
                Notice::Frame(value) => {
                    if value["event"] == "meta" {
                        self.model_frame(&value);
                    }
                    if value["event"] == "reasoning"
                        && value["session_id"] == self.session
                        && value["model"] == self.model
                        && self.effort.pending.is_none()
                        && self.effort.same_provider(&value)
                    {
                        self.effort = effort::Effort::from_snapshot(&value);
                        if value["composer"]["inputs"].is_object() {
                            self.inputs = value["composer"]["inputs"].clone();
                        }
                    }
                    if value["event"] == "permissions"
                        && value["session_id"] == self.session
                        && !self.session.is_empty()
                        && value["mode"]
                            .as_str()
                            .and_then(permissions::PermissionMode::parse)
                            .is_some()
                        && self.permissions.pending.is_none()
                    {
                        self.permissions = permissions::SessionPermissions::from_snapshot(
                            &value,
                            self.prefs.permission_mode,
                        );
                        self.clear_permission_failure();
                    }
                    let busy = self.conversation.busy();
                    self.conversation.frame(&value);
                    if value["event"] == "turn_start"
                        && !self.session.is_empty()
                        && value["session"] == self.session
                    {
                        self.reconcile_stop();
                        if !self.override_indeterminate_block {
                            self.error.clear();
                        }
                    }
                    if value["event"] == "turn_suspend"
                        && value["session"] == self.session
                        && busy
                        && !self.conversation.busy()
                    {
                        self.attach(&self.session.clone());
                    }
                    let reconnected = value["event"] == bridge::RECONNECTED;
                    if reconnected {
                        self.discard_secret_entry();
                        self.reload_after_opening = self.opening.is_some();
                    }
                    if reconnected
                        && self.submitting.is_some_and(|id| {
                            value["lost_sends"]
                                .as_array()
                                .is_some_and(|lost| lost.iter().any(|n| n == id))
                        })
                    {
                        // The reply to a send is lost. The next snapshot settles
                        // a follow-up. Only the person can check a message.
                        self.submitting = None;
                        self.override_note_inflight = None;
                        if self.follow_up.is_none() {
                            self.edit_warning = Some((
                                self.session.clone(),
                                tr("Delivery is unconfirmed. Check the conversation before sending again.")
                                    .into(),
                            ));
                        }
                    }
                    if (reconnected
                        || (value["event"] == "resync_required"
                            && value["session"] == self.session))
                        && !self.session.is_empty()
                        && self.opening.is_none()
                    {
                        // The live feed may have lost the end of an accepted
                        // turn. Reconcile from the same session, never resend.
                        // This is not navigation: keep an open settings page.
                        self.conversation.offline();
                        self.request_attachment(&self.session.clone());
                    }
                    if busy && !self.conversation.busy() {
                        self.stops.remove(&self.session);
                        if self.library.is_running(&self.session) {
                            self.library.set_running(&self.session, false);
                        }
                        self.refresh_sessions();
                    }
                }
                Notice::Offline(reason) => {
                    self.elevation.disconnect(self.session.is_empty());
                    self.standard_settings.retire();
                    self.threads = Default::default();
                    self.review = None;
                    self.conversation.offline();
                    self.stops.clear();
                    self.carry_draft = false;
                    self.online = false;
                    self.offline = true;
                    self.capabilities_report = None;
                    self.tools.clear();
                    self.opening = None;
                    self.reload_after_opening = false;
                    if self.edit_draft.is_some() {
                        self.finish_edit(Err(tr(&reason).into()));
                    } else {
                        self.error = reason;
                    }
                    self.submitting = None;
                    self.pending_override = None;
                    self.override_indeterminate_block = false;
                    self.override_note_inflight = None;
                    self.send_on_attach = false;
                    panels::clear_key_field(ctx);
                    self.accounts = Accounts::default();
                    self.scope.expected = None;
                    self.scope.refresh_after_attach = false;
                    self.library.disconnected();
                    self.picker = models::Picker::default();
                    self.model_switch = None;
                    self.effort = Default::default();
                    self.reset_permissions(true);
                    if self.global_permissions_pending.take().is_some() {
                        // A disconnect mid-sync leaves the defaults unconfirmed.
                        self.sync_permissions_on_ready = true;
                    }
                    self.report_pending = None;
                    if let Some(remote) = &mut self.preview_remote {
                        remote.cancel_pending();
                    }
                }
            }
            if self.reload_after_opening && self.opening.is_none() {
                self.reload_after_opening = false;
                if self.online && !self.session.is_empty() {
                    if !self.error.is_empty() {
                        // Keep the refusal visible after the snapshot arrives.
                        self.edit_warning = Some((self.session.clone(), self.error.clone()));
                    }
                    self.conversation.offline();
                    self.request_attachment(&self.session.clone());
                }
            }
        }
        ctx.request_repaint();
    }
}

impl eframe::App for Desktop {
    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.updates.finish();
    }
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        // Winit stores physical limits. Refresh them after the new scale takes effect.
        let scale = ctx.pixels_per_point();
        let scale_id = Id::new("minimum-window-scale");
        if ctx.data(|d| d.get_temp::<f32>(scale_id)) != Some(scale) {
            let min = vec2(460., 530.);
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(min));
            let size = ctx.screen_rect().size();
            if size.min(min) != min && !ctx.input(|i| i.viewport().maximized.unwrap_or(false)) {
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(size.max(min)));
            }
            ctx.data_mut(|d| d.insert_temp(scale_id, scale));
        }
        let old_keys = self.prefs.keys;
        self.key_capture(ctx);
        if old_keys != self.prefs.keys {
            self.save(ctx);
        }
        self.zoom_shortcuts(ctx);
        if let Some((seed, dark)) = self.system.poll(ctx) {
            self.seed = seed;
            self.system_dark = dark;
            self.refresh_theme(ctx);
        }
        self.receive(ctx);
        self.poll_scope(ctx);
        self.poll_import();
        let dropped: Vec<PathBuf> = ctx
            .input(|i| i.raw.dropped_files.clone())
            .into_iter()
            .filter_map(|f| f.path)
            .collect();
        if !dropped.is_empty()
            && self.panel.is_none()
            && self.preview_attachment.is_none()
            && !self.elevation.blocking()
        {
            self.import_paths(ctx, dropped);
        }
        self.poll_library(ctx);
        self.poll_thread(ctx);
        self.updates.poll(ctx, self.prefs.channel);
        if ctx.input(|i| i.viewport().close_requested())
            && !self.close
            && (self.locked()
                || self.library.has_running()
                || !self.draft.is_empty()
                || !self.drafts.is_empty()
                || !self.attachments.is_empty()
                || !self.draft_details.is_empty())
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            if design::motion::is_window_minimized(ctx) {
                // Nothing is painted while minimized, so the question
                // would stay invisible.
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            }
            self.cancel_picker_requests();
            self.close_preview();
            self.panel = Some(Panel::Exit);
        }
        if self.panel == Some(Panel::Review)
            && (!self.online || self.locked() || self.review.is_none())
        {
            self.panel = None;
        }
        if self.panel.is_none() && self.preview_attachment.is_none() && !self.elevation.blocking() {
            use keys::Action;
            if permissions::dismiss_selector(ctx) {
                ctx.request_repaint();
            } else if self.threads.inspecting()
                && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
            {
                self.threads.back();
            } else if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F1)) {
                self.sheet = Default::default();
                self.panel = Some(Panel::Help);
            } else {
                match self.prefs.keys.take(ctx) {
                    Some(Action::New) => self.new_conversation(ctx),
                    Some(Action::Open) => self.change_project(ctx),
                    Some(Action::History) => self.open_library(),
                    Some(Action::Models) if self.online && !self.threads.inspecting() => {
                        self.start_picker();
                    }
                    Some(Action::Settings) => self.panel = Some(Panel::Settings),
                    Some(Action::Expand) if !self.threads.inspecting() => {
                        self.editor.toggle();
                        self.focus = true;
                    }
                    _ => {
                        if !self.threads.inspecting() && self.editor.shortcut(ctx) {
                            self.focus = true;
                        }
                    }
                }
            }
        }
        self.paint(ctx);
    }
}

impl Desktop {
    fn paint(&mut self, ctx: &Context) {
        // Continue draining the bridge, handling close and settling pending
        // operations above. Restoration delivers a fresh viewport event.
        if design::motion::is_window_minimized(ctx) {
            return;
        }
        design::motion::begin_hover_frame(ctx);
        self.conversation.configure(
            self.prefs.smooth && self.theme.motion,
            self.prefs.summaries,
            self.prefs.expand_tools,
        );
        self.conversation
            .set_reasoning_view(self.prefs.reasoning_view);
        // The layout is known even before history arrives. Slide in just that
        // layout instead of also animating from the rail on the first turn.
        let wide = ctx.screen_rect().width() >= 840. && !self.prefs.compact;
        let t = self.theme;
        self.title_strip(ctx, wide);
        self.publish_admin_offer(ctx);
        if self.updates.take_open_request() {
            self.sheet = Default::default();
            self.panel = Some(Panel::Updates);
        }
        let drawer = self.drawer(ctx, wide);
        self.archive_notice(ctx);
        CentralPanel::default()
            .frame(Frame::NONE.fill(t.base).inner_margin(Margin {
                left: if drawer { 0 } else { 10 },
                right: 10,
                top: 0,
                bottom: 10,
            }))
            .show(ctx, |ui| {
                Frame::NONE
                    .fill(t.surface)
                    .corner_radius(design::shape::XL_PLUS)
                    .inner_margin(Margin::symmetric(18, 14))
                    .show(ui, |ui| {
                        ui.set_min_size(ui.available_size());
                        self.workspace(ui);
                    });
            });
        self.process_recovery();
        if !self.elevation.blocking() {
            self.modal(ctx);
        }
        attachments::render_preview_modal(
            ctx,
            self.theme,
            &mut self.preview_attachment,
            &mut self.preview_remote,
            &self.thumbnails,
        );
        self.elevation_dialog(ctx);
        self.save_folds();
    }

    /// A failed write still leaves the choice active in this window.
    fn save_folds(&mut self) {
        for (request, open) in self.conversation.take_new_folds() {
            let _ = self
                .folds
                .remember(self.conversation.session_id(), &request, open);
        }
        for (session, folds) in self.threads.take_new_folds() {
            for (request, open) in folds {
                let _ = self.folds.remember(session, &request, open);
            }
        }
    }
}

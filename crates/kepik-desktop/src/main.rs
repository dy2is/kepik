#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
//! Conversations run on the local daemon. Projects are optional, explicit grants.
mod bridge;
mod chrome;
mod preferences;
use preferences::{prefs_path, tr, Preferences};
mod conversation;
pub mod design;
mod edit_recovery;
mod editor;
mod effort;
mod emoji;
mod illustration;
mod imports;
mod keys;
mod library;
mod models;
mod panels;
mod recovery;
mod scope;
mod spaces;
mod system_theme;
mod updates;
mod workspace;

use bridge::{Bridge, Notice};
use conversation::Conversation;
use design::{fonts, Theme};
use egui::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn main() -> eframe::Result {
    let project = initial_project(std::env::args_os().nth(1));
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
    eframe::run_native(
        "Kepik",
        options,
        Box::new(move |cc| {
            fonts(&cc.egui_ctx);
            Ok(Box::new(Desktop::open(&cc.egui_ctx, project)))
        }),
    )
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
#[derive(PartialEq, Eq, Hash, Clone, Copy)]
enum Panel {
    Models,
    Settings,
    Accounts,
    Display,
    Chat,
    Project,
    Keys,
    Help,
    Effort,
    History,
    Folder,
    Grant,
    Rename,
    Exit,
}
#[derive(Default)]
struct Accounts {
    info: Value,
    filter: u8,
    query: String,
    provider: String,
    models: Vec<Value>,
    entry: Option<Entry>,
    message: String,
    request: Option<(u64, String)>,
}
enum Entry {
    Key(String),
    Model(String),
}

struct Desktop {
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
    tools: Vec<String>,
    conversation: Conversation,
    editor: editor::Editor,
    draft: String,
    drafts: BTreeMap<String, String>,
    draft_scopes: BTreeMap<String, Option<PathBuf>>,
    scratch: String,
    focus: bool,
    panel: Option<Panel>,
    outgoing: Option<panels::Outgoing>,
    archived: Option<String>,
    accounts: Accounts,
    picker: models::Picker,
    from_picker: bool,
    sheet: keys::Sheet,
    effort: effort::Effort,
    importing: Option<spaces::Import>,
    error: String,
    opening: Option<u64>,
    submitting: Option<u64>,
    send_on_attach: bool,
    edit_draft: Option<edit_recovery::PendingEdit>,
    edit_warning: Option<(String, String)>,
    stopping: bool,
    close: bool,
}
impl Desktop {
    fn open(ctx: &Context, project: Option<PathBuf>) -> Self {
        let project = project.or_else(|| spaces::create().ok());
        let bridge = Bridge::open(project.clone(), ctx.clone());
        let prefs: Preferences = prefs_path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        prefs.apply(ctx);
        let mut app = Self::with_bridge(ctx, project, bridge, prefs);
        if app.project.is_none() {
            app.error = tr("Conversation storage unavailable.").into();
        }
        app.library.load_marks(prefs_path());
        app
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
            tools: vec![],
            conversation: Conversation::default(),
            editor: Default::default(),
            draft: String::new(),
            drafts: BTreeMap::new(),
            draft_scopes: BTreeMap::new(),
            scratch: scope::scratch_id(),
            focus: true,
            panel: None,
            outgoing: None,
            archived: None,
            accounts: Accounts::default(),
            picker: models::Picker::default(),
            from_picker: false,
            sheet: Default::default(),
            effort: Default::default(),
            importing: None,
            error: String::new(),
            opening: None,
            submitting: None,
            send_on_attach: false,
            edit_draft: None,
            edit_warning: None,
            stopping: false,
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
        match self.bridge.request(method, params) {
            Ok(id) => Some(id),
            Err(e) => {
                self.error = e;
                None
            }
        }
    }
    fn settings(&mut self, mut params: Value) {
        if self.accounts.request.is_some() {
            return;
        }
        if params["op"] == "start" && !self.session.is_empty() {
            if self.locked() {
                return;
            }
            params["op"] = json!("switch_model");
            params["session_id"] = json!(self.session);
        }
        let op = params["op"].as_str().unwrap_or_default().to_owned();
        self.accounts.message.clear();
        if let Some(id) = self.request("settings", params) {
            self.accounts.request = Some((id, op));
        }
    }
    fn default_model(&self) -> Option<&str> {
        (self.accounts.info["default_available"] == true)
            .then(|| self.accounts.info["default_model"].as_str())
            .flatten()
    }
    fn locked(&self) -> bool {
        self.importing.is_some()
            || self.scope.pending.is_some()
            || self.conversation.recovery_ui.pending()
            || self.opening.is_some()
            || self.effort.pending.is_some()
            || self.picker.switching.is_some()
            || self.submitting.is_some()
            || self.conversation.busy()
            || self
                .accounts
                .request
                .as_ref()
                .is_some_and(|(_, op)| matches!(op.as_str(), "start" | "repeat" | "switch_model"))
    }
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
    fn blank(&mut self) {
        self.activate_blank("", self.project.clone(), false);
        self.refresh_sessions();
    }
    fn unused_session_id(&self, id: &str) -> bool {
        !id.is_empty()
            && !id.starts_with('@')
            && id != self.session
            && !self.drafts.contains_key(id)
    }

    fn attach(&mut self, id: &str) {
        if self.opening.is_some() {
            return;
        }
        self.opening = self.request("attach", json!({"session_id":id}));
        self.scope.expected = self.opening.map(|_| id.to_owned());
        if self.opening.is_none() {
            self.send_on_attach = false;
            self.carry_draft = false;
            self.library.reveal = None;
            return;
        }
        self.panel = None;
    }
    fn branch(&mut self, action: conversation::Branch) {
        if self.locked() || !self.online || self.conversation.blocked() || self.session.is_empty() {
            return;
        }
        self.error.clear();
        if let Some(text) = action.draft {
            if !self.draft.is_empty() {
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
                    turn: action.turn,
                    text,
                });
            }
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

    fn submit(&mut self) {
        if !self.online
            || self.locked()
            || self.conversation.blocked()
            || self.draft.trim().is_empty()
        {
            return;
        }
        self.error.clear();
        if self.session.is_empty() {
            if self.default_model().is_none() {
                self.start_picker();
                return;
            }
            self.opening = self.request("new", json!({}));
            self.send_on_attach = self.opening.is_some();
        } else {
            self.submitting =
                self.request("chat", json!({"session_id":self.session,"text":self.draft}));
        }
    }
    fn stop(&mut self) {
        if self.online && self.conversation.busy() && !self.stopping {
            self.stopping = self
                .request("interrupt", json!({"session_id":self.session,"mode":"now"}))
                .is_some();
        }
    }
    fn open_accounts(&mut self) {
        self.accounts.models.clear();
        self.from_picker = self.panel == Some(Panel::Models);
        self.panel = Some(Panel::Accounts);
        self.accounts.query.clear();
        self.accounts.entry = None;
        if self.accounts.models.is_empty() {
            self.settings(json!({"op":"status"}));
        }
    }
    fn handle_settings(&mut self, id: u64, result: Result<Value, String>) {
        let Some((expected, op)) = self.accounts.request.take() else {
            return;
        };
        if expected != id {
            self.accounts.request = Some((expected, op));
            return;
        }
        let value = match result {
            Ok(v) => v,
            Err(e) => {
                if op == "repeat" || self.panel.is_none() {
                    self.error = e;
                    return;
                }
                self.accounts.message = e;
                return;
            }
        };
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
                    self.accounts.models.clear();
                    self.panel = None;
                    self.load_effort();
                    self.focus = true;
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
                self.accounts.models.clear();
                self.accounts.query.clear();
                self.carry_draft = op == "start";
                self.attach(sid);
            } else {
                self.accounts.message = tr("Session was not created.").into();
            }
            return;
        }
        if let Some(fields) = value.as_object() {
            for (key, val) in fields {
                if !matches!(key.as_str(), "models" | "notice") {
                    self.accounts.info[key] = val.clone();
                }
            }
        }
        let notice = value["notice"].as_str().unwrap_or_default();
        self.accounts.message = if op == "connect" && !self.session.is_empty() {
            notice
                .trim_end_matches("Select a model to start a fresh session.")
                .trim_end()
        } else {
            notice
        }
        .into();
        if let Some(models) = value["models"].as_array() {
            if self.panel == Some(Panel::Models) {
                self.accounts.message.clear();
            }
            self.accounts.models = models.clone();
            self.accounts.query.clear();
        }
    }
    fn response(&mut self, id: u64, method: &str, result: Result<Value, String>) {
        if method == "recover" {
            self.recovery_reply(id, result);
            return;
        }
        if method == "library" {
            self.library_reply(
                id,
                result.map_err(|message| {
                    if message == bridge::SLOW_LIBRARY {
                        tr("The search is taking too long. Try again.").to_owned()
                    } else {
                        message
                    }
                }),
            );
            return;
        }
        if method == "reasoning" {
            self.effort_reply(id, result);
            return;
        }
        if method == "models" {
            if self.picker.pending != Some(id) {
                return;
            }
            self.picker.pending = None;
            if self.panel == Some(Panel::Models) {
                match result {
                    Ok(v) => {
                        self.accounts.models = v["models"].as_array().cloned().unwrap_or_default();
                        self.accounts.message = v["detail"].as_str().unwrap_or_default().into();
                    }
                    Err(e) => self.accounts.message = e,
                }
            }
            return;
        }
        if method == "model" {
            if self.picker.switching != Some(id) {
                return;
            }
            self.picker.switching = None;
            self.panel = None;
            match result {
                Ok(v)
                    if v["accepted"] == true
                        && v["session_id"] == self.session
                        && v["model"].is_string() =>
                {
                    self.model = v["model"].as_str().unwrap().into();
                    self.load_effort();
                    self.focus = true;
                    self.refresh_sessions();
                }
                Ok(_) => self.error = tr("Incomplete session snapshot.").into(),
                Err(e) => self.error = e,
            }
            return;
        }
        if method == "settings" {
            self.handle_settings(id, result);
            return;
        }
        if matches!(method, "attach" | "new" | "fork_at_turn" | "edit_turn") {
            if self.opening != Some(id) {
                return;
            }
            self.opening = None;
        }
        if method == "edit_turn" {
            self.finish_edit(result);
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
        if method == "chat" {
            if self.submitting != Some(id) {
                return;
            }
            self.submitting = None;
        }
        let v = match result {
            Ok(v) => v,
            Err(e) => {
                if method == "interrupt" {
                    self.stopping = false;
                }
                if matches!(method, "attach" | "new") {
                    self.scope.expected = None;
                    self.library.reveal = None;
                    self.send_on_attach = false;
                    self.carry_draft = false;
                }
                self.error = e;
                return;
            }
        };
        match method {
            "capabilities" => {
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
                    self.attach(sid)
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
                    self.error = tr("Incomplete session snapshot.").into();
                    return;
                }
                self.accept_snapshot(
                    &v,
                    self.project.clone(),
                    (carry && scope::fresh_conversation(&v)) || (send && self.session.is_empty()),
                );
                self.refresh_sessions();
                if send {
                    self.submit();
                }
            }
            "chat" => {
                if !self.conversation.accept_delivery(&self.session, &v) {
                    // A timed-out acknowledgement is a successful RPC with
                    // indeterminate delivery. Never erase or retry its text.
                    self.error =
                        tr("Delivery is unconfirmed. Check the conversation before sending again.")
                            .into();
                    return;
                }
                self.editor = Default::default();
                self.draft.clear();
                self.focus = true;
                self.refresh_sessions();
            }
            _ => {}
        }
    }
    fn receive(&mut self, ctx: &Context) {
        for _ in 0..256 {
            let Some(notice) = self.bridge.poll() else {
                return;
            };
            match notice {
                Notice::Ready => {
                    self.online = true;
                    if !self.session.is_empty() {
                        let sid = self.session.clone();
                        self.attach(&sid);
                    }
                    self.settings(json!({"op":"status"}));
                    self.request("capabilities", json!({}));
                    self.refresh_sessions();
                }
                Notice::Response { id, method, result } => self.response(id, &method, result),
                Notice::Frame(value) => {
                    if value["event"] == "reasoning"
                        && value["session_id"] == self.session
                        && value["model"] == self.model
                        && self.effort.pending.is_none()
                    {
                        self.effort = effort::Effort::from_snapshot(&value);
                    }
                    let busy = self.conversation.busy();
                    self.conversation.frame(&value);
                    if value["event"] == "resync_required"
                        && value["session"] == self.session
                        && !self.session.is_empty()
                        && self.opening.is_none()
                    {
                        // The live feed may have lost the end of an accepted
                        // turn. Reconcile from the same session, never resend.
                        self.conversation.offline();
                        self.attach(&self.session.clone());
                    }
                    if busy && !self.conversation.busy() {
                        self.stopping = false;
                        self.refresh_sessions();
                    }
                }
                Notice::Offline(reason) => {
                    self.conversation.offline();
                    self.stopping = false;
                    self.carry_draft = false;
                    self.online = false;
                    self.offline = true;
                    self.opening = None;
                    if self.edit_draft.is_some() {
                        self.finish_edit(Err(reason));
                    } else {
                        self.error = reason;
                    }
                    self.submitting = None;
                    self.send_on_attach = false;
                    panels::clear_key_field(ctx);
                    self.accounts = Accounts::default();
                    self.scope.expected = None;
                    self.library.disconnected();
                    self.picker = models::Picker::default();
                    self.effort = Default::default();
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
        self.poll_library(ctx);
        self.updates.poll(ctx, self.prefs.channel);
        if ctx.input(|i| i.viewport().close_requested())
            && !self.close
            && (self.locked() || !self.draft.is_empty() || !self.drafts.is_empty())
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.panel = Some(Panel::Exit);
        }
        if self.panel.is_none() {
            use keys::Action;
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F1)) {
                self.sheet = Default::default();
                self.panel = Some(Panel::Help);
            } else {
                match self.prefs.keys.take(ctx) {
                    Some(Action::New) => self.new_conversation(ctx),
                    Some(Action::Open) => self.change_project(ctx),
                    Some(Action::History) => self.open_library(),
                    Some(Action::Models) if self.online => self.start_picker(),
                    Some(Action::Settings) => self.panel = Some(Panel::Settings),
                    Some(Action::Expand) => {
                        self.editor.toggle();
                        self.focus = true;
                    }
                    _ => {
                        if self.editor.shortcut(ctx) {
                            self.focus = true;
                        }
                    }
                }
            }
        }
        self.conversation.configure(
            self.prefs.smooth && self.theme.motion,
            self.prefs.summaries,
            self.prefs.expand_tools,
        );
        // The layout is known even before history arrives. Slide in just that
        // layout instead of also animating from the rail on the first turn.
        let wide = ctx.screen_rect().width() >= 840. && !self.prefs.compact;
        let t = self.theme;
        self.title_strip(ctx, wide);
        let drawer = self.drawer(ctx, wide);
        self.archive_notice(ctx);
        CentralPanel::default()
            .frame(Frame::NONE.fill(t.base).inner_margin(Margin {
                left: (10. * (1. - drawer)).round() as i8,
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
        self.modal(ctx);
    }
}

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
//! One project, one conversation, one source of truth: the local Kepik daemon.
mod bridge;
mod chrome;
mod preferences;
use preferences::{prefs_path, tr, Preferences};
mod conversation;
mod design;
mod editor;
mod effort;
mod emoji;
mod illustration;
mod keys;
mod models;
mod panels;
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
    let Some(project) = initial_project() else {
        return Ok(());
    };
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

fn initial_project() -> Option<PathBuf> {
    let project = std::env::args_os().nth(1).map(PathBuf::from);
    if let Some(path) = project.filter(|p| p.is_dir()) {
        return Some(path);
    }
    rfd::FileDialog::new()
        .set_title(tr("Open a folder for Kepik"))
        .pick_folder()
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
    project: PathBuf,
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
    focus: bool,
    panel: Option<Panel>,
    closing_panel: Option<Panel>,
    accounts: Accounts,
    picker: models::Picker,
    from_picker: bool,
    sheet: keys::Sheet,
    effort: effort::Effort,
    filter: String,
    error: String,
    opening: Option<u64>,
    submitting: Option<u64>,
    send_on_attach: bool,
    edit_draft: Option<String>,
    stopping: bool,
    close: bool,
}
impl Desktop {
    fn open(ctx: &Context, project: PathBuf) -> Self {
        let project = std::path::absolute(&project).unwrap_or(project);
        let bridge = Bridge::start(project.clone(), ctx.clone());
        let prefs: Preferences = prefs_path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        prefs.apply(ctx);
        Self::with_bridge(ctx, project, bridge, prefs)
    }
    fn with_bridge(ctx: &Context, project: PathBuf, bridge: Bridge, prefs: Preferences) -> Self {
        let seed = Color32::from_rgb(112, 76, 185);
        let system_dark = ctx.system_theme() == Some(egui::Theme::Dark);
        let theme = Theme::new(
            seed,
            prefs.dark.unwrap_or(system_dark),
            !prefs.reduce_motion,
        );
        theme.apply(ctx);
        Self {
            updates: updates::Updates::for_installation(),
            project,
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
            focus: true,
            panel: None,
            closing_panel: None,
            accounts: Accounts::default(),
            picker: models::Picker::default(),
            from_picker: false,
            sheet: Default::default(),
            effort: Default::default(),
            filter: String::new(),
            error: String::new(),
            opening: None,
            submitting: None,
            send_on_attach: false,
            edit_draft: None,
            stopping: false,
            close: false,
        }
    }
    fn project_name(&self) -> &str {
        self.project
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(tr("Project"))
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
    fn refresh_sessions(&mut self) {
        self.request("sessions", json!({"cwd":self.project}));
    }
    fn settings(&mut self, params: Value) {
        if self.accounts.request.is_some() {
            return;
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
        self.opening.is_some()
            || self.effort.pending.is_some()
            || self.picker.switching.is_some()
            || self.submitting.is_some()
            || self.conversation.busy()
            || self
                .accounts
                .request
                .as_ref()
                .is_some_and(|(_, op)| matches!(op.as_str(), "start" | "repeat"))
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
        self.swap_draft("");
        self.model.clear();
        self.route.clear();
        self.effort = Default::default();
        self.conversation = Conversation::default();
        self.focus = true;
        self.error.clear();
        self.panel = None;
        self.refresh_sessions();
    }
    fn swap_draft(&mut self, id: &str) {
        if id == self.session {
            return;
        }
        if !self.draft.is_empty() {
            self.drafts
                .insert(self.session.clone(), std::mem::take(&mut self.draft));
        }
        self.editor = Default::default();
        self.session = id.to_owned();
        self.draft = self.drafts.remove(id).unwrap_or_default();
    }
    fn attach(&mut self, id: &str) {
        if self.opening.is_some() {
            return;
        }
        self.opening = self.request("attach", json!({"session_id":id}));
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
                self.edit_draft = Some(text);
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
    fn change_project(&mut self, ctx: &Context) {
        if self.locked() || !self.draft.is_empty() || !self.drafts.is_empty() {
            self.error =
                tr("Finish the current turn and clear drafts before changing folders.").into();
            return;
        }
        if let Some(path) = rfd::FileDialog::new()
            .set_directory(&self.project)
            .set_title(tr("Open a folder for Kepik"))
            .pick_folder()
        {
            if path != self.project {
                *self = Self::open(ctx, path);
            }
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
        if matches!(op.as_str(), "start" | "repeat") {
            if let Some(sid) = value["session_id"].as_str() {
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
        self.accounts.message = value["notice"].as_str().unwrap_or_default().into();
        if let Some(models) = value["models"].as_array() {
            if self.panel == Some(Panel::Models) {
                self.accounts.message.clear();
            }
            self.accounts.models = models.clone();
            self.accounts.query.clear();
        }
    }
    fn response(&mut self, id: u64, method: &str, result: Result<Value, String>) {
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
            let Some(text) = self.edit_draft.take() else {
                return;
            };
            match result {
                Ok(v)
                    if v["session_id"] == self.session
                        && v["removed_turns"].as_u64().unwrap_or_default() > 0 =>
                {
                    self.draft = text;
                    self.editor = editor::Editor::for_edit();
                    self.focus = true;
                    // Do not allow submission against the old replay if attach fails.
                    self.conversation.offline();
                    self.attach(&self.session.clone());
                }
                Ok(_) => self.error = tr("Could not edit this message.").into(),
                Err(e) => self.error = e,
            }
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
        if method == "chat" && self.submitting.take() != Some(id) {
            return;
        }
        let v = match result {
            Ok(v) => v,
            Err(e) => {
                if method == "interrupt" {
                    self.stopping = false;
                }
                if matches!(method, "attach" | "new") {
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
            "sessions" => {
                self.sessions = v["sessions"].as_array().cloned().unwrap_or_default();
                for session in &mut self.sessions {
                    if session["branched"] == true {
                        if let Some(title) = session["title"].as_str() {
                            session["title"] = json!(format!("{} · {title}", tr("Branch")));
                        }
                    }
                }
                // Unsent drafts have no journal prompt. Keep them reachable until sent or cleared.
                for (id, text) in &self.drafts {
                    if !self.sessions.iter().any(|entry| entry["session_id"] == *id) {
                        let preview = text.trim().chars().take(72).collect::<String>();
                        self.sessions.insert(
                            0,
                            json!({"session_id":id,"title":format!("{}  {preview}",tr("Draft"))}),
                        );
                    }
                }
            }
            "new" => {
                if let Some(sid) = v["session"]["session_id"].as_str() {
                    self.attach(sid)
                } else {
                    self.send_on_attach = false;
                    self.error = tr("Did not receive a new session.").into();
                }
            }
            "attach" => {
                let send = std::mem::take(&mut self.send_on_attach);
                let Some(sid) = v["session"]["session_id"].as_str() else {
                    self.error = tr("Incomplete session snapshot.").into();
                    return;
                };
                let carry = std::mem::take(&mut self.carry_draft);
                if carry || (send && self.session.is_empty()) {
                    self.session = sid.to_owned();
                    if self.draft.is_empty() {
                        self.draft = self.drafts.remove(sid).unwrap_or_default();
                    }
                } else {
                    self.swap_draft(sid);
                }
                self.model = v["session"]["model"].as_str().unwrap_or_default().into();

                self.route = v["connection_name"].as_str().unwrap_or_default().into();
                self.effort = effort::Effort::from_snapshot(&v["reasoning"]);
                self.conversation.attach(&v);
                self.stopping = false;
                self.focus = true;
                self.error.clear();
                self.refresh_sessions();
                if send {
                    self.submit();
                }
            }
            "chat" => {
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
                    if busy && !self.conversation.busy() {
                        self.stopping = false;
                        self.refresh_sessions();
                    }
                }
                Notice::Offline(reason) => {
                    self.conversation.offline();
                    self.stopping = false;
                    self.carry_draft = false;
                    self.error = reason;
                    self.online = false;
                    self.offline = true;
                    self.opening = None;
                    self.edit_draft = None;
                    self.submitting = None;
                    self.send_on_attach = false;
                    self.accounts = Accounts::default();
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
            self.theme = Theme::new(
                seed,
                self.prefs.dark.unwrap_or(dark),
                !self.prefs.reduce_motion,
            );
            self.theme.apply(ctx);
        }
        self.receive(ctx);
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
                    Some(Action::New) => self.fresh(),
                    Some(Action::Open) => self.change_project(ctx),
                    Some(Action::History) => self.panel = Some(Panel::History),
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
        let wide = !self.editor.expanded
            && ctx.screen_rect().width() >= 920.
            && !self.prefs.compact
            && !self.sessions.is_empty();
        let t = self.theme;
        self.title_strip(ctx, wide);
        let drawer = self.drawer(ctx, wide);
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
                    .corner_radius(30)
                    .inner_margin(Margin::symmetric(18, 14))
                    .show(ui, |ui| {
                        ui.set_min_size(ui.available_size());
                        self.workspace(ui);
                    });
            });
        self.modal(ctx);
    }
}

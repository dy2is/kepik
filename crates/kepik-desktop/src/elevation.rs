//! Desktop never elevates itself. Windows verifies a new, session-bound
//! daemon through the bridge. Only an authenticated attachment activates it.
use super::*;
use crate::permissions::PermissionMode;
use design::{icons as ic, type_scale as ty, Kind};
#[cfg(windows)]
pub(crate) mod native;

pub(crate) const ADMIN_COMMANDS: &str = "Commands run directly on Windows as administrator. They can read or change private files outside the project. Kepik’s file tools still restrict access to its internal data.";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Request {
    ElevateChat,
    DefaultForNewChats,
    Send,
}

#[derive(Default)]
pub(super) struct State {
    // The host may have been started manually from an elevated process.
    elevated: Option<bool>,
    pending: Option<Request>,
    notice: Option<&'static str>,
    bound: Option<String>,
    pub(super) on_send: Option<bool>,
    // Acknowledging the explanation lasts for this window. It never grants
    // access or replaces Windows consent for a new administrator daemon.
    warning_confirmed: bool,
}

fn offer_id() -> Id {
    Id::new("windows-admin-offer")
}
fn click_id() -> Id {
    Id::new("windows-admin-click")
}
pub(crate) fn can_offer_admin(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp::<Id>(offer_id()).is_some())
}
pub(crate) fn request_admin(ctx: &Context) {
    ctx.data_mut(|d| {
        if let Some(chat) = d.get_temp::<Id>(offer_id()) {
            d.insert_temp(click_id(), chat);
        }
    });
}
pub(crate) fn take_admin_request(ctx: &Context) -> Option<Id> {
    ctx.data_mut(|d| {
        let chat = d.get_temp::<Id>(click_id());
        d.remove::<Id>(click_id());
        chat
    })
}

fn set_admin_offer(ctx: &Context, chat: Option<Id>) {
    ctx.data_mut(|d| match chat {
        Some(chat) => d.insert_temp(offer_id(), chat),
        None => d.remove::<Id>(offer_id()),
    });
}

#[cfg(test)]
pub(crate) fn set_test_admin_offer(ctx: &Context, allowed: bool) {
    set_admin_offer(ctx, allowed.then(|| Id::new("project")));
}

impl State {
    #[cfg(test)]
    pub(crate) fn standard_windows_fixture() -> Self {
        Self {
            elevated: Some(false),
            ..Self::default()
        }
    }

    pub(super) fn startup() -> Self {
        #[cfg(windows)]
        let elevated = native::elevated().ok();
        #[cfg(not(windows))]
        let elevated = None;
        Self {
            elevated,
            ..Self::default()
        }
    }

    pub(super) fn detach(&mut self) {
        self.disconnect(false);
    }

    /// A reconnect can leave the same unsent draft in the editor. Its
    /// explicit choice is independent of every daemon grant and request.
    pub(super) fn disconnect(&mut self, same_blank_draft: bool) {
        if !same_blank_draft || self.paired() || self.pending.is_some() {
            self.on_send = None;
        }
        self.bound = None;
        self.pending = None;
    }

    pub(super) fn bind(&mut self, sid: &str) {
        self.detach();
        self.bound = Some(sid.to_owned());
    }

    pub(super) fn paired(&self) -> bool {
        self.bound.is_some()
    }

    pub(super) fn is_elevated(&self) -> bool {
        self.elevated == Some(true) || self.paired()
    }

    pub(super) fn blocking(&self) -> bool {
        self.pending.is_some() || self.notice.is_some()
    }

    pub(super) fn request(&mut self, request: Request) {
        if self.blocking() || (request != Request::DefaultForNewChats && self.is_elevated()) {
            return;
        }
        self.pending = Some(request);
    }

    #[cfg(test)]
    pub(crate) fn pending(&self) -> Option<Request> {
        self.pending
    }
}

impl Desktop {
    fn admin_offer_chat(&self) -> Option<Id> {
        (self.admin_available() && !self.elevation.paired() && self.can_change_chat_admin())
            .then(|| Id::new(&self.session))
    }

    pub(super) fn publish_admin_offer(&self, ctx: &Context) {
        set_admin_offer(ctx, self.admin_offer_chat());
    }

    pub(super) fn admin_available(&self) -> bool {
        self.elevation.elevated == Some(false)
            && self.project.is_some()
            && !self.text_only_connection()
    }
    pub(super) fn admin_active(&self) -> bool {
        self.elevation.elevated == Some(true)
            || (self.online
                && !self.session.is_empty()
                && self.elevation.bound.as_deref() == Some(&self.session))
    }

    pub(super) fn admin_selected(&self) -> bool {
        self.admin_available()
            && !self.admin_active()
            && self
                .elevation
                .on_send
                .unwrap_or(self.session.is_empty() && self.prefs.admin_for_new_chats)
    }

    pub(super) fn select_admin(&mut self, ctx: &Context) {
        if !self.admin_available() || self.admin_active() {
            return;
        }
        if self.session.is_empty() {
            self.elevation.on_send = Some(true);
        } else {
            self.elevation.request(Request::ElevateChat);
        }
        ctx.request_repaint();
    }

    pub(super) fn leave_admin(&mut self, mode: PermissionMode, ctx: &Context) {
        if self.elevation.elevated == Some(true) {
            self.elevation.notice = Some("Desktop itself is elevated. Close it and open Kepik normally to return to standard Windows permissions.");
        } else if self.elevation.paired() {
            self.begin_admin_change(ctx, scope::AdminChange::Leave(mode));
        } else {
            self.elevation.on_send = Some(false);
            self.set_session_permission_mode(mode);
        }
    }

    fn confirm_admin(&mut self, ctx: &Context, send: bool) {
        if !self.admin_available() || self.admin_active() {
            self.elevation.notice =
                Some("The administrator request is unavailable for this conversation.");
        } else if self.session.is_empty() {
            self.elevation.on_send = Some(true);
            self.panel = None;
        } else {
            let draft = send.then(|| self.permission_draft());
            self.begin_admin_change(ctx, scope::AdminChange::Enter(draft));
        }
    }

    pub(super) fn elevation_dialog(&mut self, ctx: &Context) {
        match self.confirmed_admin_request(ctx) {
            Some(Request::ElevateChat) => self.confirm_admin(ctx, false),
            Some(Request::Send) => self.confirm_admin(ctx, true),
            Some(Request::DefaultForNewChats) if !self.persist_admin_choice(true) => {
                self.elevation.notice = Some("Could not save your desktop preferences.");
            }
            Some(Request::DefaultForNewChats) | None => {}
        }
    }

    fn confirmed_admin_request(&mut self, ctx: &Context) -> Option<Request> {
        // A failed command only offers an inline button. Never turn a
        // receipt into an elevation request, even after an earlier opt-in.
        // A receipt click belongs to the chat that painted it. Recheck the
        // current connection and scope before offering Windows consent.
        if take_admin_request(ctx).is_some_and(|chat| Some(chat) == self.admin_offer_chat()) {
            self.elevation.request(Request::ElevateChat);
        }
        if !self.elevation.blocking() {
            return None;
        }
        let t = self.theme;
        let request = self.elevation.pending;
        let confirmed = match request {
            Some(Request::Send) => {
                self.elevation.warning_confirmed || self.prefs.admin_for_new_chats
            }
            Some(Request::ElevateChat) => self.elevation.warning_confirmed,
            // Enabling a persistent preference always requires its own opt-in.
            Some(Request::DefaultForNewChats) | None => false,
        };
        if confirmed {
            return self.elevation.pending.take();
        }
        let choose_default = request == Some(Request::DefaultForNewChats);
        let width = (ctx.screen_rect().width() - 64.).clamp(200., 408.);
        let mut confirm = false;
        let mut cancel = false;
        let modal = Modal::new(Id::new("admin-warning"))
            .frame(Frame::NONE.fill(t.surface).inner_margin(20).corner_radius(design::shape::XL))
            .backdrop_color(t.scrim.gamma_multiply(0.55))
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.horizontal_top(|ui| {
                    ui.label(RichText::new(ic::WARNING).font(design::filled_symbol(25.)).color(t.error));
                    ui.add(Label::new(RichText::new(tr("Windows administrator")).font(ty::emphasized(ty::title_large())).color(t.text)).wrap());
                });
                ui.add_space(8.);
                let detail = if let Some(message) = self.elevation.notice {
                    message
                } else if choose_default {
                    "Windows will ask for consent on the first send in each new chat. Kepik will skip this warning. Choose a standard mode before sending to skip the Windows prompt."
                } else {
                    "Only the daemon for this chat will change. Switching chats ends administrator access. No failed command will be replayed."
                };
                ScrollArea::vertical().max_height((ctx.screen_rect().height() - 238.).max(60.)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if request.is_some() {
                        Frame::NONE.fill(t.error_container).corner_radius(design::shape::MEDIUM).inner_margin(12)
                            .show(ui, |ui| {
                                ui.add(Label::new(RichText::new(tr("Admin includes Full access. A mistake can delete files, change security settings or stop Windows from starting. Use Admin only with trusted content."))
                                    .font(ty::emphasized(ty::body_medium())).color(t.on_error_container)).wrap());
                            });
                        ui.add_space(10.);
                        ui.add(Label::new(RichText::new(tr(ADMIN_COMMANDS)).font(ty::body_medium()).color(t.text)).wrap());
                        ui.add_space(8.);
                    }
                    ui.add(Label::new(RichText::new(tr(detail)).font(ty::body_medium()).color(t.text)).wrap());
                });
                ui.add_space(12.);
                let size = vec2(width, 42.);
                if request.is_some() {
                    let label = if choose_default { tr("Use for new chats") } else if request == Some(Request::Send) { tr("Authorize and send") } else { tr("Continue to Windows") };
                    confirm = design::control(ui, t, ic::WINDOWS_LOGO, label, Kind::Tonal, size).clicked();
                }
                cancel = design::control(ui, t, "", if request.is_some() { tr("Cancel") } else { tr("Close") }, Kind::Plain, size).clicked();
            });
        if cancel || modal.should_close() {
            self.elevation.pending = None;
            self.elevation.notice = None;
            ctx.request_repaint();
        } else if confirm {
            self.elevation.warning_confirmed = true;
            ctx.request_repaint();
            return self.elevation.pending.take();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_reconnect_keeps_the_unsent_draft_choice_through_first_send() {
        for offline in [false, true] {
            for selected in [false, true] {
                let ctx = Context::default();
                let (bridge, original) = bridge::fixture::pair();
                let mut app = Desktop::with_bridge(
                    &ctx,
                    Some(PathBuf::from("Project")),
                    bridge,
                    Default::default(),
                );
                app.elevation.elevated = Some(false);
                app.online = true;
                app.prefs.admin_for_new_chats = !selected;
                app.draft = "same unsent draft".into();
                if selected {
                    app.select_admin(&ctx);
                } else {
                    app.leave_admin(PermissionMode::Auto, &ctx);
                }
                assert_eq!(app.admin_selected(), selected);
                if offline {
                    original.push(Notice::Offline("lost connection".into()));
                    app.receive(&ctx);
                } else {
                    app.reset_connection();
                }
                assert!(!app.online && !app.admin_active() && !app.elevation.blocking());
                let (replacement, mut peer) = bridge::fixture::pair();
                app.bridge = replacement;
                peer.push(Notice::Ready);
                app.receive(&ctx);
                assert!(std::iter::from_fn(|| peer.next()).all(|(_, name, _)| name != "chat"));
                assert_eq!(app.admin_selected(), selected, "offline={offline}");
                assert_eq!(app.prefs.admin_for_new_chats, !selected);
                assert_eq!(app.draft, "same unsent draft");
                app.accounts.info = json!({"default_available":true,"default_model":"chosen"});
                app.submit();
                let (id, method, _) = peer.next().unwrap();
                assert_eq!(method, "new");
                peer.reply(id, "new", Ok(json!({"session":{"session_id":"fresh"}})));
                app.receive(&ctx);
                let (id, method, _) = peer.next().unwrap();
                assert_eq!(method, "attach");
                peer.reply(id, "attach", Ok(json!({
                    "session":{"session_id":"fresh","folderless":false,"cwd":"Project","model":"chosen"},
                    "attached":true,"running":false,"recovery_required":false,"live_tail":[],"replay":[],"queue":[],"pending_gates":[]
                })));
                app.receive(&ctx);
                assert!(!app.admin_active());
                assert_eq!(app.elevation.pending(), selected.then_some(Request::Send));
                let sent: Vec<_> = std::iter::from_fn(|| peer.next())
                    .filter(|(_, name, _)| name == "chat")
                    .collect();
                if selected {
                    assert!(sent.is_empty());
                } else {
                    assert_eq!(sent.len(), 1);
                    assert_eq!(sent[0].2["text"], "same unsent draft");
                }
            }
        }
    }

    #[test]
    fn admin_reconnect_never_restores_a_binding_request_or_another_drafts_choice() {
        let ctx = Context::default();
        let (bridge, _peer) = bridge::fixture::pair();
        let mut app = Desktop::with_bridge(
            &ctx,
            Some(PathBuf::from("Project")),
            bridge,
            Default::default(),
        );
        app.elevation.elevated = Some(false);
        app.online = true;
        app.select_admin(&ctx);
        app.activate_blank("@another", app.project.clone(), false);
        assert!(!app.admin_selected());
        app.select_admin(&ctx);
        app.elevation.request(Request::DefaultForNewChats);
        app.reset_connection();
        assert!(app.elevation.pending().is_none() && !app.admin_selected());
        app.session = "fresh".into();
        app.elevation.on_send = Some(true);
        app.elevation.request(Request::Send);
        app.reset_connection();
        assert!(app.elevation.pending().is_none() && !app.admin_selected());
        app.elevation.bind("fresh");
        app.reset_connection();
        assert!(!app.elevation.paired() && !app.admin_active());
    }

    #[test]
    fn admin_default_waits_for_first_send_and_never_follows_a_chat_switch() {
        let (bridge, mut peer) = bridge::fixture::pair();
        let ctx = Context::default();
        let mut app = Desktop::with_bridge(
            &ctx,
            Some(PathBuf::from("Project")),
            bridge,
            Default::default(),
        );
        app.elevation.elevated = Some(false);
        app.online = true;
        app.prefs.admin_for_new_chats = true;
        app.accounts.info = json!({"default_available":true,"default_model":"chosen"});
        assert!(app.admin_selected() && !app.admin_active() && !app.elevation.blocking());
        app.leave_admin(PermissionMode::Auto, &ctx);
        assert!(!app.admin_selected());
        app.select_admin(&ctx);
        assert!(app.admin_selected() && !app.elevation.blocking() && peer.next().is_none());
        app.draft = "first question".into();
        app.submit();
        let (id, method, _) = peer.next().unwrap();
        assert_eq!(method, "new");
        peer.reply(id, "new", Ok(json!({"session":{"session_id":"fresh"}})));
        app.receive(&ctx);
        let (id, method, _) = peer.next().unwrap();
        assert_eq!(method, "attach");
        peer.reply(id, "attach", Ok(json!({
            "session":{"session_id":"fresh","folderless":false,"cwd":"Project","model":"chosen"},
            "attached":true,"running":false,"recovery_required":false,"live_tail":[],"replay":[],"queue":[],"pending_gates":[]
        })));
        app.receive(&ctx);
        assert_eq!(app.elevation.pending(), Some(Request::Send));
        // Inspect the exact handoff consumed by elevation_dialog without
        // launching a process or asking Windows for consent in a test.
        assert_eq!(app.confirmed_admin_request(&ctx), Some(Request::Send));
        assert!(!app.elevation.blocking());
        assert!(app.admin_selected() && !app.admin_active());
        assert_eq!(app.draft, "first question");
        assert!(std::iter::from_fn(|| peer.next()).all(|(_, name, _)| name != "chat"));
        app.elevation.bind("fresh");
        assert!(app.admin_active());
        app.activate_blank("@another", app.project.clone(), false);
        assert!(app.admin_selected() && !app.admin_active());
        assert!(!app.elevation.paired() && app.elevation.pending().is_none());
    }

    #[test]
    fn admin_scope_uses_only_confirmed_receipts_and_never_grants_on_observation() {
        let ctx = Context::default();
        let (bridge, mut peer) = bridge::fixture::pair();
        let root = Some(PathBuf::from("Project"));
        let mut app = Desktop::with_bridge(&ctx, root.clone(), bridge, Default::default());
        app.elevation.elevated = Some(false);
        app.elevation.warning_confirmed = true;
        app.online = true;
        app.accept_snapshot(
            &json!({
                "session":{"session_id":"a","folderless":false,"cwd":"Project","model":"chosen"},
                "attached":true,"running":false,"recovery_required":false,"live_tail":[],"replay":[]
            }),
            root,
            false,
        );
        peer.push(Notice::Frame(
            json!({"session":"a","event":"turn_start","turn_id":"t"}),
        ));
        app.receive(&ctx);
        assert!(app.conversation.busy());
        peer.push(Notice::Frame(json!({
            "session":"a","turn_id":"t","event":"result","name":"exec","status":"failed",
            "meta":{"exit_code":1,"windows_access_hint":"boot_store_denied"}
        })));
        peer.push(Notice::Frame(
            json!({"session":"a","event":"turn_end","turn_id":"t","reason":"error"}),
        ));
        app.receive(&ctx);
        assert!(!app.conversation.busy());
        assert_eq!(app.confirmed_admin_request(&ctx), None);
        assert!(!app.admin_active() && !app.elevation.blocking());
        assert!(std::iter::from_fn(|| peer.next()).all(|(_, name, _)| name != "chat"));
        app.publish_admin_offer(&ctx);
        request_admin(&ctx);
        assert_eq!(
            app.confirmed_admin_request(&ctx),
            Some(Request::ElevateChat)
        );
        assert_eq!(app.confirmed_admin_request(&ctx), None);
        app.elevation.bind("a");
        app.elevation.request(Request::ElevateChat);
        assert!(app.admin_active() && !app.elevation.blocking());
        app.elevation.detach();
        assert!(!app.admin_active());
    }

    #[test]
    fn admin_receipt_offer_tracks_the_attached_idle_chat_and_connection() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        design::fonts(&ctx);
        let (bridge, mut peer) = bridge::fixture::pair();
        let mut app =
            Desktop::with_bridge(&ctx, PathBuf::from("Project"), bridge, Default::default());
        app.elevation = State::standard_windows_fixture();
        app.theme.motion = false;
        app.online = true;
        app.model = "fixture".into();
        app.connection_workspace_tools = Some(true);
        app.prefs.expand_tools = true;
        app.session = "work".into();
        app.conversation.attach(&json!({
            "session":{"session_id":"work"},"running":false,
            "replay":[
                {"event":"turn_start","session":"work","turn_id":"t","journal_n":1},
                {"event":"action","session":"work","journal_n":2,"tool":"exec","call_id":"c",
                 "arguments":{"cmd":"Get-Item example.txt"}},
                {"event":"tool_result","session":"work","journal_n":3,"call_id":"c",
                 "tool":"exec","executed":true,"status":"failed","error_kind":"environment",
                 "text":"Access denied.","meta":{"exit_code":1,"cancelled":false,
                 "timed_out":false,"windows_access_hint":"access_denied"}},
                {"event":"turn_end","session":"work","turn_id":"t","journal_n":4,
                 "reason":"interrupted"}
            ]
        }));
        let check = |app: &mut Desktop, expected| {
            let out = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(990., 850.))),
                    ..Default::default()
                },
                |ctx| app.paint(ctx),
            );
            let painted = |text: &str| {
                out.shapes
                    .iter()
                    .any(|s| matches!(&s.shape, Shape::Text(line) if line.galley.text() == text))
            };
            assert!(painted("Access denied."));
            assert!(painted(tr("The command reported access denied. Check the target permissions. Approving a command in Kepik does not change Windows permissions.")));
            let tree = out.platform_output.accesskit_update.as_ref().unwrap();
            let offered = tree
                .nodes
                .iter()
                .any(|(_, node)| node.label() == Some(tr("Request administrator access")));
            assert_eq!(offered, expected);
            assert!(!app.elevation.blocking());
        };
        check(&mut app, true);
        request_admin(&ctx);
        app.connection_workspace_tools = Some(false);
        check(&mut app, false);
        app.connection_workspace_tools = Some(true);
        app.conversation.frame(&json!({
            "event":"turn_start","session":"work","turn_id":"retry","continued_from_turn":"t"
        }));
        check(&mut app, false);
        app.conversation.frame(&json!({
            "event":"turn_end","session":"work","turn_id":"retry","reason":"done"
        }));
        check(&mut app, true);
        app.online = false;
        check(&mut app, false);
        app.online = true;
        app.session.clear();
        check(&mut app, false);
        app.session = "work".into();
        check(&mut app, true);
        request_admin(&ctx);
        app.session = "other".into();
        app.conversation
            .attach(&json!({"session":{"session_id":"other"}}));
        assert!(app.admin_offer_chat().is_some());
        app.elevation.warning_confirmed = true;
        assert_eq!(app.confirmed_admin_request(&ctx), None);
        assert!(!app.elevation.blocking() && peer.next().is_none());
    }

    #[test]
    fn admin_warning_confirmation_is_per_window_and_never_sets_the_default() {
        use egui::accesskit::{Action, ActionRequest};
        let (bridge, _peer) = bridge::fixture::pair();
        let ctx = Context::default();
        ctx.enable_accesskit();
        design::fonts(&ctx);
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Default::default());
        app.elevation.elevated = Some(false);
        app.elevation.request(Request::Send);
        let frame = |app: &mut Desktop, input| {
            let mut action = None;
            let out = ctx.run(input, |ctx| {
                if let Some(request) = app.confirmed_admin_request(ctx) {
                    assert!(action.replace(request).is_none());
                }
            });
            (action, out)
        };
        assert_eq!(frame(&mut app, RawInput::default()).0, None);
        let (request, out) = frame(&mut app, RawInput::default());
        assert_eq!(request, None);
        let tree = out.platform_output.accesskit_update.unwrap();
        let (target, _) = tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some(tr("Authorize and send")))
            .expect("first send warning");
        let mut click = RawInput::default();
        click
            .events
            .push(Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click,
                target: *target,
                data: None,
            }));
        assert_eq!(frame(&mut app, click).0, Some(Request::Send));
        app.elevation.bind("a");
        app.elevation.detach();
        for request in [Request::ElevateChat, Request::Send] {
            app.elevation.request(request);
            assert_eq!(app.confirmed_admin_request(&ctx), Some(request));
            assert!(!app.elevation.blocking() && !app.elevation.paired());
        }
        app.elevation.request(Request::DefaultForNewChats);
        assert_eq!(frame(&mut app, RawInput::default()).0, None);
        assert_eq!(app.elevation.pending(), Some(Request::DefaultForNewChats));
        assert!(!app.prefs.admin_for_new_chats);
    }
    #[test]
    fn uac_warning_is_dismissible_and_cannot_submit_the_draft() {
        let (bridge, _peer) = bridge::fixture::pair();
        let ctx = Context::default();
        ctx.enable_accesskit();
        design::fonts(&ctx);
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Default::default());
        app.theme = design::Theme::new(Color32::BLUE, true, false);
        app.draft = "untouched".into();
        app.elevation.elevated = Some(false);
        app.online = true;
        app.project = Some(PathBuf::from("Project"));
        app.session = "work".into();
        app.conversation
            .attach(&json!({"session":{"session_id":"work"}}));
        app.publish_admin_offer(&ctx);
        for kind in [Request::ElevateChat, Request::DefaultForNewChats] {
            if kind == Request::ElevateChat {
                request_admin(&ctx);
            } else {
                app.elevation.request(kind);
            }
            let input = |events| RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(354., 408.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input(vec![]), |ctx| app.elevation_dialog(ctx));
            let out = ctx.run(input(vec![]), |ctx| app.elevation_dialog(ctx));
            let tree = out.platform_output.accesskit_update.unwrap();
            let action = if kind == Request::ElevateChat {
                "Continue to Windows"
            } else {
                "Use for new chats"
            };
            for label in [tr(action), tr("Cancel")] {
                let button = tree
                    .nodes
                    .iter()
                    .find(|(_, n)| n.label() == Some(label))
                    .unwrap()
                    .1
                    .bounds()
                    .unwrap();
                assert!(button.y0 >= 0. && button.y1 <= 409., "{label}: {button:?}");
            }
            assert_eq!(app.elevation.pending(), Some(kind));
            let escape = Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            };
            let _ = ctx.run(input(vec![escape]), |ctx| app.elevation_dialog(ctx));
            assert!(!app.elevation.blocking());
            assert!(!app.elevation.warning_confirmed);
            assert!(!app.prefs.admin_for_new_chats);
            assert_eq!(app.draft, "untouched");
        }
    }
}

//! Say why a conversation cannot open now, and offer what can be done.
//! One engine is rooted in one folder, so a running reply holds the window.
use super::*;

#[derive(Clone)]
pub(super) enum Way {
    Stop,
    Show(String),
}

pub(super) struct Blocked {
    row: Row,
    /// False while the notice leaves, so its words stay until it is gone.
    pub(super) open: bool,
    pub(super) label: &'static str,
    pub(super) way: Option<Way>,
}

impl Desktop {
    /// A reply holds this row for a while. Short requests are left out:
    /// graying the whole list for each of them would only flicker.
    pub(super) fn held_by_reply(&self, row: &Row) -> bool {
        if self.can_open_row(row) {
            false
        } else if row.cwd == self.project {
            self.elevation.paired() && self.conversation.busy()
        } else {
            self.conversation.busy() || self.library.has_running()
        }
    }

    pub(super) fn looks_unavailable(&self, row: &Row) -> bool {
        self.held_by_reply(row) || (!self.online && !self.can_open_row(row))
    }

    fn blocked_reason(&self, row: &Row) -> (&'static str, Option<Way>) {
        if !self.held_by_reply(row) {
            return (self.navigation_hint(), None);
        }
        let mut others = self.library.background_sessions(&self.session);
        match (self.conversation.busy(), others.next(), others.next()) {
            (true, None, _) if self.stopping() => (tr("Stopping…"), None),
            (true, None, _) => (
                tr("A reply is running. Wait for it or stop it."),
                Some(Way::Stop),
            ),
            (false, Some(id), None) => {
                let running = self.library.recent.iter().find(|r| r.id == *id);
                (
                    tr("Another conversation is still replying. Wait for it to finish."),
                    running
                        .filter(|r| self.can_open_row(r))
                        .map(|r| Way::Show(r.id.clone())),
                )
            }
            _ => (
                tr("Replies are still running. Wait for them to finish."),
                None,
            ),
        }
    }

    pub(super) fn explain_blocked(&mut self, row: &Row) {
        let (label, way) = self.blocked_reason(row);
        self.archived = None;
        self.library.blocked = Some(Blocked {
            row: row.clone(),
            open: true,
            label,
            way,
        });
    }

    /// Follow the reply: the notice leaves by itself once the row can open.
    pub(super) fn refresh_blocked(&mut self) {
        let Some(row) = self
            .library
            .blocked
            .as_ref()
            .filter(|b| b.open)
            .map(|b| &b.row)
        else {
            return;
        };
        let open = !self.can_open_row(row);
        let reason = open.then(|| self.blocked_reason(row));
        if let Some(blocked) = &mut self.library.blocked {
            blocked.open = open;
            if let Some((label, way)) = reason {
                blocked.label = label;
                blocked.way = way;
            }
        }
    }

    pub(super) fn close_blocked(&mut self) {
        if let Some(blocked) = &mut self.library.blocked {
            blocked.open = false;
        }
    }

    pub(super) fn follow_way(&mut self, ctx: &Context, way: Way) {
        match way {
            Way::Stop => self.stop(),
            Way::Show(id) => {
                self.close_blocked();
                if let Some(row) = self.library.recent.iter().find(|r| r.id == id).cloned() {
                    self.select_result(ctx, &row);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, cwd: &str) -> Row {
        Row {
            id: id.into(),
            cwd: Some(PathBuf::from(cwd)),
            ..Default::default()
        }
    }

    fn app(ctx: &Context) -> (Desktop, bridge::fixture::Peer) {
        design::fonts(ctx);
        let (bridge, peer) = bridge::fixture::pair();
        let mut app = Desktop::with_bridge(ctx, None, bridge, Preferences::default());
        app.online = true;
        app.theme.motion = false;
        app.project = Some(PathBuf::from("Almanach"));
        app.session = "here".into();
        (app, peer)
    }

    fn reply(app: &mut Desktop, running: bool) {
        app.conversation.attach(&json!({
            "session":{"session_id":"here"}, "running":running,
            "replay":[{"session":"here","event":"turn_start","turn_id":"t"}]
        }));
        if !running {
            app.conversation
                .attach(&json!({"session":{"session_id":"here"}}));
        }
    }

    #[test]
    fn a_blocked_row_says_why_and_offers_to_stop_the_reply() {
        let ctx = Context::default();
        let (mut app, mut peer) = app(&ctx);
        let far = row("far", "Other");
        reply(&mut app, true);
        assert!(app.looks_unavailable(&far) && !app.looks_unavailable(&row("near", "Almanach")));
        app.select_result(&ctx, &far);
        let blocked = app.library.blocked.as_ref().expect("a click must answer");
        assert!(blocked.open && matches!(blocked.way, Some(Way::Stop)));
        assert_eq!(
            blocked.label,
            tr("A reply is running. Wait for it or stop it.")
        );
        assert!(app.scope.pending.is_none() && peer.next().is_none());

        app.follow_way(&ctx, Way::Stop);
        assert_eq!(peer.next().unwrap().1, "interrupt");
        app.refresh_blocked();
        let blocked = app.library.blocked.as_ref().unwrap();
        assert!(blocked.open && blocked.way.is_none());
        assert_eq!(blocked.label, tr("Stopping…"));

        reply(&mut app, false);
        app.refresh_blocked();
        assert!(!app.library.blocked.as_ref().unwrap().open);
        assert!(!app.looks_unavailable(&far));
    }

    #[test]
    fn a_reply_elsewhere_is_named_and_can_be_shown() {
        let ctx = Context::default();
        let (mut app, mut peer) = app(&ctx);
        app.library.publish(
            &Request::default(),
            &json!({"snapshot":"s","total":1,"next_offset":null,"sessions":[
                {"session_id":"near","title":"Near","cwd":"Almanach","running":true}]}),
        );
        let far = row("far", "Other");
        app.select_result(&ctx, &far);
        let way = app.library.blocked.as_ref().unwrap().way.clone();
        assert!(matches!(&way, Some(Way::Show(id)) if id == "near"));
        app.follow_way(&ctx, way.unwrap());
        let (_, method, params) = peer.next().unwrap();
        assert_eq!(
            (method.as_str(), &params["session_id"]),
            ("attach", &json!("near"))
        );
        assert!(!app.library.blocked.as_ref().unwrap().open);
    }

    #[test]
    fn a_finished_reply_does_not_leave_stop_on_an_unrelated_wait() {
        let ctx = Context::default();
        let (mut app, _peer) = app(&ctx);
        reply(&mut app, true);
        app.select_result(&ctx, &row("other", "Other"));
        assert!(matches!(
            app.library.blocked.as_ref().unwrap().way,
            Some(Way::Stop)
        ));
        app.accounts.request = Some((1, "status".into()));
        reply(&mut app, false);
        app.refresh_blocked();
        let blocked = app.library.blocked.as_ref().unwrap();
        assert!(blocked.open && blocked.way.is_none());
        assert_eq!(blocked.label, tr("Waiting for Kepik…"));
    }

    #[test]
    fn a_short_request_answers_a_click_without_graying_the_list() {
        let ctx = Context::default();
        let (mut app, _peer) = app(&ctx);
        let far = row("far", "Other");
        app.accounts.request = Some((1, "status".into()));
        assert!(!app.can_open_row(&far) && !app.looks_unavailable(&far));
        app.select_result(&ctx, &far);
        let blocked = app.library.blocked.as_ref().unwrap();
        assert!(blocked.open && blocked.way.is_none());
        app.accounts.request = None;
        app.refresh_blocked();
        assert!(!app.library.blocked.as_ref().unwrap().open);
    }
}

//! Explicitly close one interrupted, folderless reply. Only the daemon can
//! check the foreground lease and decide whether the attached prefix still fits.
use crate::design::{control, motion::waiting, shape, type_scale as ty, Kind, Theme};
use crate::{tr, Desktop};
use egui::{vec2, Frame, Label, Margin, RichText, Ui};
use serde_json::{json, Value};

struct Target {
    session: String,
    turn: String,
    last: u64,
}

impl Target {
    fn from_snapshot(v: &Value, current_turn: Option<&str>) -> Option<Self> {
        let session = &v["session"];
        let summary = &v["recovery"];
        let turn = summary["turn_id"].as_str().filter(|s| !s.is_empty())?;
        let last = summary["last_event_n"].as_u64()?;
        if v["attached"] != true
            || v["recovery_required"] != true
            || session["folderless"] != true
            || session["cwd"] != ""
            || v["view_only"] != false
            || session["view_only"] != false
            || v["running"] != false
            || session["running"] != false
            || !v["pending_gates"].as_array()?.is_empty()
            || summary.get("terminal_event_n") != Some(&Value::Null)
            || !summary["in_flight_effects"].as_array()?.is_empty()
            || !summary["steering_facts"].as_array()?.is_empty()
            || session["last_event_n"] != last
            || current_turn != Some(turn)
        {
            return None;
        }
        Some(Self {
            session: session["session_id"].as_str()?.to_owned(),
            turn: turn.into(),
            last,
        })
    }

    fn acknowledged(&self, v: &Value) -> bool {
        v["session_id"] == self.session
            && v["turn_id"] == self.turn
            && v["acknowledged"] == true
            && v["closed_open_turn"] == true
            && v["recovery_required"] == false
            && v["settlements"].as_array().is_some_and(Vec::is_empty)
            && self
                .last
                .checked_add(1)
                .is_some_and(|n| v["through_n"] == n)
    }
}

#[derive(Default, PartialEq)]
enum Stage {
    #[default]
    Ready,
    Review,
    Sending(u64),
    Unconfirmed,
    Reload,
}

#[derive(Clone, Copy)]
enum Action {
    Reload,
    Confirm,
}

#[derive(Default)]
pub(crate) struct Recovery {
    pub(crate) folderless: bool,
    pub(crate) attached: bool,
    target: Option<Target>,
    stage: Stage,
    action: Option<Action>,
    refreshing: Option<u64>,
}

#[derive(Clone)]
struct RecoverySnapshot {
    review: bool,
    active: bool,
    waiting: bool,
    reason: &'static str,
}

impl Recovery {
    pub(crate) fn from_snapshot(v: &Value, turn: Option<&str>) -> Self {
        Self {
            folderless: v["session"]["folderless"] == true,
            attached: v["attached"] == true && v["session"]["cwd"] == "",
            target: Target::from_snapshot(v, turn),
            ..Self::default()
        }
    }

    pub(crate) fn pending(&self) -> bool {
        matches!(self.stage, Stage::Sending(_))
    }

    pub(crate) fn valid_reload(&self, id: u64, v: &Value) -> bool {
        if self.refreshing != Some(id) {
            return true;
        }
        // Never unlock the composer on an incomplete or pre-recovery snapshot.
        v["attached"] == true
            && v["session"]["folderless"] == true
            && v["recovery_required"].is_boolean()
            && v["running"].is_boolean()
            && v["view_only"].is_boolean()
            && v["replay"].is_array()
            && v["session"]["running"] == v["running"]
            && v["session"]["view_only"] == v["view_only"]
            && v["pending_gates"].is_array()
            && self.target.as_ref().is_none_or(|target| {
                v["session"]["session_id"] == target.session
                    && v["session"]["last_event_n"]
                        .as_u64()
                        .is_some_and(|n| n >= target.last)
                    && (self.stage != Stage::Reload
                        || v["replay"].as_array().is_some_and(|events| {
                            events.iter().any(|e| {
                                e["session"] == target.session
                                    && e["event"] == "turn_end"
                                    && e["turn_id"] == target.turn
                                    && e["reason"] == "interrupted"
                                    && e["journal_n"] == target.last.saturating_add(1)
                            })
                        }))
            })
    }

    pub(crate) fn reason(&self) -> &'static str {
        match self.stage {
            Stage::Sending(_) => tr("Updating conversation…"),
            Stage::Unconfirmed => {
                tr("Kepik could not confirm the change. Reload to check the latest reply.")
            }
            Stage::Reload => tr("Reload this conversation before continuing."),
            _ if self.target.is_none() => tr("Reload this conversation before continuing."),
            _ => tr("The last reply may still be running in another window. Reload to check."),
        }
    }

    pub(crate) fn show_with_presence(
        &mut self,
        ui: &mut Ui,
        t: Theme,
        open: bool,
        enabled: bool,
        session: &str,
    ) {
        let id = ui.make_persistent_id(("recovery-card", session));
        let review = self.stage == Stage::Review;
        let active = self.target.is_some() && matches!(self.stage, Stage::Ready | Stage::Review);
        let waiting_state = self.pending() || (!enabled && self.refreshing.is_some());
        let current = open.then(|| RecoverySnapshot {
            review,
            active,
            waiting: waiting_state,
            reason: self.reason(),
        });
        let Some(retained) = crate::design::motion::retain(
            ui.ctx(),
            id,
            current.as_ref(),
            t.motion,
            crate::design::motion::PresenceSpec::STANDARD,
        ) else {
            ui.ctx().data_mut(|d| d.remove::<f32>(id.with("height")));
            return;
        };
        let presence = retained.presence;
        let snap = retained.value;
        let height_id = id.with("height");
        let prev_h = ui.ctx().data(|d| d.get_temp::<f32>(height_id));
        let origin = ui.cursor().min;
        let avail_w = ui.available_width().max(1.);
        let k = presence.spatial.clamp(0., 1.);
        let slide_y = if presence.active { 6. * (1. - k) } else { 0. };
        let mut child = ui.new_child(egui::UiBuilder::new().id_salt(id.with("body")).max_rect(
            egui::Rect::from_min_size(origin + vec2(0., slide_y), vec2(avail_w, 10_000.)),
        ));
        if !presence.active {
            let est_vis_h = (prev_h.unwrap_or(0.) * k).round();
            let clip = egui::Rect::from_min_size(origin, vec2(avail_w, est_vis_h));
            child.set_clip_rect(ui.clip_rect().intersect(clip));
        }
        child.set_opacity(presence.effects);
        if !presence.interactive {
            child.disable();
        }
        self.render_card(&mut child, t, enabled, &snap);
        let natural_h = (child.min_rect().bottom() - origin.y - slide_y).max(0.);
        ui.ctx().data_mut(|d| d.insert_temp(height_id, natural_h));
        let vis_h = if presence.active {
            natural_h
        } else {
            (natural_h * k).round()
        };
        let span_w = child.min_rect().width().max(avail_w);
        ui.advance_cursor_after_rect(egui::Rect::from_min_size(origin, vec2(span_w, vis_h)));
    }

    fn render_card(&mut self, ui: &mut Ui, t: Theme, enabled: bool, snap: &RecoverySnapshot) {
        ui.add_space(12.);
        let width = ui.available_width();
        let review = snap.review;
        let active = snap.active;
        Frame::NONE
            .fill(t.container)
            .corner_radius(shape::LARGE_PLUS)
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.set_width((width - 32.).max(1.));
                ui.spacing_mut().item_spacing = vec2(8., 8.);
                if snap.waiting {
                    waiting(ui, t, tr("Updating conversation…"));
                    return;
                }
                let (title, text) = if review {
                    (
                        tr("Mark this reply as interrupted?"),
                        tr("Your messages and draft will stay here. Nothing will be resent."),
                    )
                } else {
                    (tr("Unfinished reply"), snap.reason)
                };
                ui.add(
                    Label::new(
                        RichText::new(title)
                            .font(ty::emphasized(ty::title_medium()))
                            .color(t.text),
                    )
                    .wrap(),
                );
                if review {
                    ui.add(
                        Label::new(
                            RichText::new(tr("An unfinished answer may disappear."))
                                .font(ty::body_medium())
                                .color(t.text),
                        )
                        .wrap(),
                    );
                }
                ui.add(
                    Label::new(RichText::new(text).font(ty::body_medium()).color(t.muted)).wrap(),
                );
                ui.add_space(4.);
                ui.add_enabled_ui(enabled, |ui| {
                    let available = ui.available_width();
                    let left = if review {
                        tr("Cancel")
                    } else {
                        tr("Review reply")
                    };
                    let right = if review {
                        tr("Mark as interrupted")
                    } else {
                        tr("Reload")
                    };
                    let measure = |label: &str| {
                        ui.painter()
                            .layout_no_wrap(label.into(), ty::emphasized(ty::label_large()), t.text)
                            .size()
                            .x
                            + 36.
                    };
                    let w1 = measure(tr("Review reply")).max(measure(tr("Cancel")));
                    let w2 = if active {
                        measure(tr("Mark as interrupted")).max(measure(tr("Reload")))
                    } else {
                        measure(right)
                    };
                    // The initial review action and the final confirmation have
                    // distinct focus identities and occupy different positions.
                    ui.push_id(("recovery", review), |ui| {
                        let stacked = active && w1 + w2 + 8. > available;
                        let mut actions = |ui: &mut Ui| {
                            if active
                                && control(
                                    ui,
                                    t,
                                    "",
                                    left,
                                    Kind::Tonal,
                                    vec2(if stacked { available } else { w1 }, 40.),
                                )
                                .clicked()
                            {
                                self.stage = if review { Stage::Ready } else { Stage::Review };
                                ui.ctx().request_repaint();
                            }
                            let response = control(
                                ui,
                                t,
                                "",
                                right,
                                Kind::Primary,
                                vec2(
                                    if stacked {
                                        available
                                    } else {
                                        w2.min(available)
                                    },
                                    40.,
                                ),
                            );
                            if response.clicked() && !(review && response.double_clicked()) {
                                self.action = Some(if review {
                                    Action::Confirm
                                } else {
                                    Action::Reload
                                });
                            }
                        };
                        if stacked {
                            actions(ui);
                        } else {
                            ui.horizontal(actions);
                        }
                    });
                });
            });
    }
}

impl Desktop {
    pub(super) fn process_recovery(&mut self) {
        let Some(action) = self.conversation.recovery_ui.action.take() else {
            return;
        };
        if !self.online
            || self.locked()
            || self.project.is_some()
            || self.panel.is_some()
            || !self.conversation.can_review_reply()
            || self.session.is_empty()
        {
            return;
        }
        match action {
            Action::Reload => self.reload_recovery(),
            Action::Confirm => {
                let ui = &self.conversation.recovery_ui;
                let Some(target) = &ui.target else { return };
                if ui.stage != Stage::Review
                    || self.session != target.session
                    || self.conversation.latest_turn() != Some(target.turn.as_str())
                {
                    return;
                }
                let params = json!({
                    "session_id":target.session, "expected_turn_id":target.turn,
                    "expected_event_n":target.last, "reason":"Marked interrupted in Kepik Desktop"
                });
                self.error.clear();
                self.conversation.recovery_ui.stage = self
                    .request("recover", params)
                    .map_or(Stage::Unconfirmed, Stage::Sending);
            }
        }
    }

    fn reload_recovery(&mut self) {
        self.send_on_attach = false;
        self.carry_draft = false;
        self.attach(&self.session.clone());
        self.conversation.recovery_ui.refreshing = self.opening;
    }

    pub(super) fn recovery_reply(&mut self, id: u64, result: Result<Value, String>) {
        if self.conversation.recovery_ui.stage != Stage::Sending(id) {
            return;
        }
        self.conversation.recovery_ui.stage = Stage::Unconfirmed;
        if !self.online
            || self.project.is_some()
            || !self.conversation.can_review_reply()
            || self.opening.is_some()
        {
            return;
        }
        let Some(target) = &self.conversation.recovery_ui.target else {
            return;
        };
        if self.session == target.session
            && self.conversation.latest_turn() == Some(target.turn.as_str())
            && result.as_ref().is_ok_and(|v| target.acknowledged(v))
        {
            self.conversation.recovery_ui.stage = Stage::Reload;
            self.reload_recovery();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bridge::fixture::{pair, Peer},
        Preferences,
    };
    use egui::{Context, Event, FullOutput, Pos2, RawInput, Rect, Shape};

    fn snapshot() -> Value {
        json!({
            "attached":true,"running":false,"view_only":false,"recovery_required":true,
            "session":{"folderless":true,"cwd":"","session_id":"chat","last_event_n":3,
                "running":false,"view_only":false,"model":"fixture"},
            "recovery":{"turn_id":"t","last_event_n":3,"terminal_event_n":null,
                "in_flight_effects":[],"steering_facts":[]},
            "pending_gates":[], "live_tail":[],
            "replay":[
                {"event":"turn_start","session":"chat","turn_id":"t","journal_n":1},
                {"event":"user","session":"chat","text":"Original question","turn_id":"t","journal_n":2},
                {"event":"provider_request","session":"chat","turn_id":"t","journal_n":3}
            ]
        })
    }

    fn acknowledged() -> Value {
        json!({"acknowledged":true,"session_id":"chat","turn_id":"t","through_n":4,
            "closed_open_turn":true,"settlements":[],"recovery_required":false})
    }

    fn recovered() -> Value {
        let mut v = snapshot();
        v["session"]["last_event_n"] = json!(5);
        v["recovery"]["last_event_n"] = json!(5);
        v["recovery"]["terminal_event_n"] = json!(4);
        v["recovery_required"] = json!(false);
        v["replay"].as_array_mut().unwrap().push(json!({
            "event":"turn_end","session":"chat","turn_id":"t","reason":"interrupted","journal_n":4
        }));
        v
    }

    fn desktop() -> (Context, Desktop, Peer) {
        let ctx = Context::default();
        let (bridge, peer) = pair();
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
        app.online = true;
        app.accept_snapshot(&snapshot(), None, false);
        app.draft = "Private draft".into();
        (ctx, app, peer)
    }

    fn start(app: &mut Desktop, peer: &mut Peer) -> u64 {
        app.conversation.recovery_ui.stage = Stage::Review;
        app.conversation.recovery_ui.action = Some(Action::Confirm);
        app.process_recovery();
        let (id, method, params) = peer.next().unwrap();
        assert_eq!(method, "recover");
        assert_eq!(params["session_id"], "chat");
        assert_eq!(params["expected_turn_id"], "t");
        assert_eq!(params["expected_event_n"], 3);
        assert!(params.get("settlements").is_none());
        assert!(!params.to_string().contains("Private draft"));
        assert!(app.locked());
        id
    }

    #[test]
    fn folderless_recovery_waits_for_verified_replay_and_preserves_the_draft() {
        let (ctx, mut app, mut peer) = desktop();
        app.submit();
        app.conversation.recovery_ui.action = Some(Action::Confirm);
        app.process_recovery();
        assert!(peer.next().is_none(), "the first step cannot close a turn");
        let id = start(&mut app, &mut peer);
        app.conversation.recovery_ui.action = Some(Action::Confirm);
        app.process_recovery();
        app.fresh();
        peer.reply(id + 1, "recover", Ok(acknowledged()));
        app.receive(&ctx);
        assert!(app.locked());
        assert!(peer.next().is_none());
        peer.reply(id, "recover", Ok(acknowledged()));
        app.receive(&ctx);
        let (reload, method, params) = peer.next().unwrap();
        assert_eq!(method, "attach");
        assert_eq!(params, json!({"session_id":"chat"}));
        assert!(app.locked() && app.conversation.blocked());
        app.submit();
        assert!(peer.next().is_none());
        let mut stale = snapshot();
        stale["recovery_required"] = json!(false);
        peer.reply(reload, "attach", Ok(stale));
        app.receive(&ctx);
        assert!(app.conversation.blocked());
        assert!(!app.locked());
        app.conversation.recovery_ui.action = Some(Action::Reload);
        app.process_recovery();
        let (reload, method, _) = peer.next().unwrap();
        assert_eq!(method, "attach");
        peer.reply(reload, "attach", Ok(recovered()));
        app.receive(&ctx);
        assert_eq!(app.draft, "Private draft");
        assert!(!app.locked() && !app.conversation.blocked());
        while let Some((_, method, _)) = peer.next() {
            assert_eq!(method, "library", "recovery must never send another prompt");
        }
    }

    #[test]
    fn folderless_recovery_rejects_stale_incomplete_and_failed_responses() {
        let (ctx, mut app, mut peer) = desktop();
        for (field, invalid) in [
            ("acknowledged", json!(false)),
            ("closed_open_turn", Value::Null),
            ("session_id", json!("different")),
            ("turn_id", json!("old")),
            ("through_n", json!(6)),
            ("recovery_required", json!(true)),
            ("settlements", json!([{"decision":"unknown"}])),
            ("settlements", Value::Null),
        ] {
            app.conversation.attach(&snapshot());
            let id = start(&mut app, &mut peer);
            let mut reply = acknowledged();
            reply[field] = invalid;
            peer.reply(id, "recover", Ok(reply));
            app.receive(&ctx);
            assert!(app.conversation.blocked() && !app.locked(), "{field}");
            assert!(app.conversation.recovery_ui.stage == Stage::Unconfirmed);
            assert!(peer.next().is_none());
        }
        app.conversation.attach(&snapshot());
        let id = start(&mut app, &mut peer);
        peer.reply(id, "recover", Err("lease held".into()));
        app.receive(&ctx);
        assert!(!app.locked());
        assert!(app.conversation.blocked());
        assert_eq!(app.draft, "Private draft");
        app.conversation.recovery_ui.action = Some(Action::Confirm);
        app.process_recovery();
        assert!(peer.next().is_none(), "reload required after a refusal");
    }

    #[test]
    fn folderless_recovery_is_scoped_to_the_current_idle_writable_chat() {
        let (_, mut app, mut peer) = desktop();
        for (field, invalid) in [
            ("/attached", json!(false)),
            ("/running", json!(true)),
            ("/view_only", json!(true)),
            ("/session/running", json!(true)),
            ("/session/view_only", json!(true)),
            ("/session/folderless", json!(false)),
            ("/recovery_required", json!(false)),
            ("/pending_gates", json!([{"gate_id":"g"}])),
            ("/recovery/turn_id", json!("other")),
            ("/recovery/last_event_n", json!(4)),
            ("/recovery/terminal_event_n", json!(4)),
            ("/recovery/in_flight_effects", json!([{}])),
            ("/recovery/steering_facts", json!([{}])),
        ] {
            let mut v = snapshot();
            *v.pointer_mut(field).unwrap() = invalid;
            app.conversation.attach(&v);
            assert!(app.conversation.recovery_ui.target.is_none(), "{field}");
            if field == "/session/folderless" {
                assert!(app
                    .conversation
                    .blocked_reason()
                    .unwrap()
                    .contains("/recover"));
            }
            app.conversation.recovery_ui.stage = Stage::Review;
            app.conversation.recovery_ui.action = Some(Action::Confirm);
            app.process_recovery();
            assert!(peer.next().is_none(), "{field}");
        }
        app.conversation.attach(&snapshot());
        assert!(!app
            .conversation
            .blocked_reason()
            .unwrap()
            .contains("/recover"));
        app.conversation.offline();
        assert!(!app.conversation.can_review_reply());
        assert!(peer.next().is_none());
    }

    fn frame(ctx: &Context, app: &mut Desktop, click: Option<(Pos2, bool)>) -> FullOutput {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(425., 490.))),
            ..Default::default()
        };
        if let Some((pos, pressed)) = click {
            input.events.push(Event::PointerMoved(pos));
            input.events.push(Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: Default::default(),
            });
        }
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let enabled = app.online && !app.locked();
                app.conversation.show(ui, &app.theme, enabled);
            });
        });
        app.process_recovery();
        output
    }

    #[test]
    fn folderless_recovery_controls_allow_review_cancel_and_explicit_confirmation() {
        let (ctx, mut app, mut peer) = desktop();
        crate::design::fonts(&ctx);
        frame(&ctx, &mut app, None);
        for label in [
            "Review reply",
            "Cancel",
            "Review reply",
            "Mark as interrupted",
        ] {
            let output = frame(&ctx, &mut app, None);
            let pos = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(text) if text.galley.job.text == tr(label) => {
                        Some(text.pos + text.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}"));
            assert!(peer.next().is_none());
            frame(&ctx, &mut app, Some((pos, true)));
            frame(&ctx, &mut app, Some((pos, false)));
        }
        let (_, method, _) = peer.next().expect("explicit confirmation");
        assert_eq!(method, "recover");
        assert!(peer.next().is_none());
    }
}

//! Explicit review for interrupted turns. Never resubmit the composer or tools.
use super::*;
use design::{control, Kind};

pub(super) struct Review {
    through: u64,
    writes: BTreeMap<String, Option<&'static str>>,
    commands: usize,
    paths: BTreeMap<String, String>,
}

impl Review {
    pub fn from_snapshot(v: &Value) -> Option<Self> {
        if v["recovery_required"] != true
            || v["running"] == true
            || v["view_only"] == true
            || v["session"]["view_only"] == true
        {
            return None;
        }
        let summary = &v["recovery"];
        let mut writes = BTreeMap::new();
        let mut commands = 0;
        let mut actions = BTreeMap::new();
        for effect in summary["in_flight_effects"].as_array()? {
            if effect["disposition"] != "uncertain" {
                continue;
            }
            match effect["tool"].as_str()? {
                "write" | "edit" => {
                    let id = effect["call_id"].as_str()?.to_owned();
                    if id.is_empty() || writes.insert(id, None).is_some() {
                        return None;
                    }
                    // A reused call ID from a different turn must never label
                    // a pending decision. Trust only the precise journal row.
                    if let Some(n) = effect["action_n"].as_u64() {
                        actions.insert(n, (effect["call_id"].as_str()?, effect["tool"].as_str()?));
                    }
                }
                "exec" => commands += 1,
                _ => {}
            }
        }
        let paths = v["replay"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let (id, tool) = *actions.get(&row["journal_n"].as_u64()?)?;
                if row["event"] != "action"
                    || row["tool"] != tool
                    || row["call_id"] != id
                    || row["session"].as_str()? != v["session"]["session_id"].as_str()?
                {
                    return None;
                }
                let path = row["arguments"]["path"]
                    .as_str()?
                    .replace(char::is_control, " ");
                (!path.trim().is_empty()).then(|| (id.to_owned(), path))
            })
            .collect();
        Some(Self {
            through: summary["last_event_n"].as_u64()?,
            writes,
            commands,
            paths,
        })
    }

    fn ready(&self) -> bool {
        self.writes.values().all(Option::is_some)
    }

    fn params(&self, sid: &str) -> Option<Value> {
        (self.ready() && !sid.is_empty()).then(|| {
            json!({
                "session_id":sid,
                "reason":"Operator reviewed the interrupted turn in Desktop",
                "expected_last_event_n":self.through,
                "settlements":self.writes
            })
        })
    }
}

impl Desktop {
    pub(super) fn project_review(&mut self, ui: &mut Ui, height: f32) {
        if self.panel != Some(Panel::Review) || !self.online || self.locked() {
            return;
        }
        let Some(review) = self.review.as_mut() else {
            return;
        };
        let t = self.theme;
        // The confirmation row stays reachable even with large text or a
        // long list of writes. A response never implies consent to a retry.
        ui.spacing_mut().scroll.dormant_handle_opacity = 0.42;
        ScrollArea::vertical()
            .id_salt(("review", &self.session, review.through))
            .animated(t.motion).auto_shrink([false,true])
            .max_height((height-72.).max(96.))
            .show(ui,|ui|{
                ui.set_width((ui.available_width()-6.).max(1.));
                ui.add(Label::new(RichText::new(tr("The interrupted turn will be closed. No tool will be retried. Your draft will stay here."))
                    .font(design::type_scale::body_large())).wrap());
                if review.commands>0 {
                    ui.add_space(8.);
                    ui.add(Label::new(RichText::new(tr("A command may have changed files. Check the project before repeating it."))
                        .font(design::type_scale::body_medium()).color(t.primary)).wrap());
                }
                if !review.writes.is_empty() {
                    ui.add_space(10.);
                    panels::subtitle(ui,t,tr("Check each file change. If you cannot verify it, choose Unknown."));
                    for (id,decision) in &mut review.writes {
                        ui.add_space(8.);
                        ui.push_id(id,|ui|{
                            panels::group(ui,t,|ui|{
                                if let Some(path)=review.paths.get(id) {
                                    ui.add(Label::new(RichText::new(path)
                                        .font(design::type_scale::title_medium()).color(t.text)).wrap());
                                }
                                ui.add(Label::new(RichText::new(id.as_str()).monospace().color(t.muted)).wrap());
                                ui.add_space(6.);
                                preferences::segments(ui,t,decision,[
                                    (Some("applied"),tr("Applied")),
                                    (Some("not_applied"),tr("Not applied")),
                                    (Some("unknown"),tr("Unknown")),
                                ]);
                            });
                        });
                    }
                }
            });
        ui.add_space(16.);
        let ready = review.ready();
        let mut confirm = false;
        let count = review.writes.len();
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), 48.),
            Layout::right_to_left(Align::Center),
            |ui| {
                confirm = ui
                    .add_enabled_ui(ready, |ui| {
                        control(ui, t, "", tr("Resume"), Kind::Primary, vec2(128., 48.))
                    })
                    .inner
                    .clicked();
                if control(ui, t, "", tr("Cancel"), Kind::Soft, vec2(96., 48.)).clicked() {
                    self.panel = None;
                    self.focus = true;
                }
                // Keep progress visible when the first row is far above the fold.
                if count > 1 {
                    let reviewed = review.writes.values().filter(|v| v.is_some()).count();
                    let progress = format!("{reviewed} / {count}");
                    let font = design::type_scale::emphasized(design::type_scale::label_large());
                    let width = ui
                        .painter()
                        .layout_no_wrap(progress.clone(), font.clone(), t.primary)
                        .size()
                        .x;
                    if width <= ui.available_width() {
                        ui.label(RichText::new(progress).font(font).color(t.primary));
                    }
                }
            },
        );
        if confirm {
            if let Some(params) = review.params(&self.session) {
                self.panel = None;
                self.opening = self.request("recover", params);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_file_labels_require_the_exact_session_action_and_call() {
        let mut v = json!({"session":{"session_id":"root"},"recovery_required":true,
            "recovery":{"last_event_n":20,"in_flight_effects":[{
                "action_n":12,"tool":"edit","call_id":"c","disposition":"uncertain"}]},
            "replay":[{"session":"root","journal_n":12,"event":"action","tool":"edit","call_id":"c",
                "arguments":{"path":"calendar/week.rs"}}]});
        let review = Review::from_snapshot(&v).unwrap();
        assert_eq!(review.paths["c"], "calendar/week.rs");
        assert!(!review.ready());
        for (field, wrong) in [
            ("session", json!("other")),
            ("call_id", json!("other")),
            ("journal_n", json!(10)),
            ("tool", json!("write")),
            ("event", json!("result")),
        ] {
            let before = v["replay"][0][field].take();
            v["replay"][0][field] = wrong;
            let review = Review::from_snapshot(&v).unwrap();
            assert!(review.paths.is_empty() && !review.ready(), "{field}");
            v["replay"][0][field] = before;
        }
    }

    #[test]
    fn review_keeps_cancel_and_confirmation_reachable_below_many_changes() {
        let (bridge, mut peer) = bridge::fixture::pair();
        let ctx = Context::default();
        ctx.enable_accesskit();
        fonts(&ctx);
        let mut app = Desktop::with_bridge(
            &ctx,
            Some(PathBuf::from("Almanach")),
            bridge,
            Default::default(),
        );
        app.theme.motion = false;
        app.online = true;
        app.session = "s".into();
        app.panel = Some(Panel::Review);
        let changes = (0..12)
            .map(|i| {
                json!({"call_id":format!("write-request-for-calendar-documentation-{i}"),
            "disposition":"uncertain","tool":"write"})
            })
            .collect::<Vec<_>>();
        app.review = Review::from_snapshot(&json!({"recovery_required":true,
            "recovery":{"last_event_n":44,"in_flight_effects":changes}}));
        let screen = vec2(460., 530.) / 1.3;
        let mut frame = |events| {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, screen)),
                    events,
                    ..Default::default()
                },
                |ctx| app.modal(ctx),
            )
        };
        frame(vec![]);
        frame(vec![]);
        let out = frame(vec![]);
        let tree = out.platform_output.accesskit_update.as_ref().unwrap();
        for (name, enabled) in [(tr("Resume"), false), (tr("Cancel"), true)] {
            let node = tree
                .nodes
                .iter()
                .map(|(_, n)| n)
                .find(|n| n.label() == Some(name))
                .unwrap();
            let rect = node.bounds().unwrap();
            assert_eq!(node.is_disabled(), !enabled);
            assert!(
                rect.y1 <= screen.y as f64
                    && rect.y0 > 0.
                    && rect.x1 <= screen.x as f64
                    && rect.x0 > 0.,
                "{rect:?}"
            );
        }
        frame(vec![Event::Key {
            key: Key::Escape,
            physical_key: Some(Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }]);
        assert!(app.panel.is_none() && peer.next().is_none());
    }

    #[test]
    fn review_is_explicit_snapshot_bound_and_never_resends_text() {
        let mut v = json!({"recovery_required":true,"recovery":{"last_event_n":12,
            "in_flight_effects":[{"call_id":"c","tool":"edit","disposition":"uncertain"},
                {"call_id":"finished","tool":"write","disposition":"completed"}]}});
        let mut review = Review::from_snapshot(&v).unwrap();
        assert!(review.params("s").is_none());
        *review.writes.get_mut("c").unwrap() = Some("unknown");
        let p = review.params("s").unwrap();
        assert_eq!(p["settlements"], json!({"c":"unknown"}));
        assert_eq!(p["expected_last_event_n"], 12);
        assert!(p.get("text").is_none());
        v["running"] = json!(true);
        assert!(Review::from_snapshot(&v).is_none());
        v["running"] = json!(false);
        v["recovery_required"] = json!(false);
        assert!(Review::from_snapshot(&v).is_none());
    }
}

//! Archiving is reversible both from the notice and from the archive filter.
//! Keep actions available without a deadline or an automatic focus jump.
use super::*;
use blocked::Way;
use design::{icon_button, type_scale};

impl Desktop {
    pub(super) fn set_archive(&mut self, id: &str, archive: bool) {
        if self.apply_mark(id, Change::Archive(archive)) {
            if archive {
                self.library.blocked = None;
                self.archived = Some(id.to_owned());
            } else if self.archived.as_deref() == Some(id) {
                self.archived = None;
            }
        }
    }

    pub(crate) fn archive_height(&self, ctx: &Context) -> f32 {
        let presence = design::motion::Presence::sample(
            ctx,
            Id::new("archive-height"),
            self.archived.is_some() || self.library.blocked.as_ref().is_some_and(|b| b.open),
            self.theme.motion,
            design::motion::PresenceSpec::STANDARD,
        );
        64. * presence.spatial.clamp(0., 1.)
    }

    pub(crate) fn archive_notice(&mut self, ctx: &Context) {
        self.refresh_blocked();
        let height = self.archive_height(ctx);
        if height < 0.5 {
            return;
        }
        // Keep the layout steady behind search. The dialog owns the only
        // visible Undo action while it is on screen.
        let history = self.panel == Some(Panel::History)
            || self
                .outgoing
                .as_ref()
                .is_some_and(|o| o.panel == Panel::History);
        TopBottomPanel::bottom("archive-confirmation")
            .frame(Frame::NONE.fill(self.theme.base))
            .exact_height(height)
            .show_separator_line(false)
            .show(ctx, |ui| {
                if !history {
                    let mut bounds = ui.max_rect().shrink2(vec2(12., 0.));
                    bounds.min.y += 4.;
                    self.archive_bar(ui, bounds, height);
                }
            });
    }

    pub(crate) fn archive_bar(&mut self, parent: &mut Ui, mut bounds: Rect, height: f32) {
        let clip = parent.clip_rect().intersect(bounds);
        bounds.set_height(56.);
        let mut child = parent.new_child(UiBuilder::new().id_salt("archive-undo").max_rect(bounds));
        child.set_clip_rect(clip);
        let ui = &mut child;
        // One bar carries both notices. The latest one replaces the other.
        let blocked = self
            .library
            .blocked
            .as_ref()
            .filter(|_| self.archived.is_none());
        let open = self.archived.is_some() || blocked.is_some_and(|b| b.open);
        let (label, way) = blocked.map_or((tr("Conversation archived"), None), |b| {
            (b.label, b.way.clone())
        });
        let action = match (&self.archived, blocked.is_some(), &way) {
            (Some(_), ..) | (None, false, _) => Some(tr("Undo")),
            (None, true, Some(Way::Stop)) => Some(tr("Stop")),
            (None, true, Some(Way::Show(_))) => Some(tr("Show")),
            (None, true, None) => None,
        };
        if !open {
            ui.disable();
        }
        ui.set_opacity((height / 40.).clamp(0., 1.));
        let id = self.archived.clone().unwrap_or_default();
        let t = self.theme;
        let (_, strip) = ui.allocate_space(vec2(ui.available_width(), 56.));
        let bar = Rect::from_center_size(strip.center(), vec2(strip.width().min(512.), 56.));
        ui.painter().rect_filled(bar, shape::MEDIUM, t.inverse);
        let start = bar.left_center() + vec2(16., 0.);
        let actions = if action.is_some() { 142. } else { 54. };
        let mut job = text::LayoutJob::simple(
            label.into(),
            type_scale::body_medium(),
            t.on_inverse,
            bar.width() - actions - 24.,
        );
        job.wrap.max_rows = 2;
        let text = ui.painter().layout_job(job);
        ui.painter()
            .galley(start - vec2(0., text.size().y * 0.5), text, t.on_inverse);
        if open {
            let status = ui.interact(
                Rect::from_min_max(bar.min, bar.max - vec2(actions, 0.)),
                ui.id().with(("archive-status", &id, label)),
                Sense::hover(),
            );
            status.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, label));
            ui.ctx().accesskit_node_builder(status.id, |node| {
                node.set_role(accesskit::Role::Status);
                node.set_live(accesskit::Live::Polite);
                node.set_label(label);
            });
        }
        let actions = Rect::from_min_max(
            pos2(bar.right() + 2. - actions, bar.top() + 4.),
            bar.max - vec2(4., 4.),
        );
        let accent = Theme {
            text: t.inverse_primary,
            primary: t.inverse_primary,
            ..t
        };
        let neutral = Theme {
            text: t.on_inverse,
            primary: t.on_inverse,
            ..t
        };
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("archive-actions")
                .max_rect(actions)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 0.;
                if action.is_some_and(|label| {
                    control(ui, accent, "", label, Kind::Plain, vec2(88., 48.)).clicked()
                }) {
                    if !id.is_empty() {
                        self.set_archive(&id, false);
                    } else if let Some(way) = way {
                        self.follow_way(ui.ctx(), way);
                    }
                }
                if icon_button(
                    ui,
                    neutral,
                    ic::X,
                    tr("Dismiss"),
                    Kind::Plain,
                    Vec2::splat(48.),
                )
                .clicked()
                {
                    self.archived = None;
                    self.close_blocked();
                }
            },
        );
    }
}

#[test]
fn undo_notice_moves_the_workspace_continuously_and_respects_reduced_motion() {
    let ctx = Context::default();
    fonts(&ctx);
    let (bridge, _peer) = bridge::fixture::pair();
    let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
    app.theme.motion = true;
    let mut frame = |time: f64, archived: bool, motion: bool| {
        app.archived = archived.then(|| "local".to_owned());
        app.theme.motion = motion;
        let mut h = 0.;
        let _ = ctx.run(
            RawInput {
                time: Some(time),
                ..Default::default()
            },
            |ctx| {
                app.archive_notice(ctx);
                h = app.archive_height(ctx);
                assert!(
                    (ctx.screen_rect().bottom() - ctx.available_rect().bottom() - h).abs() <= 1.
                );
            },
        );
        h
    };
    assert_eq!(frame(0., false, true), 0.);
    assert_eq!(frame(3., true, true), 0.);
    let moving = frame(3.08, true, true);
    assert!(moving > 0. && moving < 64.);
    assert_eq!(frame(4., true, true), 64.);
    assert_eq!(frame(5., false, true), 64.);
    let hiding = frame(5.08, false, true);
    assert!(hiding > 0. && hiding < 64.);
    assert_eq!(frame(5.09, true, false), 64.);
    assert_eq!(frame(5.10, false, false), 0.);
}

#[test]
fn undo_restores_only_the_archived_thread_and_keeps_other_marks() {
    let dir = tempfile::tempdir().unwrap();
    let (bridge, mut peer) = bridge::fixture::pair();
    let mut app = Desktop::with_bridge(&Context::default(), None, bridge, Preferences::default());
    app.library
        .load_marks(Some(dir.path().join("desktop.json")));
    assert!(app.apply_mark("alpha", Change::Pin(true)));
    app.set_archive("alpha", true);
    app.set_archive("beta", true);
    assert_eq!(app.archived.as_deref(), Some("beta"));
    app.set_archive("beta", false);
    assert!(app.archived.is_none());
    assert!(app.library.marks.get("alpha").archived && app.library.marks.get("alpha").pinned);
    assert!(!app.library.marks.get("beta").archived);
    app.set_archive("alpha", false);
    assert!(app.library.marks.get("alpha").pinned);
    assert!(peer.next().is_none());
}

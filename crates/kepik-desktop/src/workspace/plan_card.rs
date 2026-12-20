//! A session-scoped view of the daemon's checklist, outside the transcript.
use super::*;
use crate::conversation::{PlanState, PlanStepStatus};
use design::motion;

const HEADER: f32 = 44.;
const GAP: f32 = 8.;
const MAX_BODY: f32 = 220.;

/// Measure and paint with the same wrapped text. There is no previous-frame
/// estimate to invalidate when the window narrows or a longer step arrives.
struct Row {
    text: Arc<Galley>,
    icon: &'static str,
    status: &'static str,
    ink: Color32,
    divider: bool,
}

impl Row {
    fn height(&self) -> f32 {
        self.text.size().y.max(20.) + if self.divider { 12. } else { 6. }
    }

    fn show(self, ui: &mut Ui, t: Theme) {
        let (r, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), self.height()), Sense::hover());
        response.widget_info(|| {
            WidgetInfo::labeled(
                WidgetType::Label,
                true,
                format!("{} {}", self.status, self.text.text()),
            )
        });
        if !ui.is_rect_visible(r) {
            return;
        }
        let p = ui.painter();
        if self.divider {
            p.hline(
                r.x_range().shrink(14.),
                r.top() + 2.,
                Stroke::new(1_f32, t.outline),
            );
        }
        let y = r.top() + if self.divider { 9. } else { 3. };
        p.text(
            pos2(r.left() + 22., y + 10.),
            Align2::CENTER_CENTER,
            self.icon,
            design::symbol(18.),
            self.ink,
        );
        p.galley(pos2(r.left() + 40., y), self.text, self.ink);
    }
}

fn rows(p: &Painter, t: Theme, plan: &PlanState, width: f32) -> Vec<Row> {
    let mut rows = Vec::new();
    let width = (width - 64.).max(1.);
    for step in &plan.steps {
        let (icon, status, ink) = match step.status {
            PlanStepStatus::Active => (ic::ARROW_FORWARD, tr("In progress"), t.primary),
            PlanStepStatus::Done => (ic::CHECK_CIRCLE, tr("Done"), t.success),
            PlanStepStatus::Blocked => (ic::WARNING, tr("Blocked"), t.error),
            PlanStepStatus::Pending => (ic::CLOCK, tr("Pending"), t.muted),
        };
        let (font, color) = match step.status {
            PlanStepStatus::Active | PlanStepStatus::Blocked => (type_scale::title_small(), ink),
            PlanStepStatus::Done => (type_scale::body_medium(), t.text),
            PlanStepStatus::Pending => (type_scale::body_medium(), t.muted),
        };
        let mut job = text::LayoutJob::simple(step.text.clone(), font, color, width);
        if let Some(condition) = &step.done_when {
            job.append(
                &format!("\n{} · {condition}", tr("Done when")),
                0.,
                TextFormat::simple(type_scale::body_small(), t.muted),
            );
        }
        rows.push(Row {
            text: p.layout_job(job),
            icon,
            status,
            ink,
            divider: false,
        });
    }
    if !plan.notes.is_empty() && !plan.steps.is_empty() {
        rows.push(Row {
            text: p.layout(
                tr("Working notes").into(),
                type_scale::title_small(),
                t.text,
                width,
            ),
            icon: ic::NOTE_PENCIL,
            status: "",
            ink: t.muted,
            divider: true,
        });
    }
    for note in &plan.notes {
        let kind = match note.kind.as_deref() {
            Some("decision") => tr("Decision"),
            Some("finding") => tr("Finding"),
            Some("hypothesis") => tr("Hypothesis"),
            Some("constraint") => tr("Constraint"),
            Some("pitfall") => tr("Pitfall"),
            _ => "",
        };
        let text = if kind.is_empty() {
            note.text.clone()
        } else {
            format!("{kind} · {}", note.text)
        };
        rows.push(Row {
            text: p.layout(text, type_scale::body_medium(), t.text, width),
            icon: ic::MINUS,
            status: "",
            ink: t.muted,
            divider: false,
        });
    }
    rows
}

fn header(ui: &mut Ui, t: Theme, id: Id, plan: &PlanState, expanded: bool) {
    let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), HEADER), Sense::click());
    let (title, count) = if plan.steps.is_empty() {
        (tr("Working notes"), plan.notes.len().to_string())
    } else {
        (
            tr("Work plan"),
            format!("{}/{}", plan.completed_count(), plan.steps.len()),
        )
    };
    let clicked = response.clicked();
    let open = expanded ^ clicked;
    if clicked {
        ui.ctx().data_mut(|d| d.insert_temp(id, open));
        // The transcript and card use the same height throughout this pass.
        motion::request_repaint_if_visible(ui.ctx(), None);
    }
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::Button,
            response.enabled(),
            open,
            format!("{title} {count}"),
        )
    });
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_expanded(open);
        if let Some(step) = plan.active_step() {
            node.set_description(format!("{} {} · {}", tr("In progress"), step.id, step.text));
        }
    });
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let p = ui.painter();
    Interaction::sample(&response, t).paint(
        p,
        r.shrink(2.),
        CornerRadius::same(shape::MEDIUM),
        t.text,
        t.primary,
    );
    let angle = Spring::FastSpatial.sample(ui.ctx(), id.with("chevron"), open, t.motion);
    motion::chevron(p, pos2(r.left() + 22., r.center().y), angle, t.muted);
    let label = p.text(
        pos2(r.left() + 40., r.center().y),
        Align2::LEFT_CENTER,
        title,
        type_scale::emphasized(type_scale::title_small()),
        t.text,
    );
    let badge = p.layout_no_wrap(count, type_scale::label_medium(), t.on_accent);
    let pill = Rect::from_center_size(
        pos2(r.right() - 22. - badge.size().x * 0.5, r.center().y),
        badge.size() + vec2(16., 6.),
    );
    p.rect_filled(pill, 16, t.accent);
    p.galley(pill.center() - badge.size() * 0.5, badge, t.on_accent);
    if let Some(step) = plan.active_step() {
        let width = pill.left() - label.right() - 28.;
        if !expanded && width > 64. {
            let font = type_scale::body_medium();
            let summary = design::elide(
                p,
                step.text.lines().next().unwrap_or_default(),
                font.clone(),
                width,
            );
            p.text(
                label.right_center() + vec2(14., 0.),
                Align2::LEFT_CENTER,
                summary,
                font,
                t.primary,
            );
        }
    }
}

/// Returns the exact occupied height above the queue, including its gap.
pub(super) fn show(ui: &mut Ui, t: Theme, id: Id, plan: Option<&PlanState>, slot: Rect) -> f32 {
    let Some(retained) = retain(ui.ctx(), id, plan, t.motion, PresenceSpec::STANDARD) else {
        return 0.;
    };
    if slot.height() < HEADER + GAP || slot.width() < 1. {
        return 0.;
    }
    let plan = &retained.value;
    let expanded = ui
        .ctx()
        .data(|d| d.get_temp::<bool>(id))
        .unwrap_or(plan.steps.len() <= 6);
    let body_id = id.with("body");
    // Presence samples are idempotent within a frame. Use the same sample
    // here and inside collapsible so the header remains anchored to the body.
    let body = Presence::sample(
        ui.ctx(),
        body_id.with("presence"),
        expanded,
        t.motion,
        PresenceSpec::FAST,
    );
    let rows = if body.mounted {
        rows(ui.painter(), t, plan, slot.width())
    } else {
        Vec::new()
    };
    let natural = rows.iter().map(Row::height).sum::<f32>() + GAP;
    let room = slot.height() - HEADER - GAP;
    let body_h = natural.min(MAX_BODY).min((room - 64.).max(32.).min(room));
    let height = HEADER + (body_h * body.spatial.clamp(0., 1.)).round();
    let k = retained.presence.spatial.clamp(0., 1.);
    let reserve = ((height + GAP) * k).round();
    let card = Rect::from_min_size(
        pos2(slot.left(), slot.bottom() - reserve),
        vec2(slot.width(), height),
    );
    let mut child = ui.new_child(
        UiBuilder::new()
            .id_salt(id)
            .max_rect(card)
            .layout(Layout::top_down(Align::Min)),
    );
    child.set_clip_rect(child.clip_rect().intersect(slot).intersect(card));
    child.multiply_opacity(retained.presence.effects);
    if !retained.presence.interactive {
        child.disable();
    }
    child.spacing_mut().item_spacing.y = 0.;
    child.painter().rect(
        card,
        shape::LARGE,
        t.container,
        Stroke::new(1_f32, t.outline),
        StrokeKind::Inside,
    );
    header(&mut child, t, id, plan, expanded);
    let opacity = child.opacity();
    motion::collapsible(&mut child, body_id, expanded, t.motion, |ui| {
        // collapsible sets its own opacity. Keep the outer exit fade as well.
        ui.multiply_opacity(opacity);
        ScrollArea::vertical()
            .id_salt(id.with("scroll"))
            .animated(t.motion)
            .min_scrolled_height(0.)
            .max_height(body_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for row in rows {
                    row.show(ui, t);
                }
                ui.add_space(GAP);
            });
    });
    reserve
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::{Action, ActionRequest};
    use std::time::Duration;

    #[test]
    fn plan_card_settles_without_repaints_open_closed_and_absent() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        fonts(&ctx);
        let t = Theme::new(Color32::BLUE, false, true);
        t.apply(&ctx);
        let mut conversation = Conversation::default();
        conversation.attach(&json!({
            "session":{"session_id":"project"},
            "todo":[{"text":"Read","status":"done"},{"id":"s2","text":"Build","status":"active"}],
            "working_notes":[{"text":"Keep the API stable","kind":"constraint"}]
        }));
        let mut target = None;
        let mut open_height = 0.;
        for frame in 0..120 {
            let mut input = RawInput {
                time: Some(frame as f64 / 30.),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(460., 530.))),
                ..Default::default()
            };
            if matches!(frame, 30 | 60) {
                input
                    .events
                    .push(Event::AccessKitActionRequest(ActionRequest {
                        action: Action::Click,
                        target: target.unwrap(),
                        data: None,
                    }));
            }
            let mut height = 0.;
            let out = ctx.run(input, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let slot = ui.max_rect();
                    height = show(
                        ui,
                        t,
                        Id::new("card"),
                        conversation.plan().filter(|_| frame < 90),
                        slot,
                    );
                });
            });
            if frame % 30 >= 27 {
                assert_eq!(
                    out.viewport_output[&ViewportId::ROOT].repaint_delay,
                    Duration::MAX,
                    "frame {frame}"
                );
            }
            match frame {
                29 => {
                    open_height = height;
                    assert!(height > HEADER + GAP);
                    assert!(out
                        .shapes
                        .iter()
                        .any(|s| matches!(&s.shape, Shape::Text(txt)
                        if txt.galley.text().contains("Keep the API stable"))));
                    let label = format!("{} 1/2", tr("Work plan"));
                    target = out
                        .platform_output
                        .accesskit_update
                        .unwrap()
                        .nodes
                        .into_iter()
                        .find_map(|(id, node)| {
                            (node.label() == Some(label.as_str())).then_some(id)
                        });
                }
                32 | 62 => assert!(height > HEADER + GAP && height < open_height),
                59 => assert_eq!(height, HEADER + GAP),
                89 => assert_eq!(height, open_height),
                92 => assert!(height > 0. && height < open_height),
                119 => assert_eq!(height, 0.),
                _ => {}
            }
        }
    }

    #[test]
    fn plan_card_caps_long_checklists_above_the_queue_and_composer() {
        let ctx = Context::default();
        fonts(&ctx);
        let (bridge, _peer) = bridge::fixture::pair();
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
        app.theme.motion = false;
        app.session = "s".into();
        app.conversation.attach(&json!({
            "session":{"session_id":"s","running":true},
            "todo":(0..20).map(|i|json!({"text":format!("Step {i}")})).collect::<Vec<_>>(),
            "queue":[{"qid":"q","text":"Follow up","state":"queued"}]
        }));
        let id = Id::new(("plan-card", &app.session));
        ctx.data_mut(|d| d.insert_temp(id, true));
        for size in [vec2(460., 530.), vec2(920., 760.)] {
            let out = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| app.workspace(ui));
                },
            );
            let rect = |name: &str| {
                out.shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        Shape::Text(txt) if txt.galley.text() == name => {
                            Some(Rect::from_min_size(txt.pos, txt.galley.size()))
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("missing {name}"))
            };
            let title = rect(tr("Work plan"));
            let first = rect("Step 0");
            let queue = rect("Follow up");
            assert!(title.top() > 0. && first.top() > title.bottom());
            assert!(queue.top() > first.bottom());
            assert!(queue.top() - title.top() <= HEADER + MAX_BODY + GAP + 44.);
        }
    }
}

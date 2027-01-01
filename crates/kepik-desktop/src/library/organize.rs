use super::*;
use design::{control, icons as ic, shape, Kind};

mod archive;

enum Action {
    Pin,
    Rename,
    CopyId,
    Usage,
    Archive,
}

fn actions(ui: &mut Ui, t: Theme, row: &Row, show_usage: bool) -> Option<Action> {
    let mut action = None;
    ui.set_width(216.);
    ui.spacing_mut().item_spacing.y = shape::GAP;
    for (glyph, name, candidate) in [
        if row.pinned {
            (ic::UNPIN, tr("Unpin"), Action::Pin)
        } else {
            (ic::PIN, tr("Pin"), Action::Pin)
        },
        (ic::PENCIL_SIMPLE, tr("Rename"), Action::Rename),
        (ic::COPY, tr("Copy conversation ID"), Action::CopyId),
        (ic::GAUGE, tr("Token usage"), Action::Usage),
        if row.archived {
            (ic::UNARCHIVE, tr("Restore"), Action::Archive)
        } else {
            (ic::ARCHIVE, tr("Archive"), Action::Archive)
        },
    ] {
        if matches!(candidate, Action::Usage) && !show_usage {
            continue;
        }
        if panels::action(ui, t, glyph, name) {
            action = Some(candidate);
            ui.close();
        }
    }
    action
}

impl Desktop {
    pub(super) fn more_actions(
        &mut self,
        ui: &mut Ui,
        row: &Row,
        target: Rect,
        body: &Response,
        more_presence: design::motion::Presence,
    ) {
        let t = self.theme;
        let alpha = more_presence.effects.clamp(0., 1.);
        let sense = if more_presence.interactive {
            Sense::click()
        } else {
            Sense::hover()
        };
        let r = ui.interact(target, body.id.with("more"), sense);
        let options = tr("Conversation options");
        let label = match &row.time_hint {
            Some(hint) => format!("{options} · {hint} · {}", row.title),
            None => format!("{options} · {}", row.title),
        };
        if more_presence.interactive {
            r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &label));
        }
        let popup = design::motion::menu_id(r.id);
        if body.secondary_clicked()
            || r.secondary_clicked()
            || ((body.has_focus() || r.has_focus())
                && ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::F10)))
        {
            design::motion::open_menu(ui.ctx(), popup);
        }
        if alpha > 0.002 {
            let state = design::Interaction::sample(&r, t);
            let circle = Rect::from_center_size(target.center(), Vec2::splat(36.));
            state.paint(
                ui.painter(),
                circle,
                18.into(),
                t.text.gamma_multiply(alpha),
                t.primary.gamma_multiply(alpha),
            );
            ui.painter().text(
                target.center(),
                Align2::CENTER_CENTER,
                ic::DOTS_THREE,
                design::symbol(20.),
                t.muted.gamma_multiply(alpha),
            );
        }
        let r = if more_presence.interactive {
            r.on_hover_text(tr("Conversation options"))
        } else {
            r
        };
        let show_usage = row.id == self.session && self.conversation.usage_for(&row.id).is_some();
        let Some(action) =
            design::motion::menu_popup(ui, t, &r, 216., |ui| actions(ui, t, row, show_usage))
                .flatten()
        else {
            return;
        };
        match action {
            Action::Rename => {
                self.library.selection = Some(Selection {
                    name: row.title.clone(),
                    row: row.clone(),
                    from_search: self.panel == Some(Panel::History),
                    focus: true,
                });
                self.panel = Some(Panel::Rename);
            }
            Action::Pin => {
                self.apply_mark(&row.id, Change::Pin(!row.pinned));
            }
            Action::CopyId => ui.ctx().copy_text(row.id.clone()),
            Action::Usage => self.panel = Some(Panel::Usage),
            Action::Archive => self.set_archive(&row.id, !row.archived),
        }
    }

    fn apply_mark(&mut self, id: &str, change: Change) -> bool {
        let save_error = tr("Could not save your changes on this device.");
        if self.library.marks.apply(id, change).is_err() {
            self.library.unavailable = true;
            // History and Rename already display the failure in the dialog.
            if self.panel.is_none() {
                self.error = save_error.into();
            }
            return false;
        }
        if self.library.unavailable && self.error == save_error {
            self.error.clear();
        }
        self.library.unavailable = false;
        self.library.rebuild();
        true
    }

    pub(crate) fn cancel_rename(&mut self) {
        self.panel = self
            .library
            .selection
            .as_ref()
            .filter(|s| s.from_search)
            .map(|_| Panel::History);
        self.focus = self.panel.is_none();
        self.library.focus = self.panel == Some(Panel::History);
    }

    pub(crate) fn finish_rename(&mut self) {
        self.library.selection = None;
    }

    pub(crate) fn rename(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let Some(selection) = self.library.selection.as_mut() else {
            return;
        };
        let width = ui.available_width();
        let frame = Frame::NONE
            .fill(t.surface)
            .corner_radius(shape::MEDIUM)
            .show(ui, |ui| {
                TextEdit::singleline(&mut selection.name)
                    .char_limit(160)
                    .frame(false)
                    .font(design::type_scale::body_large())
                    .vertical_align(Align::Center)
                    .desired_width((width - 32.).max(1.))
                    .min_size(vec2(width, 48.))
                    .margin(Margin::symmetric(16, 12))
                    .hint_text(RichText::new(tr("Conversation title")).color(t.muted))
                    .show(ui)
            });
        let field = frame.inner;
        let response = field.response;
        let stroke = if response.has_focus() {
            Stroke::new(2_f32, t.primary)
        } else if response.hovered() {
            Stroke::new(1_f32, t.text)
        } else {
            Stroke::new(1_f32, t.control_outline)
        };
        ui.painter().rect_stroke(
            frame.response.rect,
            shape::MEDIUM,
            stroke,
            StrokeKind::Inside,
        );
        response.widget_info(|| {
            WidgetInfo::labeled(WidgetType::TextEdit, true, tr("Conversation title"))
        });
        if std::mem::take(&mut selection.focus) {
            response.request_focus();
            let mut state = field.state;
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(selection.name.chars().count()),
                )));
            state.store(ui.ctx(), response.id);
        }
        let save = self.panel == Some(Panel::Rename)
            && response.lost_focus()
            && ui.input(|i| i.key_pressed(Key::Enter));
        ui.add_space(4.);
        panels::subtitle(ui, t, tr("Clear the title to use the first message."));
        if self.library.unavailable {
            ui.colored_label(t.error, tr("Could not save your changes on this device."));
        }
        ui.add_space(16.);
        let id = selection.row.id.clone();
        let name = selection.name.clone();
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), 44.),
            Layout::right_to_left(Align::Center),
            |ui| {
                let yes = control(ui, t, "", tr("Save"), Kind::Primary, vec2(128., 44.)).clicked();
                if ((yes || save) && self.apply_mark(&id, Change::Rename(name)))
                    || control(ui, t, "", tr("Cancel"), Kind::Soft, vec2(96., 44.)).clicked()
                {
                    self.cancel_rename();
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_dialog_renders_outlined_text_field_on_elevated_modal() {
        let ctx = Context::default();
        design::fonts(&ctx);
        let (bridge, _peer) = bridge::fixture::pair();
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
        app.theme.motion = false;
        app.theme.apply(&ctx);
        app.library.selection = Some(Selection {
            name: "Weekly notes".into(),
            row: Row {
                id: "s1".into(),
                title: "Weekly notes".into(),
                ..Default::default()
            },
            from_search: false,
            focus: true,
        });
        app.panel = Some(Panel::Rename);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(720., 640.));
        let mut run = || {
            ctx.run(
                RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| app.modal(ctx),
            )
        };
        run();
        let out = run();
        let t = app.theme;
        assert!(out.shapes.iter().any(|s| matches!(
            &s.shape,
            Shape::Vec(items)
                if items.iter().any(|i| matches!(i, Shape::Rect(r) if r.blur_width > 0.))
                    && items.iter().any(|i| matches!(i, Shape::Rect(r) if r.fill == t.raised))
        )));
        assert!(out.shapes.iter().any(|s| matches!(
            &s.shape,
            Shape::Rect(r)
                if r.corner_radius == CornerRadius::same(shape::MEDIUM)
                    && (r.stroke.color == t.primary || r.stroke.color == t.control_outline)
        )));
    }
}

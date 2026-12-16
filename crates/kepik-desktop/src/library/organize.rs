use super::*;
use design::{control, icons as ic, shape, Kind};

mod archive;

enum Action {
    Pin,
    Rename,
    Archive,
}

fn actions(ui: &mut Ui, t: Theme, row: &Row) -> Option<Action> {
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
        if row.archived {
            (ic::UNARCHIVE, tr("Restore"), Action::Archive)
        } else {
            (ic::ARCHIVE, tr("Archive"), Action::Archive)
        },
    ] {
        if panels::action(ui, t, glyph, name) {
            action = Some(candidate);
            ui.close();
        }
    }
    action
}

impl Desktop {
    pub(super) fn more_actions(&mut self, ui: &mut Ui, row: &Row, target: Rect, body: &Response) {
        let t = self.theme;
        let r = ui.interact(target, body.id.with("more"), Sense::click());
        let options = tr("Conversation options");
        let label = match &row.time_hint {
            Some(hint) => format!("{options} · {hint} · {}", row.title),
            None => format!("{options} · {}", row.title),
        };
        r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, r.enabled(), &label));
        let menu = Popup::menu(&r).frame(
            Frame::popup(ui.style())
                .fill(t.raised)
                .corner_radius(shape::LARGE)
                .inner_margin(6)
                .stroke(Stroke::NONE),
        );
        let popup = menu.get_id();
        if body.secondary_clicked()
            || (body.has_focus() && ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::F10)))
        {
            Popup::open_id(ui.ctx(), popup);
        }
        let state = design::Interaction::sample(&r, t);
        let circle = Rect::from_center_size(target.center(), Vec2::splat(36.));
        state.paint(ui.painter(), circle, 18.into(), t.text, t.primary);
        ui.painter().text(
            target.center(),
            Align2::CENTER_CENTER,
            ic::DOTS_THREE,
            design::symbol(20.),
            t.muted,
        );
        let _ = r.on_hover_text(tr("Conversation options"));
        let Some(action) = menu
            .show(|ui| actions(ui, t, row))
            .and_then(|inner| inner.inner)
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
            Action::Archive => self.set_archive(&row.id, !row.archived),
        }
    }

    fn apply_mark(&mut self, id: &str, change: Change) -> bool {
        if self.library.marks.apply(id, change).is_err() {
            self.library.unavailable = true;
            return false;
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
        let field = TextEdit::singleline(&mut selection.name)
            .char_limit(160)
            .desired_width(f32::INFINITY)
            .margin(Margin::symmetric(16, 14))
            .hint_text(tr("Conversation title"))
            .show(ui);
        let response = field.response;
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

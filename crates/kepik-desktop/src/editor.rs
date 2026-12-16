//! The inline and expanded composer share one TextEdit, draft and selection.
use super::*;

#[derive(Default)]
pub(super) struct Editor {
    pub expanded: bool,
    measured: Vec2,
    reveal: bool,
    reset_cursor: bool,
}

impl Editor {
    pub fn for_edit() -> Self {
        Self {
            reveal: true,
            reset_cursor: true,
            ..Default::default()
        }
    }

    pub fn bindings(&self, mut prefs: Preferences) -> Preferences {
        // Expanded editing always reserves Enter for a line break.
        prefs.ctrl_enter |= self.expanded;
        prefs
    }

    pub fn toggle(&mut self) {
        self.expanded = !self.expanded;
        self.reveal = true;
    }

    pub fn shortcut(&mut self, ctx: &Context) -> bool {
        let toggle =
            ctx.input_mut(|input| self.expanded && input.consume_key(Modifiers::NONE, Key::Escape));
        if toggle {
            self.toggle();
        }
        toggle
    }

    // Use the previous frame's actual wrapped text height. Measuring the draft
    // separately would lay out large pastes twice and miscount emoji clusters.
    pub fn height(&self, available: f32, welcome: bool, narrow: bool, empty: bool) -> f32 {
        if self.expanded {
            return (available - 12.).max(112.);
        }
        let base: f32 = match (welcome, narrow) {
            (true, false) => 152.,
            (true, true) => 132.,
            (false, false) => 122.,
            (false, true) => 112.,
        };
        let cap = (available * 0.46).clamp(base, 310.);
        if empty {
            base
        } else {
            (self.measured.y + 86.).clamp(base, cap)
        }
    }

    pub fn edit(
        &mut self,
        ui: &mut Ui,
        id: Id,
        draft: &mut String,
        ctrl_enter: bool,
        hint: &str,
    ) -> Response {
        if std::mem::take(&mut self.reset_cursor) {
            // Clear the undo stack and selection of the previous draft.
            egui::text_edit::TextEditState::default().store(ui.ctx(), id);
        }
        let size = ui.available_size();
        let out = emoji::text_edit(ui, draft, |edit| {
            edit.id(id)
                .frame(false)
                .font(design::type_scale::body_large())
                .desired_rows(1)
                .min_size(size)
                .desired_width(size.x)
                .hint_text(hint)
                .return_key(KeyboardShortcut::new(
                    if ctrl_enter {
                        Modifiers::NONE
                    } else {
                        Modifiers::SHIFT
                    },
                    Key::Enter,
                ))
        });
        let measured = vec2(size.x, out.galley.size().y);
        let reflow = self.measured.x != measured.x;
        if measured != self.measured {
            self.measured = measured;
            ui.ctx().request_repaint();
        }
        if std::mem::take(&mut self.reveal) || (reflow && out.response.has_focus()) {
            if let Some(range) = out.state.cursor.range(&out.galley) {
                let caret = out
                    .galley
                    .pos_from_cursor(range.primary)
                    .translate(out.galley_pos.to_vec2());
                ui.scroll_to_rect(caret.expand(3.), None);
            }
        }
        out.response
    }
}

#[cfg(test)]
mod tests;

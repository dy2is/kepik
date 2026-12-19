//! The inline and expanded composer share one TextEdit, draft and selection.
use super::*;
use std::hash::{Hash, Hasher};

#[derive(Clone, Copy, PartialEq, Eq)]
struct MeasureKey {
    draft_hash: u64,
    draft_len: usize,
    width_bits: u32,
    ppp_bits: u32,
}

fn hash_draft(draft: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    draft.hash(&mut h);
    h.finish()
}

#[derive(Default)]
pub(super) struct Editor {
    pub expanded: bool,
    measured: Vec2,
    measure_cache: Option<(MeasureKey, f32)>,
    #[cfg(test)]
    measure_hits: usize,
    #[cfg(test)]
    measure_misses: usize,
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

    pub fn clear_cache(&mut self) {
        self.measure_cache = None;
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

    /// Synchronously measure the draft's wrapped text height before laying out
    /// `dock_position` and the transcript rect, eliminating 1-frame height jumps
    /// on draft switch, paste, wrap, and resize.
    pub fn sync_height(&mut self, ui: &Ui, draft: &str, inner_width: f32) {
        let inner_width = inner_width.max(1.);
        if draft.is_empty() {
            self.measured = vec2(inner_width, 0.);
            self.measure_cache = None;
            return;
        }
        let key = MeasureKey {
            draft_hash: hash_draft(draft),
            draft_len: draft.len(),
            width_bits: inner_width.to_bits(),
            ppp_bits: ui.ctx().pixels_per_point().to_bits(),
        };
        if let Some((cached_key, cached_h)) = self.measure_cache {
            if cached_key == key {
                self.measured = vec2(inner_width, cached_h);
                #[cfg(test)]
                {
                    self.measure_hits += 1;
                }
                return;
            }
        }
        #[cfg(test)]
        {
            self.measure_misses += 1;
        }
        let job = egui::text::LayoutJob::simple(
            draft.to_owned(),
            FontId::proportional(17.),
            Color32::WHITE,
            inner_width,
        );
        let h = ui.fonts(|f| f.layout_job(job)).size().y;
        self.measured = vec2(inner_width, h);
        self.measure_cache = Some((key, h));
    }

    pub fn inline_height(&self, available: f32, welcome: bool, narrow: bool, empty: bool) -> f32 {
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

    #[cfg(test)]
    pub fn height(&self, available: f32, welcome: bool, narrow: bool, empty: bool) -> f32 {
        if self.expanded {
            return (available - 12.).max(112.);
        }
        self.inline_height(available, welcome, narrow, empty)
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
        if !draft.is_empty() {
            let key = MeasureKey {
                draft_hash: hash_draft(draft),
                draft_len: draft.len(),
                width_bits: size.x.to_bits(),
                ppp_bits: ui.ctx().pixels_per_point().to_bits(),
            };
            self.measure_cache = Some((key, measured.y));
        } else {
            self.measure_cache = None;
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

#[cfg(test)]
mod sync_tests {
    use super::*;

    #[test]
    fn sync_height_caches_identical_draft_and_updates_without_lag() {
        let ctx = Context::default();
        design::fonts(&ctx);
        let mut editor = Editor::default();
        let long_draft = "Wrapping line for synchronous height measurement. ".repeat(8);

        for step in 0..3 {
            let _ = ctx.run(RawInput::default(), |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    editor.sync_height(ui, &long_draft, 240.);
                });
            });
            if step == 0 {
                assert!(editor.measured.y > 40.);
            }
        }
        assert_eq!(editor.measure_misses, 1);
        assert_eq!(editor.measure_hits, 2);

        // Changing width invalidates and updates height synchronously in the same frame.
        let _ = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                editor.sync_height(ui, &long_draft, 120.);
            });
        });
        assert_eq!(editor.measure_misses, 2);
        assert!(editor.measured.y > 80.);

        editor.clear_cache();
        assert!(editor.measure_cache.is_none());
    }
}

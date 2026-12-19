//! A model name alone never enables controls. The session reports its own levels.
use super::*;
use crate::design::icons as ic;
use design::{control, Kind};

#[derive(Default)]
pub struct Effort {
    pub pending: Option<u64>,
    state: Value,
    error: String,
}
impl Effort {
    pub fn from_snapshot(v: &Value) -> Self {
        Self {
            state: v.clone(),
            ..Default::default()
        }
    }
    fn available(&self, sid: &str, model: &str) -> bool {
        !sid.is_empty()
            && self.state["session_id"] == sid
            && self.state["model"] == model
            && self.state["supported"] == true
            && self.state["levels"]
                .as_array()
                .is_some_and(|v| !v.is_empty())
    }
}
fn label(id: &str) -> &'static str {
    tr(match id {
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Very high",
        "max" => "Maximum",
        "off" => "Model controlled",
        _ => "Default",
    })
}
impl Desktop {
    pub fn load_effort(&mut self) {
        self.effort = Default::default();
        self.effort.pending = self.request("reasoning", json!({"session_id":self.session}));
    }
    pub fn effort_reply(&mut self, id: u64, result: Result<Value, String>) {
        if self.effort.pending != Some(id) {
            return;
        }
        self.effort.pending = None;
        match result {
            Ok(v) if v["session_id"] == self.session && v["model"] == self.model => {
                self.effort = Effort::from_snapshot(&v);
                if self.panel == Some(Panel::Effort) {
                    self.panel = None;
                    self.focus = true;
                }
            }
            Ok(_) => self.effort.error = tr("Incomplete session snapshot.").into(),
            Err(msg) => self.effort.error = msg,
        }
    }
    pub fn has_effort(&self) -> bool {
        self.effort.available(&self.session, &self.model)
    }
    pub(crate) fn effort_label(&self) -> &'static str {
        label(self.effort.state["effort"].as_str().unwrap_or_default())
    }
    fn effort_choice_ids(&self) -> Vec<&'static str> {
        let Some(levels) = self.effort.state["levels"].as_array() else {
            return vec![];
        };
        ["default", "off", "low", "medium", "high", "xhigh", "max"]
            .into_iter()
            .filter(|id| matches!(*id, "default" | "off") || levels.iter().any(|v| v == *id))
            .collect()
    }
    pub(crate) fn effort_menu_body_height(&self) -> f32 {
        let err_h = if self.effort.error.is_empty() {
            0.
        } else {
            22.
        };
        if self.effort.pending.is_some() || !self.has_effort() {
            return 52. + err_h;
        }
        let n = self.effort_choice_ids().len().max(1) as f32;
        n * 36. + (n - 1.) * design::shape::GAP + 16. + err_h
    }
    pub fn effort_button(&mut self, ui: &mut Ui, compact: bool) {
        let level = label(self.effort.state["effort"].as_str().unwrap_or_default());
        let tip = format!("{} · {level}", tr("Reasoning effort"));
        let height = 36.;
        let button = if compact {
            design::icon_button(
                ui,
                self.theme,
                ic::BRAIN,
                &tip,
                Kind::Plain,
                Vec2::splat(height),
            )
        } else {
            let text_w = ui
                .painter()
                .layout_no_wrap(
                    level.into(),
                    design::type_scale::label_large(),
                    self.theme.text,
                )
                .size()
                .x;
            let width = (text_w + 48.).clamp(76., 124.);
            control(
                ui,
                self.theme,
                ic::BRAIN,
                level,
                Kind::Plain,
                vec2(width, height),
            )
            .on_hover_text(tip)
        };
        let open = self.panel == Some(Panel::Effort);
        ui.ctx()
            .accesskit_node_builder(button.id, |node| node.set_expanded(open));
        self.effort_anchor = Some(button.rect);
        if button.clicked() {
            if open {
                self.close_popover();
            } else {
                self.cancel_picker_requests();
                self.panel = Some(Panel::Effort);
            }
            self.popover_toggled = true;
        }
    }
    pub fn effort_popover(&mut self, ui: &mut Ui) {
        self.render_effort_options(ui, false, 36.);
    }
    pub fn effort_options(&mut self, ui: &mut Ui) {
        self.render_effort_options(ui, true, 48.);
    }
    fn render_effort_options(&mut self, ui: &mut Ui, show_subtitle: bool, row_height: f32) {
        let t = self.theme;
        if !self.effort.error.is_empty() {
            ui.colored_label(t.error, &self.effort.error);
        }
        if self.effort.pending.is_some() {
            design::motion::waiting(ui, t, tr("Waiting for Kepik…"));
            return;
        }
        if !self.has_effort() {
            panels::subtitle(
                ui,
                t,
                if self.session.is_empty() {
                    tr("Choose a model to start a conversation first.")
                } else {
                    tr("This connection has no adjustable reasoning level for this model.")
                },
            );
            return;
        }
        if show_subtitle {
            panels::subtitle(
                ui,
                t,
                tr("Applies to this conversation. Higher levels may increase time and cost."),
            );
        }
        let current = self.effort.state["override"].as_str().unwrap_or("default");
        let mut next = None;
        let choices = self.effort_choice_ids();
        ui.add_enabled_ui(self.online && !self.locked(), |ui| {
            next = effort_choices(ui, t, &choices, current, row_height);
        });
        if let Some(id) = next {
            self.effort.pending =
                self.request("reasoning", json!({"session_id":self.session,"effort":id}));
        }
    }
}
fn effort_choices<'a>(
    ui: &mut Ui,
    t: Theme,
    choices: &[&'a str],
    current: &str,
    row_height: f32,
) -> Option<&'a str> {
    let mut next = None;
    let compact = row_height < 42.;
    ui.spacing_mut().item_spacing.y = design::shape::GAP;
    for (i, &id) in choices.iter().enumerate() {
        let selected = id == current;
        let (surface, ink) = if selected {
            (t.accent, t.on_accent)
        } else if compact {
            (Color32::TRANSPARENT, t.text)
        } else {
            (t.base, t.text)
        };
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), row_height), Sense::click());
        response.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::RadioButton,
                response.enabled(),
                selected,
                label(id),
            )
        });
        if response.gained_focus() {
            response.scroll_to_me(None);
        }
        let state = design::Interaction::sample(&response, t);
        let radius = if selected {
            CornerRadius::same(if compact {
                design::shape::MEDIUM
            } else {
                design::shape::LARGE
            })
        } else if compact {
            CornerRadius::same(design::shape::MEDIUM)
        } else {
            state.list_radius(i == 0, i + 1 == choices.len())
        };
        let p = ui.painter();
        if surface != Color32::TRANSPARENT {
            p.rect_filled(rect, radius, surface);
        }
        state.paint(p, rect, radius, ink, if selected { ink } else { t.primary });
        let font = if compact {
            if selected {
                design::type_scale::emphasized(design::type_scale::label_large())
            } else {
                design::type_scale::label_large()
            }
        } else if selected {
            design::type_scale::title_medium()
        } else {
            design::type_scale::body_large()
        };
        p.text(
            rect.left_center() + vec2(if compact { 12. } else { 16. }, 0.),
            Align2::LEFT_CENTER,
            label(id),
            font,
            ink,
        );
        if selected {
            p.text(
                rect.right_center() - vec2(if compact { 16. } else { 24. }, 0.),
                Align2::CENTER_CENTER,
                ic::CHECK,
                design::symbol(if compact { 18. } else { 20. }),
                ink,
            );
        }
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() && !selected {
            next = Some(id);
        }
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_matching_session_may_offer_effort() {
        let state = Effort::from_snapshot(
            &json!({"session_id":"abc","model":"test","levels":["medium"],"supported":true}),
        );
        assert!(state.available("abc", "test"));
        assert!(!state.available("xyz", "test"));
        assert!(!state.available("abc", "different"));
        assert!(!Effort::default().available("abc", "test"));
    }
}

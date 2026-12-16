//! A model name alone never enables controls. The session reports its own levels.
use super::*;
use design::{control, Kind};
use egui_phosphor::regular as ic;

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
    pub fn effort_button(&mut self, ui: &mut Ui, compact: bool) {
        let level = label(self.effort.state["effort"].as_str().unwrap_or_default());
        let tip = format!("{} · {level}", tr("Reasoning effort"));
        let button = if compact {
            design::icon_button(ui, self.theme, ic::BRAIN, &tip, Kind::Plain, vec2(40., 42.))
        } else {
            control(
                ui,
                self.theme,
                ic::BRAIN,
                level,
                Kind::Plain,
                vec2(124., 42.),
            )
            .on_hover_text(tip)
        };
        if button.clicked() {
            self.panel = Some(Panel::Effort);
        }
    }
    pub fn effort_options(&mut self, ui: &mut Ui) {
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
        panels::subtitle(
            ui,
            t,
            tr("Applies to this conversation. Higher levels may increase time and cost."),
        );
        let current = self.effort.state["override"].as_str().unwrap_or("default");
        let mut next = None;
        ui.add_enabled_ui(self.online && !self.locked(), |ui| {
            for id in ["default", "off", "low", "medium", "high", "xhigh", "max"] {
                if !matches!(id, "default" | "off")
                    && !self.effort.state["levels"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|v| v == id)
                {
                    continue;
                }
                let chosen = current == id;
                if control(
                    ui,
                    t,
                    if chosen { ic::CHECK } else { "" },
                    label(id),
                    if chosen { Kind::Tonal } else { Kind::Plain },
                    vec2(ui.available_width(), 42.),
                )
                .clicked()
                    && !chosen
                {
                    next = Some(id);
                }
            }
        });
        if let Some(id) = next {
            self.effort.pending =
                self.request("reasoning", json!({"session_id":self.session,"effort":id}));
        }
    }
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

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
    fn about(&self, sid: &str, model: &str) -> bool {
        !sid.is_empty() && self.state["session_id"] == sid && self.state["model"] == model
    }
    fn available(&self, sid: &str, model: &str) -> bool {
        self.about(sid, model)
            && self.state["supported"] == true
            && ["choices", "levels"]
                .iter()
                .any(|key| self.state[key].as_array().is_some_and(|v| !v.is_empty()))
    }
    /// The person may set the levels of this model by hand.
    fn configurable(&self, sid: &str, model: &str) -> bool {
        self.about(sid, model) && self.state["configurable"] == true
    }
    pub(crate) fn default_gemini(&self, sid: &str, model: &str) -> bool {
        self.about(sid, model)
            && self.state["provider"] == ""
            && self.state["reasoning_protocol"] == "gemini"
    }
    /// A delayed event from the previous connection can have exactly the
    /// same session and model IDs. Older daemons omit the provider.
    pub(crate) fn same_provider(&self, value: &Value) -> bool {
        self.state["provider"].is_null()
            || value["provider"].is_null()
            || self.state["provider"] == value["provider"]
    }
    fn current(&self) -> &str {
        self.state["override"].as_str().unwrap_or("default")
    }
    /// What to offer, in order. An older daemon only sends the levels.
    fn choices(&self) -> Vec<String> {
        let ids = |key: &str| -> Vec<String> {
            let list = self.state[key].as_array().into_iter().flatten();
            list.filter_map(|v| v.as_str().map(str::to_owned)).collect()
        };
        if self.state["choices"].is_array() {
            return ids("choices");
        }
        let mut levels = ids("levels");
        levels.retain(|id| !matches!(id.as_str(), "default" | "off"));
        // Levels this version does not know come last, in the order received.
        levels.sort_by_key(|id| ORDER.iter().position(|o| o == id).unwrap_or(ORDER.len()));
        ["default", "off"]
            .map(str::to_owned)
            .into_iter()
            .chain(levels)
            .collect()
    }
    fn text(&self, id: &str) -> String {
        let name = label(id);
        let known = self.state["default"].as_str().or_else(|| {
            self.state["effort"]
                .as_str()
                .filter(|_| self.current() == id)
        });
        match known.filter(|known| id == "default" && !matches!(*known, "default" | "off")) {
            Some(level) => format!("{name} ({})", label(level)),
            None => name.to_owned(),
        }
    }
    fn origin(&self) -> Option<&'static str> {
        match self.state["origin"].as_str()? {
            "verified" => Some("Levels verified for this connection."),
            "reported" => Some("Levels listed by the service."),
            "standard" => Some("The service lists no levels. These are the standard ones."),
            "manual" => Some("Levels set by you."),
            _ => None,
        }
    }
}
/// Wide enough for the longest usual choice, "Auto" and its level.
pub(crate) const BUTTON_MAX: f32 = 140.;
const NOTE_INSET: i8 = 12;
const NOTE_GAP: f32 = 8.;
const ORDER: [&str; 8] = [
    "none", "minimal", "low", "medium", "high", "xhigh", "max", "on",
];
/// A level this version does not know keeps the name the service gave it.
pub(crate) fn label(id: &str) -> &str {
    if preferences::locale::is_french() {
        // The contrast setting uses the same English words. A level is feminine.
        match id {
            "medium" => return "Moyenne",
            "high" => return "Élevée",
            _ => {}
        }
    }
    tr(match id {
        "none" => "No reasoning",
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Very high",
        "max" => "Maximum",
        "on" => "On",
        "off" => "Decided by the model",
        "default" | "" => "Auto",
        id => return id,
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
                if v["composer"]["inputs"].is_object() {
                    self.inputs = v["composer"]["inputs"].clone();
                }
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
    /// Whether the composer shows the control. A model without known levels
    /// keeps it when the person can add them.
    pub fn has_effort(&self) -> bool {
        self.effort.available(&self.session, &self.model)
            || self.effort.configurable(&self.session, &self.model)
    }
    pub(crate) fn active_model_has_fixed_levels(&self) -> bool {
        self.effort.about(&self.session, &self.model) && self.effort.state["configurable"] == false
    }
    pub(crate) fn effort_label(&self) -> String {
        if !self.effort.available(&self.session, &self.model)
            && self.effort.configurable(&self.session, &self.model)
        {
            tr("Reasoning").into()
        } else {
            self.effort.text(self.effort.current())
        }
    }
    fn effort_note(&self) -> Option<&str> {
        if self.effort.available(&self.session, &self.model) {
            self.effort.origin().map(tr)
        } else {
            Some(tr("The service lists no reasoning level for this model."))
        }
    }
    pub(crate) fn effort_menu_body_height(&self, ctx: &Context, width: f32) -> f32 {
        let text_h = |text: &str, width: f32| {
            let font = design::type_scale::body_medium();
            let galley = ctx.fonts(|f| f.layout(text.to_owned(), font, self.theme.muted, width));
            galley.size().y + ctx.style().spacing.item_spacing.y
        };
        let error = Some(self.effort.error.as_str()).filter(|e| !e.is_empty());
        let err_h = error.map_or(0., |text| text_h(text, width));
        if self.effort.pending.is_some() || !self.has_effort() {
            return 52. + err_h;
        }
        let rows = if self.effort.available(&self.session, &self.model) {
            self.effort.choices().len() as f32
        } else {
            0.
        };
        let rows = rows + f32::from(u8::from(self.effort.state["configurable"] == true));
        let note_h = self.effort_note().map_or(0., |text| {
            NOTE_GAP + text_h(text, width - 2. * f32::from(NOTE_INSET))
        });
        rows * (36. + design::shape::GAP) + note_h + 16. + err_h
    }
    pub fn effort_button(&mut self, ui: &mut Ui, compact: bool) {
        let level = self.effort_label();
        let tip = if self.effort.available(&self.session, &self.model) {
            format!("{} · {level}", tr("Reasoning"))
        } else {
            tr("Set reasoning levels…").to_owned()
        };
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
                    level.clone(),
                    design::type_scale::label_large(),
                    self.theme.text,
                )
                .size()
                .x;
            let width = (text_w + 48.).clamp(76., BUTTON_MAX);
            control(
                ui,
                self.theme,
                ic::BRAIN,
                &level,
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
        let available = self.effort.available(&self.session, &self.model);
        if show_subtitle && available {
            panels::subtitle(
                ui,
                t,
                tr("Applies to this conversation. Higher levels may increase time and cost."),
            );
        }
        let mut next = None;
        if available {
            let choices: Vec<_> = self
                .effort
                .choices()
                .into_iter()
                .map(|id| (self.effort.text(&id), id))
                .collect();
            ui.add_enabled_ui(self.online && !self.locked(), |ui| {
                next = effort_choices(ui, t, &choices, self.effort.current(), row_height);
            });
        }
        if let Some(note) = self.effort_note() {
            // Level with the text of the choices above.
            ui.add_space(NOTE_GAP);
            Frame::NONE
                .inner_margin(Margin::symmetric(NOTE_INSET, 0))
                .show(ui, |ui| panels::subtitle(ui, t, note));
        }
        let mut configure = false;
        if self.effort.configurable(&self.session, &self.model) {
            let size = vec2(ui.available_width(), row_height);
            configure = control(
                ui,
                t,
                ic::SLIDERS_HORIZONTAL,
                tr("Set reasoning levels…"),
                Kind::Plain,
                size,
            )
            .clicked();
        }
        if let Some(id) = next {
            self.effort.pending =
                self.request("reasoning", json!({"session_id":self.session,"effort":id}));
        }
        if configure {
            let provider = self.effort.state["provider"].as_str().unwrap_or_default();
            let (provider, model) = (provider.to_owned(), self.model.clone());
            self.open_model_facts(&provider, &model);
        }
    }
}

/// Pairs of a label and the ID sent to the daemon.
fn effort_choices(
    ui: &mut Ui,
    t: Theme,
    choices: &[(String, String)],
    current: &str,
    row_height: f32,
) -> Option<String> {
    let mut next = None;
    let compact = row_height < 42.;
    ui.spacing_mut().item_spacing.y = design::shape::GAP;
    for (i, (text, id)) in choices.iter().enumerate() {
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
            WidgetInfo::selected(WidgetType::RadioButton, response.enabled(), selected, text)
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
            design::elide(p, text, font.clone(), (rect.width() - 52.).max(1.)),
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
        if response
            .on_hover_text(text)
            .on_hover_cursor(CursorIcon::PointingHand)
            .clicked()
            && !selected
        {
            next = Some(id.clone());
        }
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_choices_preserve_wire_order_unknown_values_and_actual_override() {
        let state = Effort::from_snapshot(&json!({
            "session_id":"abc","model":"test","levels":["medium"],"supported":true,
            "choices":["default","none","low","turbo","max"],
            "override":"default","effort":"max","default":"high","origin":"reported"
        }));
        assert_eq!(state.choices(), ["default", "none", "low", "turbo", "max"]);
        assert_eq!(state.current(), "default");
        assert_eq!(state.text("turbo"), "turbo");
        assert_eq!(state.text("none"), tr("No reasoning"));
        assert_eq!(state.text("off"), tr("Decided by the model"));
        assert_eq!(
            state.text("default"),
            format!("{} ({})", tr("Auto"), tr("High"))
        );
        assert_eq!(Effort::default().text("default"), tr("Auto"));
        // The level Kepik sends counts, even if the service names none.
        let sent = Effort::from_snapshot(&json!({"override":"default","effort":"high"}));
        assert_eq!(
            sent.text("default"),
            format!("{} ({})", tr("Auto"), tr("High"))
        );
        assert_eq!(state.origin(), Some("Levels listed by the service."));
        let verified = Effort::from_snapshot(&json!({"origin":"verified"}));
        assert_eq!(
            verified.origin(),
            Some("Levels verified for this connection.")
        );
        let older = Effort::from_snapshot(&json!({"levels":["max","other","low","minimal","on"]}));
        assert_eq!(
            older.choices(),
            ["default", "off", "minimal", "low", "max", "on", "other"]
        );
    }

    #[test]
    fn the_note_lines_up_with_the_choices_and_fits_the_menu() {
        let ctx = Context::default();
        design::fonts(&ctx);
        let (bridge, _peer) = bridge::fixture::pair();
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
        app.online = true;
        app.session = "s".into();
        app.model = "m".into();
        app.effort = Effort::from_snapshot(&json!({"session_id":"s","model":"m","supported":true,
            "choices":["default","low","high"],"override":"high","origin":"reported"}));
        let mut draw = |width: f32| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600., 400.))),
                ..Default::default()
            };
            let mut used = 0.;
            let out = ctx.run(input, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    ui.set_width(width);
                    used = ui.scope(|ui| app.effort_popover(ui)).response.rect.height();
                });
            });
            (app.effort_menu_body_height(&ctx, width) - used, out)
        };
        let (spare, out) = draw(210.);
        assert!(spare >= 0.);
        // A note that takes a second line gets the room for it.
        for width in (140..210).step_by(5) {
            let (room, _) = draw(width as f32);
            assert!((room - spare).abs() < 1., "{width}: {room}, not {spare}");
        }
        let place = |text: &str| {
            let rect = out.shapes.iter().find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == text => {
                    Some(Rect::from_min_size(t.pos, t.galley.size()))
                }
                _ => None,
            });
            rect.unwrap()
        };
        let (last, note) = (
            place(tr("High")),
            place(tr("Levels listed by the service.")),
        );
        assert_eq!(last.left(), note.left());
        assert!(note.top() - last.center().y >= 18. + NOTE_GAP);
    }

    #[test]
    fn a_model_with_no_levels_offers_configuration_only_in_its_session() {
        let ctx = Context::default();
        let (bridge, _peer) = bridge::fixture::pair();
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Preferences::default());
        app.session = "here".into();
        app.model = "unlisted".into();
        let mut state =
            json!({"session_id":"here","model":"unlisted","supported":false,"configurable":true});
        app.effort = Effort::from_snapshot(&state);
        assert!(app.has_effort());
        assert_eq!(app.effort_label(), tr("Reasoning"));
        assert_eq!(
            app.effort_note(),
            Some(tr("The service lists no reasoning level for this model."))
        );
        for key in ["session_id", "model", "configurable"] {
            let good = state[key].take();
            app.effort = Effort::from_snapshot(&state);
            assert!(!app.has_effort());
            state[key] = good;
        }
    }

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

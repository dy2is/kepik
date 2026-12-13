//! Device preferences are separate from daemon and account settings.
mod locale;
#[cfg(test)]
mod tests;
mod typography;

use super::*;
use design::{bold, control, icon, toggle, Kind};
use egui_phosphor::regular as ic;
use locale::Language;
use panels::{action, group, subtitle};
use serde::{Deserialize, Serialize};
use typography::Typeface;

pub(super) fn tr(label: &'static str) -> &'static str {
    locale::translate(label)
}

pub(super) fn prefs_path() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                .map(|p| PathBuf::from(p).join(".config"))
        })
        .map(|p| p.join("kepik").join("desktop.json"))
}

const MIN_ZOOM: u8 = 85;
const MAX_ZOOM: u8 = 130;

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(default)]
pub(super) struct Preferences {
    pub(super) dark: Option<bool>,
    pub(super) reduce_motion: bool,
    pub(super) compact: bool,
    pub(super) ctrl_enter: bool,
    language: Language,
    typeface: Typeface,
    zoom: u8,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            dark: None,
            reduce_motion: false,
            compact: false,
            ctrl_enter: false,
            language: Language::Auto,
            typeface: Typeface::DmSans,
            zoom: 100,
        }
    }
}

impl Preferences {
    pub(super) fn apply(&self, ctx: &Context) {
        self.language.activate();
        self.typeface.install(ctx);
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        ctx.set_zoom_factor(f32::from(self.zoom.clamp(MIN_ZOOM, MAX_ZOOM)) / 100.);
        ctx.request_repaint();
    }

    fn write(&self, path: &std::path::Path) -> std::io::Result<()> {
        std::fs::create_dir_all(path.parent().expect("preferences directory"))?;
        let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        let bytes = serde_json::to_vec_pretty(self)?;
        let result = std::fs::write(&temp, bytes).and_then(|_| std::fs::rename(&temp, path));
        if result.is_err() {
            let _ = std::fs::remove_file(temp);
        }
        result
    }

    /// egui's consume_key allows extra Shift and Alt modifiers. Require the exact
    /// chord so Shift + Enter stays available to the multiline editor.
    pub(super) fn consume_send(&self, ctx: &Context) -> bool {
        let chord = if self.ctrl_enter {
            Modifiers::COMMAND
        } else {
            Modifiers::NONE
        };
        ctx.input_mut(|input| {
            let mut submit = false;
            input.events.retain(|event| {
                if let Event::Key {
                    key: Key::Enter,
                    pressed: true,
                    repeat,
                    modifiers,
                    ..
                } = event
                {
                    if modifiers.matches_exact(chord) {
                        submit |= !repeat;
                        return false;
                    }
                }
                true
            });
            submit
        })
    }

    fn zoom_by(&mut self, step: i8) {
        self.zoom = self
            .zoom
            .saturating_add_signed(step)
            .clamp(MIN_ZOOM, MAX_ZOOM);
    }
}

impl Desktop {
    pub(super) fn save(&mut self, ctx: &Context) {
        self.prefs.apply(ctx);
        self.theme = Theme::new(
            self.seed,
            self.prefs.dark.unwrap_or(self.system_dark),
            !self.prefs.reduce_motion,
        );
        self.theme.apply(ctx);
        if prefs_path().is_none_or(|p| self.prefs.write(&p).is_err()) {
            self.error = tr("Could not save your desktop preferences.").into();
        }
    }

    pub(super) fn zoom_shortcuts(&mut self, ctx: &Context) {
        let before = self.prefs.zoom;
        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::COMMAND, Key::Num0) {
                self.prefs.zoom = 100;
            } else if i.consume_key(Modifiers::COMMAND, Key::Plus)
                || i.consume_key(Modifiers::COMMAND, Key::Equals)
            {
                self.prefs.zoom_by(5);
            } else if i.consume_key(Modifiers::COMMAND, Key::Minus) {
                self.prefs.zoom_by(-5);
            }
        });
        if before != self.prefs.zoom {
            self.save(ctx);
        }
    }

    pub(super) fn preferences(&mut self, ui: &mut Ui) {
        let t = self.theme;
        group(ui, t, |ui| {
            if self.online && self.session.is_empty() && self.default_model().is_none() {
                subtitle(
                    ui,
                    t,
                    tr("Choose a model before sending your first message."),
                );
            }
            if action(ui, t, ic::PLUGS_CONNECTED, tr("Accounts & models")) {
                self.open_accounts();
            }
            if action(ui, t, ic::SHIELD_CHECK, tr("Project access")) {
                self.panel = Some(Panel::Access);
            }
            if action(ui, t, ic::FOLDER_OPEN, tr("Open another folder")) {
                self.change_project(ui.ctx());
            }
        });
        let before = self.prefs;
        ui.add_space(6.);
        group(ui, t, |ui| {
            heading(ui, t, ic::TRANSLATE, tr("Language"));
            segments(
                ui,
                t,
                &mut self.prefs.language,
                [
                    (Language::Auto, tr("System")),
                    (Language::French, "Français"),
                    (Language::English, "English"),
                ],
            );
        });
        ui.add_space(6.);
        group(ui, t, |ui| {
            heading(ui, t, ic::PALETTE, tr("Appearance"));
            segments(
                ui,
                t,
                &mut self.prefs.dark,
                [
                    (None, tr("System")),
                    (Some(false), tr("Light")),
                    (Some(true), tr("Dark")),
                ],
            );
            ui.add_space(6.);
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(22., 20.), Sense::hover());
                ui.painter().circle_filled(r.center(), 9., self.seed);
                subtitle(ui, t, tr("System accent"));
            });
            toggle(ui, t, &mut self.prefs.reduce_motion, tr("Reduce motion"));
            toggle(ui, t, &mut self.prefs.compact, tr("Collapse sidebar"));
        });
        ui.add_space(6.);
        group(ui, t, |ui| {
            heading(ui, t, ic::TEXT_AA, tr("Text font"));
            segments(
                ui,
                t,
                &mut self.prefs.typeface,
                [
                    (Typeface::DmSans, "DM Sans"),
                    (Typeface::System, Typeface::System.name()),
                    (Typeface::Serif, Typeface::Serif.name()),
                ],
            );
            if !self.prefs.typeface.available() {
                subtitle(ui, t, tr("Font unavailable. Using DM Sans."));
            }
            ui.add_space(8.);
            ui.horizontal(|ui| {
                ui.label(tr("Zoom"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let zoom = self.prefs.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
                    ui.add_enabled_ui(zoom < MAX_ZOOM, |ui| {
                        if icon(ui, t, ic::PLUS, tr("Zoom in")).clicked() {
                            self.prefs.zoom_by(5);
                        }
                    });
                    if control(ui, t, "", &format!("{zoom}%"), Kind::Tonal, vec2(78., 38.))
                        .on_hover_text(tr("Reset zoom"))
                        .clicked()
                    {
                        self.prefs.zoom = 100;
                    }
                    ui.add_enabled_ui(zoom > MIN_ZOOM, |ui| {
                        if icon(ui, t, ic::MINUS, tr("Zoom out")).clicked() {
                            self.prefs.zoom_by(-5);
                        }
                    });
                });
            });
        });
        ui.add_space(6.);
        group(ui, t, |ui| self.turn_budget(ui));
        ui.add_space(6.);
        group(ui, t, |ui| {
            heading(ui, t, ic::KEYBOARD, tr("Keyboard shortcuts"));
            toggle(
                ui,
                t,
                &mut self.prefs.ctrl_enter,
                tr("Ctrl + Enter to send"),
            );
            let (send, newline) = if self.prefs.ctrl_enter {
                (tr("Ctrl + Enter"), tr("Enter"))
            } else {
                (tr("Enter"), tr("Shift + Enter"))
            };
            for (name, keys) in [
                (tr("Send message"), send),
                (tr("New line"), newline),
                (tr("New conversation"), "Ctrl + N"),
                (tr("Open folder"), "Ctrl + O"),
                (tr("Conversations"), "Ctrl + K"),
                (tr("Change model"), "Ctrl + M"),
                (tr("Expand editor"), "Ctrl + Shift + E"),
                (tr("Settings"), "F2"),
                (tr("Zoom in"), "Ctrl + +"),
                (tr("Zoom out"), "Ctrl + -"),
                (tr("Reset zoom"), "Ctrl + 0"),
            ] {
                ui.horizontal(|ui| {
                    subtitle(ui, t, name);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        Frame::NONE
                            .fill(t.high)
                            .corner_radius(8)
                            .inner_margin(Margin::symmetric(8, 3))
                            .show(ui, |ui| {
                                ui.label(RichText::new(keys).font(bold(14.)).color(t.text))
                            });
                    });
                });
            }
        });
        ui.add_space(8.);
        if control(
            ui,
            t,
            ic::ARROW_COUNTER_CLOCKWISE,
            tr("Reset preferences"),
            Kind::Outline,
            vec2(ui.available_width(), 46.),
        )
        .clicked()
        {
            self.prefs = Preferences::default();
        }
        subtitle(
            ui,
            t,
            tr("Keeps your accounts, conversations and step limit."),
        );
        if before != self.prefs {
            self.save(ui.ctx());
        }
    }

    fn turn_budget(&mut self, ui: &mut Ui) {
        let t = self.theme;
        heading(ui, t, ic::GAUGE, tr("Steps per turn"));
        let current = self.accounts.info["steps"]
            .as_u64()
            .and_then(|s| u32::try_from(s).ok());
        if let Some(current) = current {
            // Keep edits local until Apply. Only a daemon reply changes the effective limit.
            let id = ui.id().with(("steps", &self.project, current));
            let mut steps = ui.data(|d| d.get_temp::<u32>(id)).unwrap_or(current);
            ui.add_enabled_ui(self.online && self.accounts.request.is_none(), |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().interact_size = vec2(110., 40.);
                    ui.add(DragValue::new(&mut steps).range(1..=u32::MAX).speed(1));
                    ui.add_enabled_ui(steps != current, |ui| {
                        if control(ui, t, ic::CHECK, tr("Apply"), Kind::Tonal, vec2(134., 40.))
                            .clicked()
                        {
                            self.settings(json!({"op":"steps","steps":steps}));
                            steps = current;
                        }
                    });
                });
            });
            ui.data_mut(|d| d.insert_temp(id, steps));
            subtitle(
                ui,
                t,
                tr("A step may call several tools. Applies to new turns until the project closes."),
            );
        } else {
            subtitle(ui, t, tr("Waiting for Kepik…"));
        }
        if !self.accounts.message.is_empty() {
            subtitle(ui, t, &self.accounts.message);
        }
    }
}

fn heading(ui: &mut Ui, t: Theme, glyph: &str, title: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(glyph).size(21.).color(t.primary));
        ui.label(RichText::new(title).font(bold(17.)));
    });
    ui.add_space(4.);
}

fn segments<T: Copy + PartialEq>(ui: &mut Ui, t: Theme, value: &mut T, choices: [(T, &str); 3]) {
    let width = (ui.available_width() - 8.) / 3.;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.;
        for (choice, label) in choices {
            let selected = *value == choice;
            let kind = if selected {
                Kind::Primary
            } else {
                Kind::Outline
            };
            let glyph = if selected && width >= 132. {
                ic::CHECK
            } else {
                ""
            };
            let response = control(ui, t, glyph, label, kind, vec2(width, 42.));
            response.widget_info(|| {
                WidgetInfo::selected(WidgetType::RadioButton, response.enabled(), selected, label)
            });
            if response.clicked() {
                *value = choice;
            }
        }
    });
}

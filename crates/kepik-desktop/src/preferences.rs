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
    pub keys: keys::Keys,
    pub smooth: bool,
    pub summaries: bool,
    pub expand_tools: bool,
    pub hints: bool,
    pub show_path: bool,
    pub channel: updates::Channel,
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
            keys: Default::default(),
            smooth: true,
            summaries: true,
            expand_tools: false,
            hints: true,
            show_path: true,
            channel: Default::default(),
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
        if self.online && self.session.is_empty() && self.default_model().is_none() {
            subtitle(
                ui,
                t,
                tr("Choose a model before sending your first message."),
            );
        }
        let items = [
            (
                Panel::Accounts,
                ic::PLUGS_CONNECTED,
                tr("Accounts & models"),
                tr("Subscriptions, keys and providers"),
            ),
            (
                Panel::Display,
                ic::PALETTE,
                tr("Appearance"),
                tr("Language, theme, text and motion"),
            ),
            (
                Panel::Chat,
                ic::CHAT_CIRCLE_TEXT,
                tr("Conversation"),
                tr("Sending, streaming and reasoning"),
            ),
            (
                Panel::Project,
                ic::FOLDER_OPEN,
                tr("Project and tools"),
                tr("Folder, tool details and step limit"),
            ),
            (
                Panel::Keys,
                ic::KEYBOARD,
                tr("Edit shortcuts"),
                tr("Choose your own key combinations"),
            ),
        ];
        for (index, (panel, glyph, name, desc)) in items.into_iter().enumerate() {
            let width = ui.available_width();
            let (r, response) = ui.allocate_exact_size(vec2(width, 76.), Sense::click());
            response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, name));
            let p = ui.painter();
            let top = if index == 0 { 24 } else { 6 };
            let bottom = if index == items.len() - 1 { 24 } else { 6 };
            let corner = CornerRadius {
                nw: top,
                ne: top,
                sw: bottom,
                se: bottom,
            };
            let hot = response.has_focus() || response.hovered();
            p.rect_filled(r, corner, if hot { t.high } else { t.container });
            let center = r.left_center() + vec2(34., 0.);
            p.text(
                center,
                Align2::CENTER_CENTER,
                glyph,
                design::symbol(24.),
                t.primary,
            );
            for (s, font, dy, color) in [
                (name, bold(17.), -11., t.text),
                (desc, FontId::proportional(14.), 12., t.muted),
            ] {
                p.text(
                    r.left_center() + vec2(62., dy),
                    Align2::LEFT_CENTER,
                    design::elide(p, s, font.clone(), width - 104.),
                    font,
                    color,
                );
            }
            p.text(
                r.right_center() - vec2(23., 0.),
                Align2::CENTER_CENTER,
                ic::CARET_RIGHT,
                design::symbol(16.),
                t.muted,
            );
            if response
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(desc)
                .clicked()
            {
                if panel == Panel::Accounts {
                    self.open_accounts();
                } else {
                    self.sheet = Default::default();
                    self.panel = Some(panel);
                }
            }
        }
        ui.add_space(16.);
        heading(ui, t, ic::SLIDERS_HORIZONTAL, tr("Quick settings"));
        group(ui, t, |ui| {
            toggle(
                ui,
                t,
                &mut self.prefs.ctrl_enter,
                tr("Ctrl + Enter to send"),
            );
            toggle(ui, t, &mut self.prefs.reduce_motion, tr("Reduce motion"));
        });
        ui.add_space(10.);
        if cfg!(windows) {
            heading(ui, t, ic::DOWNLOAD_SIMPLE, tr("Kepik updates"));
            group(ui, t, |ui| {
                ui.label(format!("Kepik v{}", env!("CARGO_PKG_VERSION")));
                self.updates.settings(ui, t, &mut self.prefs.channel);
            });
            ui.add_space(12.);
        }
        let confirm = ui.id().with("reset-preferences");
        let armed =
            ui.data(|d| d.get_temp::<f64>(confirm)).unwrap_or_default() > ui.input(|i| i.time);
        if action(
            ui,
            t,
            ic::ARROW_COUNTER_CLOCKWISE,
            if armed {
                tr("Confirm reset")
            } else {
                tr("Reset preferences")
            },
        ) {
            if armed {
                self.prefs = Preferences::default();
            }
            let until = if armed { 0. } else { ui.input(|i| i.time) + 5. };
            ui.data_mut(|d| d.insert_temp(confirm, until));
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(5));
        }
        subtitle(
            ui,
            t,
            tr("Keeps your accounts, conversations and step limit."),
        );
    }

    pub(super) fn chat_preferences(&mut self, ui: &mut Ui) {
        let t = self.theme;
        group(ui, t, |ui| {
            heading(ui, t, ic::PENCIL_SIMPLE, tr("Composer"));
            toggle(
                ui,
                t,
                &mut self.prefs.ctrl_enter,
                tr("Ctrl + Enter to send"),
            );
            subtitle(
                ui,
                t,
                tr("In the expanded editor, Enter always adds a line."),
            );
            toggle(ui, t, &mut self.prefs.hints, tr("Show shortcut hints"));
        });
        ui.add_space(6.);
        group(ui, t, |ui| {
            heading(ui, t, ic::CHAT_CIRCLE_TEXT, tr("Replies"));
            ui.add_enabled_ui(!self.prefs.reduce_motion, |ui| {
                toggle(ui, t, &mut self.prefs.smooth, tr("Animate incoming text"));
            });
            if self.prefs.reduce_motion {
                subtitle(ui, t, tr("Disabled while reduced motion is on."));
            }
            toggle(
                ui,
                t,
                &mut self.prefs.summaries,
                tr("Show reasoning summaries"),
            );
            subtitle(ui, t, tr("Only shown when the provider shares a summary."));
        });
        ui.add_space(6.);
        group(ui, t, |ui| {
            heading(ui, t, ic::BRAIN, tr("Reasoning effort"));
            self.effort_options(ui);
        });
    }

    pub(super) fn project_preferences(&mut self, ui: &mut Ui) {
        let t = self.theme;
        group(ui, t, |ui| {
            heading(ui, t, ic::FOLDER_OPEN, tr("Project"));
            ui.add(Label::new(self.project.display().to_string()).wrap());
            toggle(
                ui,
                t,
                &mut self.prefs.show_path,
                tr("Show path on welcome screen"),
            );
            if action(ui, t, ic::FOLDER_OPEN, tr("Open another folder")) {
                self.change_project(ui.ctx());
            }
        });
        ui.add_space(6.);
        group(ui, t, |ui| {
            heading(ui, t, ic::WRENCH, tr("Tools"));
            toggle(
                ui,
                t,
                &mut self.prefs.expand_tools,
                tr("Expand tool details"),
            );
            if !self.online {
                subtitle(ui, t, tr("Waiting for Kepik…"));
            } else if self.route == "Gemini API (text)" {
                subtitle(ui, t, tr("The selected connection only supports text."));
            } else {
                subtitle(
                    ui,
                    t,
                    if self.tools.iter().any(|a| a == "edit") {
                        tr("Kepik can read and change files inside this folder without asking for each edit.")
                    } else {
                        tr("File editing is unavailable.")
                    },
                );
                if !self.tools.is_empty() {
                    ui.collapsing(tr("Tools reported by the daemon"), |ui| {
                        subtitle(ui, t, &self.tools.join(", "))
                    });
                }
            }
        });
        ui.add_space(6.);
        group(ui, t, |ui| self.turn_budget(ui));
    }

    pub(super) fn display_preferences(&mut self, ui: &mut Ui) {
        let t = self.theme;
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
        group(ui, t, |ui| {
            heading(ui, t, ic::EYE, tr("Preview"));
            ui.label(RichText::new(tr("The quick brown fox jumps over the lazy dog.")).size(17.));
            ui.label(RichText::new("Kepik   0123456789").font(bold(17.)));
        });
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
        ui.label(
            RichText::new(glyph)
                .font(design::symbol(21.))
                .color(t.primary),
        );
        ui.label(RichText::new(title).font(bold(17.)));
    });
    ui.add_space(4.);
}

pub(super) fn segments<T: Copy + PartialEq>(
    ui: &mut Ui,
    t: Theme,
    value: &mut T,
    choices: [(T, &str); 3],
) {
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

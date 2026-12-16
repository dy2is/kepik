//! Device preferences are separate from daemon and account settings.
mod controls;
mod locale;
mod palette;
pub(super) use controls::{search, Item};
#[cfg(test)]
mod tests;
mod typography;

use super::*;
use crate::design::icons as ic;
use design::{control, icon, motion::Spring, shape, toggle, type_scale, Interaction, Kind};
use locale::Language;
use material_colors::dynamic_color::Variant;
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
#[serde(rename_all = "snake_case")]
enum Accent {
    System,
    Iris,
    Lagoon,
    Moss,
    Ember,
    Rose,
}

impl Accent {
    const ALL: [Self; 6] = [
        Self::System,
        Self::Iris,
        Self::Lagoon,
        Self::Moss,
        Self::Ember,
        Self::Rose,
    ];

    fn label(self) -> &'static str {
        tr(match self {
            Self::System => "System accent",
            Self::Iris => "Iris",
            Self::Lagoon => "Lagoon",
            Self::Moss => "Moss",
            Self::Ember => "Ember",
            Self::Rose => "Rose",
        })
    }

    fn seed(self, system: Color32) -> Color32 {
        match self {
            Self::System => system,
            Self::Iris => Color32::from_rgb(77, 95, 205),
            Self::Lagoon => Color32::from_rgb(0, 137, 147),
            Self::Moss => Color32::from_rgb(104, 141, 57),
            Self::Ember => Color32::from_rgb(208, 90, 23),
            Self::Rose => Color32::from_rgb(188, 60, 110),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ColorStyle {
    Expressive,
    #[serde(alias = "tonal_spot")]
    Tonal,
    Vibrant,
    Neutral,
    Monochrome,
    Fidelity,
    Content,
    Rainbow,
    FruitSalad,
    Cmf,
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Contrast {
    Standard,
    Medium,
    High,
}

impl Contrast {
    fn level(self) -> f64 {
        match self {
            Self::Standard => 0.,
            Self::Medium => 0.5,
            Self::High => 1.,
        }
    }
}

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
    accent: Accent,
    cmf_accent: Option<Accent>,
    color_style: ColorStyle,
    contrast: Contrast,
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
            accent: Accent::System,
            cmf_accent: None,
            color_style: ColorStyle::Expressive,
            contrast: Contrast::Standard,
            language: Language::Auto,
            typeface: Typeface::GoogleSans,
            zoom: 100,
        }
    }
}

impl Preferences {
    pub(super) fn theme(&self, seed: Color32, system_dark: bool) -> Theme {
        self.palette(seed, system_dark)
            .theme(self.color_style, !self.reduce_motion)
    }

    fn resolved_theme(&self, seed: Color32, dark: bool, animations: Option<bool>) -> Theme {
        let mut theme = self.theme(seed, dark);
        theme.motion &= animations.unwrap_or(true);
        theme
    }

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
    pub(super) fn refresh_theme(&mut self, ctx: &Context) {
        self.theme =
            self.prefs
                .resolved_theme(self.seed, self.system_dark, self.system.animations());
        self.theme.apply(ctx);
    }

    fn motion_preference(&mut self, ui: &mut Ui) {
        let t = self.theme;
        if self.system.animations() == Some(false) {
            // Reflect the effective setting without changing the saved choice.
            let mut reduced = true;
            ui.add_enabled_ui(false, |ui| {
                toggle(ui, t, &mut reduced, tr("Reduce motion"));
            });
            subtitle(ui, t, tr("Windows has turned off animations."));
        } else {
            toggle(ui, t, &mut self.prefs.reduce_motion, tr("Reduce motion"));
        }
    }

    pub(super) fn save(&mut self, ctx: &Context) {
        self.prefs.apply(ctx);
        self.refresh_theme(ctx);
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
        let spacing = ui.spacing().item_spacing.y;
        ui.spacing_mut().item_spacing.y = shape::GAP;
        for (index, (panel, glyph, name, desc)) in items.into_iter().enumerate() {
            let row = Item {
                title: name,
                detail: desc,
                selected: None,
            };
            let response = row.show(
                ui,
                t,
                (index == 0, index + 1 == items.len()),
                |ui, center, active| {
                    let font = if active {
                        design::filled_symbol(24.)
                    } else {
                        design::symbol(24.)
                    };
                    ui.painter()
                        .text(center, Align2::CENTER_CENTER, glyph, font, t.primary);
                },
            );
            if response.clicked() {
                if panel == Panel::Accounts {
                    self.open_accounts();
                } else {
                    self.sheet = Default::default();
                    self.panel = Some(panel);
                }
            }
        }
        ui.spacing_mut().item_spacing.y = spacing;
        ui.add_space(16.);
        heading(ui, t, ic::SLIDERS_HORIZONTAL, tr("Quick settings"));
        group(ui, t, |ui| {
            toggle(
                ui,
                t,
                &mut self.prefs.ctrl_enter,
                tr("Ctrl + Enter to send"),
            );
            self.motion_preference(ui);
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
        design::notices(ui, t, tr("Fonts and icons"), true);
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
            ui.add_enabled_ui(t.motion, |ui| {
                toggle(ui, t, &mut self.prefs.smooth, tr("Animate incoming text"));
            });
            if !t.motion {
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
            let open_label = if let Some(project) = &self.project {
                ui.add(
                    Label::new(
                        RichText::new(scope::display_path(project))
                            .font(type_scale::body_medium())
                            .color(t.muted),
                    )
                    .wrap()
                    .selectable(true),
                );
                toggle(
                    ui,
                    t,
                    &mut self.prefs.show_path,
                    tr("Show path on welcome screen"),
                );
                tr("Open another folder")
            } else {
                subtitle(ui, t, tr("No folder attached"));
                tr("Open folder")
            };
            if action(ui, t, ic::FOLDER_OPEN, open_label) {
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
            } else {
                subtitle(ui, t, self.folder_capability());
                if !self.tools.is_empty() && !self.text_only_connection() {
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
            accent_picker(ui, t, self.seed, &mut self.prefs.accent, tr("Accent color"));
            ui.add_space(6.);
            self.prefs.color_picker(ui, t, self.seed, self.system_dark);
            ui.add_space(6.);
            ui.label(RichText::new(tr("Contrast")).font(type_scale::title_small()));
            segments(
                ui,
                t,
                &mut self.prefs.contrast,
                [
                    (Contrast::Standard, tr("Standard")),
                    (Contrast::Medium, tr("Medium")),
                    (Contrast::High, tr("High")),
                ],
            );
            ui.add_space(6.);
            self.motion_preference(ui);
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
                    (Typeface::GoogleSans, "Google Sans"),
                    (Typeface::DmSans, "DM Sans"),
                    (Typeface::System, Typeface::System.name()),
                    (Typeface::Serif, Typeface::Serif.name()),
                ],
            );
            if !self.prefs.typeface.available() {
                subtitle(ui, t, tr("Font unavailable. Using Google Sans."));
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
            Frame::NONE
                .fill(t.surface)
                .corner_radius(shape::LARGE)
                .inner_margin(14)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("Kepik   0123456789")
                            .font(type_scale::title_large())
                            .color(t.primary),
                    );
                    ui.label(
                        RichText::new(tr("The quick brown fox jumps over the lazy dog."))
                            .font(type_scale::body_large())
                            .color(t.text),
                    );
                });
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
        let (icon, _) = ui.allocate_exact_size(Vec2::splat(24.), Sense::hover());
        ui.painter().text(
            icon.center(),
            Align2::CENTER_CENTER,
            glyph,
            design::symbol(24.),
            t.primary,
        );
        ui.label(RichText::new(title).font(type_scale::emphasized(type_scale::title_medium())));
    });
    ui.add_space(4.);
}

fn accent_picker(ui: &mut Ui, t: Theme, system: Color32, selected: &mut Accent, title: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(title).font(type_scale::title_small()));
        ui.label(
            RichText::new(selected.label())
                .font(type_scale::body_medium())
                .color(t.muted),
        );
    });
    let columns = Accent::ALL.len() as f32;
    let spacing = 4.;
    let width = (ui.available_width() - (columns - 1.) * spacing) / columns;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = spacing;
        let cells = Accent::ALL.map(|_| ui.allocate_exact_size(vec2(width, 44.), Sense::click()));
        if let Some(i) = controls::choice(ui, &cells, cells.len()) {
            *selected = Accent::ALL[i];
        }
        for (color, (rect, response)) in Accent::ALL.into_iter().zip(cells) {
            let checked = *selected == color;
            response.widget_info(|| {
                WidgetInfo::selected(
                    WidgetType::RadioButton,
                    response.enabled(),
                    checked,
                    format!("{title}, {}", color.label()),
                )
            });
            let state = Interaction::sample(&response, t);
            let active =
                Spring::FastEffects.sample(ui.ctx(), response.id.with("swatch"), checked, t.motion);
            let r = rect.shrink2(vec2(3., 5.));
            let radius = CornerRadius::from(lerp(
                (r.height() / 2.)..=f32::from(shape::MEDIUM),
                active.max(state.press),
            ));
            let fill = color.seed(system);
            let ink = design::color::swatch_ink(fill);
            let p = ui.painter();
            p.rect(
                r,
                radius,
                fill,
                Stroke::new(1_f32, ink.gamma_multiply(0.22)),
                StrokeKind::Inside,
            );
            state.paint(p, r, radius, ink, ink);
            if checked {
                p.rect_stroke(
                    r.expand(3.),
                    radius + 3,
                    Stroke::new(2_f32, t.text),
                    StrokeKind::Inside,
                );
                p.text(
                    r.center(),
                    Align2::CENTER_CENTER,
                    ic::CHECK,
                    design::filled_symbol(20.),
                    ink,
                );
            }
            response
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(color.label());
        }
    });
}

pub(super) fn segments<T: Copy + PartialEq, const N: usize>(
    ui: &mut Ui,
    t: Theme,
    value: &mut T,
    choices: [(T, &str); N],
) {
    // Measure all labels in the selected state. Changing a preference must
    // never move the next target or hide the check mark in a narrow dialog.
    let available = ui.available_width();
    let font = type_scale::emphasized(type_scale::label_large());
    let natural = choices.map(|(_, label)| {
        ui.painter()
            .layout_no_wrap(label.to_owned(), font.clone(), t.text)
            .size()
            .x
    });
    let columns =
        if natural.iter().sum::<f32>() + (32. + shape::GAP) * N as f32 - shape::GAP <= available {
            N
        } else if N == 4 {
            2
        } else {
            1
        };
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(shape::GAP);
        let mut buttons = Vec::with_capacity(N);
        for row in natural.chunks(columns) {
            let n = row.len() as f32;
            let room = available - shape::GAP * (n - 1.);
            let equal = row.iter().all(|w| w + 40. <= room / n);
            let extra = (room - row.iter().sum::<f32>()) / n;
            ui.horizontal(|ui| {
                for &width in row {
                    let width = if equal { room / n } else { width + extra };
                    buttons.push(ui.allocate_exact_size(vec2(width, 40.), Sense::click()));
                }
            });
        }
        // Resolve clicks first so a frame never shows two selected options.
        if let Some(i) = controls::choice(ui, &buttons, columns) {
            *value = choices[i].0;
        }
        for (i, (rect, response)) in buttons.into_iter().enumerate() {
            let (choice, label) = choices[i];
            let selected = *value == choice;
            response.widget_info(|| {
                WidgetInfo::selected(WidgetType::RadioButton, response.enabled(), selected, label)
            });
            let state = Interaction::sample(&response, t);
            let k = Spring::FastEffects.sample(
                ui.ctx(),
                response.id.with("checked"),
                selected,
                t.motion,
            );
            let radius = shape::connected(
                i.is_multiple_of(columns),
                (i + 1).is_multiple_of(columns),
                rect.height(),
                k,
                state.press,
            );
            // Swap each foreground with its matching surface. Interpolating
            // both colors through gray would make the label vanish mid-flight.
            let (fill, ink, focus) = if selected {
                (t.primary, t.on_primary, t.on_primary)
            } else {
                (t.high, t.text, t.primary)
            };
            let p = ui.painter();
            p.rect_filled(rect, radius, fill);
            state.paint(p, rect, radius, ink, focus);
            let text = design::elide(p, label, font.clone(), rect.width() - 32.);
            let galley = p.layout_no_wrap(text, font.clone(), ink);
            let start = rect.center() - galley.size() * 0.5;
            if selected {
                p.text(
                    pos2(start.x - 10., rect.center().y),
                    Align2::CENTER_CENTER,
                    ic::CHECK,
                    design::symbol(16.),
                    ink,
                );
            }
            p.galley(start + vec2(10. * k, 0.), galley, ink);
            let response = response.on_hover_cursor(CursorIcon::PointingHand);
            if natural[i] > rect.width() - 32. {
                response.on_hover_text(label);
            }
        }
    });
}

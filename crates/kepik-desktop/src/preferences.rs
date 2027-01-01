//! Device preferences are separate from daemon and account settings.
mod access;
mod admin;
mod controls;
pub(crate) mod locale;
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

const LATER_LAUNCH: &str =
    "Other replies are running. Settings that require a restart will apply at the next launch.";

pub(crate) fn typeface_key(ctx: &Context) -> Option<u8> {
    ctx.data(|d| d.get_temp::<Typeface>(Id::new("desktop_typeface")))
        .map(|face| face as u8)
}

pub(super) fn tr(label: &str) -> &str {
    locale::translate(label)
}

pub(super) fn settings_message(op: &str, message: &str) -> String {
    // A provider or transport error may contain a rejected credential. For this
    // operation only render the daemon's fixed messages, including plan hints.
    let safe = match (op, message) {
        ("preview_provider" | "save_provider" | "compatible_template",
            "" | crate::bridge::INTERRUPTED
            | crate::bridge::DISCONNECTED
            | "Invalid key. Paste one line only."
            | "Vault unavailable. Check saved accounts. New access may be temporary."
            | "Cannot read the model catalog. Check the API base or add a manual model ID."
            | "Remove this provider and its saved keys? Its conversations will need a new connection."
            | "Enter the API base, without /models or /chat/completions."
            | "Choose a catalog format."
            | "For Ollama or LM Studio, enter the server URL with /v1."
            | "Check manual model IDs."
            | "Use up to 64 manual model IDs."
            | "Use a provider name of 1–60 characters and valid model IDs."
            | "Select a key for this provider."
            | "Check the custom API base."
            | "Access denied. Check the key and server."
            | "No models found. Check the key or add a manual model ID."
            | "Use Add key to connect another account."
            | "Use the key field only for credentials."
            | "Provider changed. Reopen it and preview the catalog again."
            | "Enter an HTTPS API base or an HTTP loopback address, without credentials, query or fragment."
            | "Provider unavailable. Reopen Accounts & models."
            | "Choose a different provider name."
            | "Keep at least one model visible."
            | "Provider saved. Choose a model or add another key."
            | "Provider saved. The old model settings were removed."
            | "Provider saved. The old model settings could not be removed."
            | "Provider saved. The model settings could not be saved. Set them in model details."
            | "Check the model ID."
        ) => message,
        ("preview_provider" | "save_provider" | "compatible_template", _) =>
            "Could not update this provider. Check the address, key and local vault.",
        (
            "save_key",
            ""
            | "Invalid key. Paste one line only."
            | "This account is already saved. Select it from the list."
            | "Use a MiniMax subscription key beginning with sk-cp-."
            | "Use a plan key beginning with sk-sp-."
            | "Use an SCNet Token Plan key beginning with sk-tp-."
            | "Select MiniMax M Plan for this subscription key."
            | "Select the matching Coding Plan or Token Plan for this key."
            | "Key encrypted for your Windows account. Select Models to continue."
            | "Vault unavailable. Check saved accounts. New access may be temporary.",
        ) => message,
        ("save_key", _) => "Could not save the key. Check the key and your local vault.",
        _ => message,
    };
    if op == "connect" {
        // The daemon prefixes catalog notices with a provider or billing term.
        for suffix in [
            "Select a model to start a fresh session.",
            "Access depends on your plan.",
        ] {
            if let Some(prefix) = safe.strip_suffix(suffix) {
                return format!("{} {}", locale::translate(prefix.trim_end()), tr(suffix));
            }
        }
    }
    safe.split('\n')
        .map(locale::translate)
        .collect::<Vec<_>>()
        .join("\n")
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
const MIN_STEPS: u32 = 1;
const MAX_STEPS: u32 = 500;
const STEP_DELTA: u32 = 5;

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

/// The project remains the base for all relative paths.
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub(super) enum AccessLevel {
    ReadOnly,
    #[default]
    Project,
    Machine,
}

impl AccessLevel {
    /// The `KEPIK_EFFECTS` value sent to the daemon for this level.
    pub(super) fn effects_value(self) -> &'static str {
        match self {
            Self::ReadOnly => "off",
            Self::Project => "project",
            Self::Machine => "machine",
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
    /// Off hides all reasoning, whatever the view says.
    pub summaries: bool,
    pub reasoning_view: crate::conversation::ReasoningView,
    pub expand_tools: bool,
    pub hints: bool,
    pub show_path: bool,
    /// Legacy mirror of `access_level == Machine`, kept so prefs files
    /// written before the enum existed migrate instead of resetting.
    pub machine_scope: bool,
    pub(super) access_level: Option<AccessLevel>,
    pub(super) permission_mode: crate::permissions::PermissionMode,
    /// Offer elevation on first send in new chats. No authorization is persisted.
    pub(crate) admin_for_new_chats: bool,
    pub(super) allow_network_in_auto: bool,
    pub(super) allow_read_outside_project: bool,
    /// `None` inherits the process environment (today's behavior);
    /// `Some` is the operator's explicit panel choice and wins.
    pub(super) exec_net_full: Option<bool>,
    /// Command access beyond the project is a second opt-in on Windows.
    pub(super) exec_root_machine: Option<bool>,
    pub(super) subagents_enabled: Option<bool>,
    pub(super) context_spine_enabled: Option<bool>,
    pub(super) model_compaction_enabled: Option<bool>,
    /// Leave the operator's review policy alone until the first explicit edit.
    #[serde(default)]
    pub(super) review_enabled: Option<bool>,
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
            reasoning_view: Default::default(),
            expand_tools: false,
            hints: true,
            show_path: true,
            machine_scope: false,
            access_level: None,
            permission_mode: crate::permissions::PermissionMode::Auto,
            admin_for_new_chats: false,
            allow_network_in_auto: false,
            allow_read_outside_project: false,
            exec_net_full: None,
            exec_root_machine: None,
            subagents_enabled: None,
            context_spine_enabled: None,
            model_compaction_enabled: None,
            review_enabled: None,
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
    /// Effective access level, honoring the legacy `machine_scope`
    /// mirror written by older builds.
    pub(super) fn effective_access(&self) -> AccessLevel {
        self.access_level.unwrap_or(if self.machine_scope {
            AccessLevel::Machine
        } else {
            AccessLevel::Project
        })
    }

    pub(super) fn machine_commands(&self) -> bool {
        cfg!(windows)
            && self.effective_access() == AccessLevel::Machine
            && self.exec_root_machine == Some(true)
    }

    /// Set the access level and keep the legacy mirror in sync.
    pub(super) fn set_access(&mut self, level: AccessLevel) {
        // Entering machine file mode never revives a stale command grant.
        if self.effective_access() != level || level != AccessLevel::Machine {
            self.exec_root_machine = None;
        }
        self.access_level = Some(level);
        self.machine_scope = level == AccessLevel::Machine;
    }

    /// Keep the next launch consistent with the live permission default.
    pub(super) fn set_permission_mode(&mut self, mode: crate::permissions::PermissionMode) {
        self.permission_mode = mode;
        match mode {
            crate::permissions::PermissionMode::Ask => {
                self.set_access(AccessLevel::Project);
                self.exec_net_full = Some(false);
            }
            crate::permissions::PermissionMode::Auto => {
                self.set_access(AccessLevel::Project);
                self.exec_net_full = Some(self.allow_network_in_auto);
            }
            crate::permissions::PermissionMode::FullAccess => {
                self.set_access(AccessLevel::Machine);
                self.exec_net_full = Some(true);
                self.exec_root_machine = Some(true);
            }
        }
    }

    /// Whether the daemon launch environment would change between two
    /// preference snapshots (drives the bridge restart in the modal
    /// diff handler).
    pub(super) fn launch_differs(&self, other: &Self) -> bool {
        bridge::LaunchPrefs::from_prefs(self) != bridge::LaunchPrefs::from_prefs(other)
    }

    pub(super) fn permissions_differ(&self, other: &Self) -> bool {
        self.permission_mode != other.permission_mode
            || self.allow_network_in_auto != other.allow_network_in_auto
            || self.allow_read_outside_project != other.allow_read_outside_project
            || self.exec_net_full != other.exec_net_full
    }

    /// The daemon resolves permission defaults on each turn. Replacing the
    /// bridge immediately would discard the queued permissions request.
    pub(super) fn needs_relaunch(&self, other: &Self) -> bool {
        self.launch_differs(other)
            && (!self.permissions_differ(other)
                || self.effective_access() == AccessLevel::ReadOnly
                || other.effective_access() == AccessLevel::ReadOnly
                || self.review_enabled != other.review_enabled
                || self.subagents_enabled != other.subagents_enabled
                || self.model_compaction_enabled != other.model_compaction_enabled
                || self.context_spine_enabled != other.context_spine_enabled)
    }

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
        Self::write_json(path, self)
    }

    fn write_json(path: &std::path::Path, value: &impl Serialize) -> std::io::Result<()> {
        std::fs::create_dir_all(path.parent().expect("preferences directory"))?;
        let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        let bytes = serde_json::to_vec_pretty(value)?;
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
        self.persist_preferences();
    }

    pub(super) fn persist_preferences(&mut self) -> bool {
        self.store_preferences(None)
    }

    pub(crate) fn persist_admin_choice(&mut self, enabled: bool) -> bool {
        cfg!(windows) && self.store_preferences(Some(enabled))
    }

    fn store_preferences(&mut self, admin_choice: Option<bool>) -> bool {
        let saved = prefs_path().is_some_and(|path| {
            if cfg!(windows) {
                self.prefs.write_windows(&path, admin_choice).is_ok()
            } else {
                self.prefs.write(&path).is_ok()
            }
        });
        if !saved {
            self.error = tr("Could not save your desktop preferences.").into();
            return false;
        }
        true
    }

    fn defer_worker_restart(&self) -> bool {
        self.online
            && !self.elevation.paired()
            && self.library.has_background_running(&self.session)
    }

    fn restart_notice(&self, ui: &mut Ui) {
        if self.defer_worker_restart() {
            subtitle(ui, self.theme, tr(LATER_LAUNCH));
        }
    }

    pub(super) fn preferences_need_restart(&self, before: &Preferences) -> bool {
        // A folderless worker also owns the model compaction policy. An
        // administrator connection stays attached until the user leaves it.
        let compaction_changed =
            before.model_compaction_enabled != self.prefs.model_compaction_enabled;
        (self.project.is_some() || compaction_changed)
            && !self.elevation.paired()
            && (!self.online || before.needs_relaunch(&self.prefs))
    }

    /// Once the change is saved, return whether to replace the current worker.
    /// Launch-only settings can wait for the next launch without interrupting
    /// other conversations. Live permission updates still go to this daemon.
    pub(super) fn apply_saved_access(&mut self, before: Preferences, restart: bool) -> bool {
        let restart = restart && !self.defer_worker_restart();
        if before.permissions_differ(&self.prefs) {
            if restart || !self.online {
                self.sync_permissions_on_ready = true;
            } else {
                self.sync_global_permissions();
            }
        }
        restart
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
            (
                Panel::Updates,
                ic::DOWNLOAD_SIMPLE,
                tr("Updates"),
                self.updates.settings_summary(),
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
        self.reset_preferences_button(ui, false);
        subtitle(
            ui,
            t,
            tr("Keeps your accounts, conversations and step limit."),
        );
        design::notices(ui, t, tr("Fonts and icons"), true);
    }

    pub(super) fn reset_preferences_button(&mut self, ui: &mut Ui, compact: bool) {
        let t = self.theme;
        if !compact {
            self.restart_notice(ui);
        }
        let confirm = ui.id().with("reset-preferences");
        let deadline = ui.data(|d| d.get_temp::<f64>(confirm));
        let armed = deadline.is_some_and(|until| design::motion::before_deadline(ui.ctx(), until));
        let label = if armed {
            tr("Confirm reset")
        } else {
            tr("Reset preferences")
        };
        let clicked = if compact {
            // The side list is narrow: one word, with the full name on hover
            // and for a screen reader.
            let button = control(
                ui,
                t,
                ic::ARROW_COUNTER_CLOCKWISE,
                if armed { tr("Confirm") } else { tr("Reset") },
                if armed { Kind::Tonal } else { Kind::Plain },
                vec2(ui.available_width(), 44.),
            );
            ui.ctx()
                .accesskit_node_builder(button.id, |node| node.set_label(label));
            let detail = if self.defer_worker_restart() {
                tr(LATER_LAUNCH)
            } else {
                tr("Keeps your accounts, conversations and step limit.")
            };
            button.on_hover_text(format!("{label}\n{detail}")).clicked()
        } else {
            action(ui, t, ic::ARROW_COUNTER_CLOCKWISE, label)
        };
        if clicked {
            if armed {
                let fresh = Preferences::default();
                if (self.prefs.launch_differs(&fresh) || self.prefs.permissions_differ(&fresh))
                    && !self.can_change_access()
                {
                    self.error =
                        tr("Wait for the current operation to finish before changing access.")
                            .into();
                } else {
                    self.prefs = fresh;
                    if self.session.is_empty() && self.permissions.is_override {
                        self.permissions =
                            permissions::SessionPermissions::with_default(fresh.permission_mode);
                    }
                }
            }
            let until = if armed { 0. } else { ui.input(|i| i.time) + 5. };
            ui.data_mut(|d| d.insert_temp(confirm, until));
            ui.ctx().request_repaint();
        }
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
            toggle(ui, t, &mut self.prefs.summaries, tr("Show reasoning"));
            subtitle(ui, t, tr("Only shown when the provider shares it."));
            if self.prefs.summaries {
                use crate::conversation::ReasoningView;
                ui.add_space(4.);
                segments(
                    ui,
                    t,
                    &mut self.prefs.reasoning_view,
                    [
                        (ReasoningView::Auto, tr("Automatic")),
                        (ReasoningView::Open, tr("Always open")),
                        (ReasoningView::Folded, tr("Always folded")),
                    ],
                );
                subtitle(ui, t, tr("Automatic opens the reasoning while the model thinks and folds it when the answer or a tool starts. A block you fold or unfold yourself stays that way."));
            }
        });
        ui.add_space(6.);
        group(ui, t, |ui| {
            heading(ui, t, ic::CLOCK, tr("Long conversations"));
            let admin = self.elevation.paired();
            let editable = !admin && self.can_change_access() && !self.defer_worker_restart();
            ui.add_enabled_ui(editable, |ui| {
                let mut enabled = self.launch_prefs().model_compaction();
                if toggle(
                    ui,
                    t,
                    &mut enabled,
                    tr("Summarize earlier messages with the model"),
                ) {
                    self.prefs.model_compaction_enabled = Some(enabled);
                }
            });
            subtitle(
                ui,
                t,
                tr("Writing and checking a summary may use extra requests to the active model. Your history stays available. If this fails or is turned off, Kepik shortens the context locally."),
            );
            if admin {
                subtitle(
                    ui,
                    t,
                    tr("Return to a standard chat to change this setting."),
                );
            } else if !editable {
                subtitle(
                    ui,
                    t,
                    tr("Wait for current requests to finish to change this setting."),
                );
            }
        });
        ui.add_space(6.);
        group(ui, t, |ui| {
            heading(ui, t, ic::BRAIN, tr("Reasoning"));
            self.effort_options(ui);
        });
    }

    pub(super) fn project_preferences(&mut self, ui: &mut Ui) {
        let t = self.theme;
        group(ui, t, |ui| {
            heading(ui, t, ic::FOLDER_OPEN, tr("Project"));
            // A chat without a folder works in one that Kepik manages. It is
            // not a choice of the user, so its path is not shown here.
            let project = self.explicit_project().map(scope::display_path);
            let open_label = if let Some(project) = project {
                ui.add(
                    Label::new(
                        RichText::new(project)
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
                subtitle(ui, t, tr("No folder chosen"));
                tr("Open folder")
            };
            if action(ui, t, ic::FOLDER_OPEN, open_label) {
                self.change_project(ui.ctx());
            }
        });
        ui.add_space(6.);
        self.access_preferences(ui);
        if cfg!(windows) {
            ui.add_space(6.);
            self.admin_preferences(ui);
        }
        if let Some(project) = self
            .project
            .clone()
            .filter(|_| self.prefs.effective_access() == AccessLevel::Project)
        {
            ui.add_space(6.);
            group(ui, t, |ui| {
                heading(ui, t, ic::EYE, tr("Reference folder"));
                subtitle(ui, t, tr("From the next message until this window closes, Kepik can search and read text in one other folder. No edits or shell access. Read content can reach the model and remain in history."));
                if let Some(path) = self.accounts.info["reference"]["path"].as_str() {
                    ui.add(Label::new(path.trim_start_matches(r"\\?\")).wrap());
                }
                ui.add_enabled_ui(self.online && self.accounts.request.is_none(), |ui| {
                    if self.accounts.info["reference"].is_object() {
                        if action(ui, t, ic::X, tr("Stop sharing")) {
                            self.settings(json!({"op":"reference","path":null}));
                        }
                    } else if action(ui, t, ic::FOLDER_OPEN, tr("Share a folder read-only")) {
                        if let Some(path) = rfd::FileDialog::new()
                            .set_title(tr("Share a folder read-only"))
                            .set_directory(&project)
                            .pick_folder()
                        {
                            self.settings(json!({"op":"reference","path":path}));
                        }
                    }
                });
            });
        }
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
                let (summary, tools) = self.folder_capability();
                subtitle(ui, t, &format!("{} · {summary}", tr("This chat")));
                if !tools.is_empty() {
                    ui.collapsing(tr("Tools reported by the daemon"), |ui| {
                        let mut names: Vec<_> = tools
                            .iter()
                            .map(|id| conversation::tool_label(id))
                            .collect();
                        names.dedup();
                        let shown = Label::new(
                            RichText::new(names.join(", "))
                                .font(type_scale::body_medium())
                                .color(t.muted),
                        );
                        ui.add(shown.wrap()).on_hover_text(tools.join(", "));
                    });
                }
            }
        });
        ui.add_space(6.);
        group(ui, t, |ui| self.turn_budget(ui));
    }

    pub(super) fn display_preview(&self, ui: &mut Ui) {
        let t = self.theme;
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

    pub(super) fn display_preferences_body(&mut self, ui: &mut Ui, show_extras: bool) {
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
                    if control(ui, t, "", &format!("{zoom}%"), Kind::Tonal, vec2(78., 48.))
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
        if show_extras {
            design::notices(ui, t, tr("Fonts and icons"), true);
        }
    }

    pub(super) fn updates_preferences(&mut self, ui: &mut Ui) {
        self.updates
            .settings(ui, self.theme, &mut self.prefs.channel);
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
            let max_steps = MAX_STEPS.max(current);
            let saved = (if current == 0 { 120 } else { current }, current == 0);
            let (mut steps, mut adaptive) = ui.data(|d| d.get_temp(id)).unwrap_or(saved);
            ui.add_enabled_ui(self.online && self.accounts.request.is_none(), |ui| {
                toggle(ui, t, &mut adaptive, tr("Auto steps"));
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(!adaptive && steps > MIN_STEPS, |ui| {
                        if icon(ui, t, ic::MINUS, tr("Decrease steps")).clicked() {
                            steps = steps.saturating_sub(STEP_DELTA).max(MIN_STEPS);
                            ui.ctx().request_repaint();
                        }
                    });
                    let value = if adaptive {
                        tr("Auto").to_owned()
                    } else {
                        steps.to_string()
                    };
                    if control(ui, t, "", &value, Kind::Tonal, vec2(74., 48.))
                        .on_hover_text(tr("Reset to current limit"))
                        .clicked()
                    {
                        (steps, adaptive) = saved;
                        ui.ctx().request_repaint();
                    }
                    ui.add_enabled_ui(!adaptive && steps < max_steps, |ui| {
                        if icon(ui, t, ic::PLUS, tr("Increase steps")).clicked() {
                            steps = steps.saturating_add(STEP_DELTA).min(max_steps);
                            ui.ctx().request_repaint();
                        }
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_enabled_ui((if adaptive { 0 } else { steps }) != current, |ui| {
                            if control(ui, t, ic::CHECK, tr("Apply"), Kind::Tonal, vec2(116., 48.))
                                .clicked()
                            {
                                self.settings(if adaptive {
                                    json!({"op":"steps","mode":"adaptive"})
                                } else {
                                    json!({"op":"steps","steps":steps})
                                });
                                (steps, adaptive) = saved;
                            }
                        });
                    });
                });
            });
            ui.data_mut(|d| d.insert_temp(id, (steps, adaptive)));
            subtitle(
                ui,
                t,
                if adaptive {
                    tr("No total step cap. Auto stops after repeated steps without new evidence and may use more credits.")
                } else {
                    tr("A step may call several tools. Applies to new turns until the project closes.")
                },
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

fn swatch_columns(available: f32, spacing: f32) -> usize {
    (1..=Accent::ALL.len())
        .rev()
        .find(|&n| {
            Accent::ALL.len().is_multiple_of(n) && (48. + spacing) * n as f32 <= available + spacing
        })
        .unwrap_or(1)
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
    let spacing = 4.;
    // Complete rows keep vertical keyboard navigation aligned at large zoom.
    let columns = swatch_columns(ui.available_width(), spacing);
    let width = (ui.available_width() + spacing) / columns as f32 - spacing;
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(spacing);
        let mut cells = Vec::with_capacity(Accent::ALL.len());
        for row in Accent::ALL.chunks(columns) {
            ui.horizontal(|ui| {
                for _ in row {
                    cells.push(ui.allocate_exact_size(vec2(width, 48.), Sense::click()));
                }
            });
        }
        if let Some(i) = controls::choice(ui, &cells, columns) {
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
    named_segments(ui, t, "", 0., value, choices);
}

/// Several groups with the same options need `name` to tell them apart
/// without looking at the screen.
pub(super) fn named_segments<T: Copy + PartialEq, const N: usize>(
    ui: &mut Ui,
    t: Theme,
    name: &str,
    first_min: f32,
    value: &mut T,
    choices: [(T, &str); N],
) {
    // Measure all labels in the selected state. Changing a preference must
    // never move the next target or hide the check mark in a narrow dialog.
    let available = ui.available_width();
    let font = type_scale::emphasized(type_scale::label_large());
    let mut natural = choices.map(|(_, label)| {
        ui.painter()
            .layout_no_wrap(label.to_owned(), font.clone(), t.text)
            .size()
            .x
    });
    if let Some(first) = natural.first_mut() {
        *first = first.max(first_min);
    }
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
                    buttons.push(ui.allocate_exact_size(vec2(width, 48.), Sense::click()));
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
                let kind = WidgetType::RadioButton;
                if name.is_empty() {
                    WidgetInfo::selected(kind, response.enabled(), selected, label)
                } else {
                    let label = format!("{name}, {label}");
                    WidgetInfo::selected(kind, response.enabled(), selected, label)
                }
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
            let shift = if selected { 10. } else { 10. * k };
            let start = rect.center() - galley.size() * 0.5 + vec2(shift, 0.);
            if selected {
                p.text(
                    pos2((start.x - 16.).max(rect.left() + 10.), rect.center().y),
                    Align2::CENTER_CENTER,
                    ic::CHECK,
                    design::symbol(16.),
                    ink,
                );
            }
            p.galley(start, galley, ink);
            let response = response.on_hover_cursor(CursorIcon::PointingHand);
            if natural[i] > rect.width() - 32. {
                response.on_hover_text(label);
            }
        }
    });
}

#[test]
fn accent_grid_keeps_full_rows_and_touch_targets_at_large_zoom() {
    for width in [120., 208., 278., 304., 308., 500.] {
        let cols = swatch_columns(width, 4.);
        assert!(Accent::ALL.len().is_multiple_of(cols));
        assert!((width + 4.) / cols as f32 - 4. >= 48.);
    }
    assert_eq!(swatch_columns(308., 4.), Accent::ALL.len());
}

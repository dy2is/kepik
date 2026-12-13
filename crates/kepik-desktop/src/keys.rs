//! Shared shortcuts for the help sheet, remapping and dispatch.
use super::*;
use design::{control, Kind};
use egui_phosphor::regular as ic;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    New,
    Open,
    History,
    Models,
    Expand,
    Settings,
}

use Action::*;
const ACTIONS: [Action; 6] = [New, Open, History, Models, Expand, Settings];

impl Action {
    fn title(self) -> &'static str {
        tr(match self {
            New => "New conversation",
            Open => "Open folder",
            History => "Conversations",
            Models => "Change model",
            Expand => "Expand editor",
            Settings => "Settings",
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
struct Binding {
    key: char,
    shift: bool,
}
impl Binding {
    fn label(self) -> String {
        match self.key {
            '2'..='9' => format!("F{}", self.key),
            c if self.shift => format!("Ctrl+{}+{c}", tr("Shift")),
            c => format!("Ctrl+{c}"),
        }
    }

    fn from_key(key: Key, mods: Modifiers) -> Option<Self> {
        let name = key.name();
        if let Some(n) = name
            .strip_prefix('F')
            .filter(|v| v.len() == 1 && mods.is_none())
        {
            let digit = n.chars().next()?;
            if ('2'..='9').contains(&digit) {
                return Some(Self {
                    key: digit,
                    shift: false,
                });
            }
        }
        let c = name.chars().next()?;
        if name.len() != 1
            || !c.is_ascii_uppercase()
            || !mods.command
            || mods.alt
            || matches!(c, 'A' | 'C' | 'V' | 'X' | 'Z' | 'Y')
        {
            return None;
        }
        Some(Self {
            key: c,
            shift: mods.shift,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Keys([Binding; 6]);

impl Default for Keys {
    fn default() -> Self {
        Self(['N', 'O', 'K', 'M', 'E', '2'].map(|key| Binding {
            key,
            shift: key == 'E',
        }))
    }
}
impl Keys {
    pub fn label(self, action: Action) -> String {
        self.0[action as usize].label()
    }
    fn find(self, binding: Binding) -> Option<Action> {
        ACTIONS.into_iter().find(|a| self.0[*a as usize] == binding)
    }
    fn assign(&mut self, action: Action, binding: Binding) -> Result<(), Action> {
        if let Some(other) = self.find(binding).filter(|a| *a != action) {
            return Err(other);
        }
        self.0[action as usize] = binding;
        Ok(())
    }
    pub fn take(self, ctx: &Context) -> Option<Action> {
        ctx.input_mut(|input| {
            let mut selected = None;
            input.events.retain(|evt| {
                if let Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    repeat,
                    ..
                } = evt
                {
                    if let Some(action) =
                        Binding::from_key(*key, *modifiers).and_then(|b| self.find(b))
                    {
                        if !repeat {
                            selected = Some(action);
                        }
                        return false;
                    }
                }
                true
            });
            selected
        })
    }
}

#[derive(Default)]
pub struct Sheet {
    query: String,
    capture: Option<Action>,
    problem: String,
    pub from_help: bool,
}
impl Desktop {
    pub fn key_capture(&mut self, ctx: &Context) {
        if self.panel != Some(Panel::Keys) {
            self.sheet.capture = None;
            self.sheet.problem.clear();
            return;
        }
        let Some(action) = self.sheet.capture else {
            return;
        };
        ctx.input_mut(|input| {
            input.events.retain(|evt| {
                if let Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    repeat: false,
                    ..
                } = evt
                {
                    if *key == Key::Escape {
                        self.sheet.capture = None;
                        self.sheet.problem.clear();
                    } else if let Some(binding) = Binding::from_key(*key, *modifiers) {
                        match self.prefs.keys.assign(action, binding) {
                            Ok(()) => {
                                self.sheet.capture = None;
                                self.sheet.problem.clear();
                            }
                            Err(other) => {
                                self.sheet.problem =
                                    format!("{} · {}", tr("Already used"), other.title())
                            }
                        }
                    } else {
                        self.sheet.problem = tr(
                            "Use Ctrl with a letter, or F2 to F9. Editing shortcuts are reserved.",
                        )
                        .into();
                    }
                }
                !matches!(
                    evt,
                    Event::Text(_) | Event::Key { .. } | Event::Cut | Event::Copy | Event::Paste(_)
                )
            });
        });
    }
    pub fn shortcuts(&mut self, ui: &mut Ui, edit: bool) {
        let t = self.theme;
        if let Some(action) = self.sheet.capture {
            panels::subtitle(
                ui,
                t,
                &format!(
                    "{} · {}",
                    action.title(),
                    tr("Press a shortcut or Esc to cancel.")
                ),
            );
        } else {
            ui.add(
                TextEdit::singleline(&mut self.sheet.query)
                    .hint_text(tr("Find a shortcut"))
                    .margin(Margin::symmetric(12, 10))
                    .desired_width(ui.available_width()),
            );
        }
        if !self.sheet.problem.is_empty() {
            ui.colored_label(t.error, &self.sheet.problem);
        }
        let query = self.sheet.query.trim().to_lowercase();
        let mut found = false;
        let mut row = |ui: &mut Ui, name: &str, keys: &str, action: Option<Action>| {
            if !format!("{name} {keys}").to_lowercase().contains(&query) {
                return;
            }
            found = true;
            ui.horizontal(|ui| {
                let width = ui.available_width();
                ui.allocate_ui_with_layout(
                    vec2((width - 150.).max(60.), 40.),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add(Label::new(RichText::new(name).size(15.)).wrap());
                    },
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(a) = action.filter(|_| edit) {
                        let capturing = self.sheet.capture == Some(a);
                        if control(
                            ui,
                            t,
                            "",
                            if capturing { "…" } else { keys },
                            if capturing {
                                Kind::Primary
                            } else {
                                Kind::Tonal
                            },
                            vec2(136., 36.),
                        )
                        .clicked()
                        {
                            self.sheet.problem.clear();
                            self.sheet.capture = if capturing { None } else { Some(a) };
                        }
                    } else {
                        ui.label(RichText::new(keys).font(design::bold(14.)).color(t.primary));
                    }
                });
            });
        };
        ui.add_space(6.);
        for a in ACTIONS {
            row(ui, a.title(), &self.prefs.keys.label(a), Some(a));
        }
        if !edit {
            let explicit = self.editor.expanded || self.prefs.ctrl_enter;
            for (name, keys) in [
                (
                    tr("Send message"),
                    if explicit {
                        tr("Ctrl + Enter")
                    } else {
                        tr("Enter")
                    },
                ),
                (
                    tr("New line"),
                    if explicit {
                        tr("Enter")
                    } else {
                        tr("Shift + Enter")
                    },
                ),
                (tr("Keyboard shortcuts"), "F1"),
                (tr("Back"), tr("Esc")),
                (tr("Zoom in"), "Ctrl + +"),
                (tr("Zoom out"), "Ctrl + -"),
                (tr("Reset zoom"), "Ctrl + 0"),
            ] {
                row(ui, name, keys, None);
            }
        }
        if !found {
            panels::subtitle(ui, t, tr("No matches. Try a shorter name."));
        }
        ui.add_space(10.);
        if edit {
            panels::subtitle(ui,t,tr("Select a shortcut to change it. Use Ctrl with a letter, optionally Shift, or F2 to F9."));
            if panels::action(ui, t, ic::ARROW_COUNTER_CLOCKWISE, tr("Reset shortcuts")) {
                self.prefs.keys = Keys::default();
                self.sheet = Sheet {
                    from_help: self.sheet.from_help,
                    ..Default::default()
                };
            }
        } else if panels::action(ui, t, ic::PENCIL_SIMPLE, tr("Edit shortcuts")) {
            self.sheet = Sheet {
                from_help: true,
                ..Default::default()
            };
            self.panel = Some(Panel::Keys);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_shortcuts_persist_and_reject_duplicates_and_clipboard_keys() {
        let mut keys = Keys::default();
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        let binding = |key| Binding::from_key(key, ctrl).unwrap();
        assert_eq!(keys.assign(History, binding(Key::N)), Err(New));
        assert_eq!(keys.find(binding(Key::K)), Some(History));
        assert!(Binding::from_key(Key::V, ctrl).is_none());
        assert!(Binding::from_key(Key::N, Modifiers::NONE).is_none());
        assert_eq!(
            keys.find(Binding::from_key(Key::N, ctrl | Modifiers::SHIFT).unwrap()),
            None
        );
        keys.assign(History, binding(Key::J)).unwrap();
        let saved = serde_json::to_string(&keys).unwrap();
        let restored: Keys = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored.find(binding(Key::J)), Some(History));
        assert_eq!(restored.find(binding(Key::K)), None);
        assert_eq!(
            restored.find(Binding::from_key(Key::F2, Modifiers::NONE).unwrap()),
            Some(Settings)
        );
    }
}

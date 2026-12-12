//! Keyboard negotiation facts and the bindings that actually work.
//!
//! Legacy terminals encode `Ctrl-M` as Enter (`\r`), `Ctrl-I` as Tab (`\t`),
//! and many send `\x08` for Backspace, which crossterm decodes as `Ctrl-h`.
//! Only the kitty "disambiguate escape codes" protocol makes those chords
//! distinct. The terminal guard records whether it was negotiated; this
//! module turns that one fact into key normalization and honest labels, so
//! the help surface and the composer hint never advertise a dead chord.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::sync::atomic::{AtomicBool, Ordering};

static KEYBOARD_ENHANCED: AtomicBool = AtomicBool::new(false);

/// Record whether the terminal accepted the disambiguation protocol. Only
/// the terminal guard calls this; it is reset when the guard pops the mode.
pub(crate) fn set_enhanced(enhanced: bool) {
    KEYBOARD_ENHANCED.store(enhanced, Ordering::SeqCst);
}

/// Whether `Ctrl-H`, `Ctrl-M`, and `Ctrl-I` reach the client as themselves.
pub(crate) fn enhanced() -> bool {
    KEYBOARD_ENHANCED.load(Ordering::SeqCst)
}

/// Map legacy encodings onto the key the user most plausibly pressed.
///
/// Without the protocol, a raw `\x08` byte is indistinguishable from
/// `Ctrl-H`; terminals that send it for Backspace would otherwise open help
/// on every erase. Help keeps `F1`, which is unambiguous everywhere.
pub(crate) fn normalize(key: KeyEvent, enhanced: bool) -> KeyEvent {
    if !enhanced && key.code == KeyCode::Char('h') && key.modifiers == KeyModifiers::CONTROL {
        return KeyEvent::new_with_kind_and_state(
            KeyCode::Backspace,
            KeyModifiers::NONE,
            key.kind,
            key.state,
        );
    }
    key
}

/// Display labels for the surfaces whose chord depends on negotiation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct KeyLabels {
    pub(crate) help: &'static str,
    pub(crate) models: &'static str,
    pub(crate) context: &'static str,
}

pub(crate) fn labels(enhanced: bool) -> KeyLabels {
    if enhanced {
        KeyLabels {
            help: "Ctrl-H / F1",
            models: "Ctrl-M / Alt-m",
            context: "Ctrl-I / Alt-i",
        }
    } else {
        KeyLabels {
            help: "F1",
            models: "Alt-m",
            context: "Alt-i",
        }
    }
}

/// The composer's hint line shows one chord: help. Draft clearing and turn
/// interruption are documented in help, not in this line. At width >= 40
/// the action word paints; below that the chord name rides alone.
pub(crate) fn key_hint(width: usize, enhanced: bool) -> &'static str {
    match (enhanced, width) {
        (true, 40..) => "Ctrl-H help",
        (true, _) => "Ctrl-H",
        (false, 40..) => "F1 help",
        (false, _) => "F1",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{route_key, InputAction};

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn fallbacks_route_on_every_terminal() {
        for (finding, gate) in [(false, false), (true, false), (false, true)] {
            assert_eq!(
                route_key(key(KeyCode::F(1), KeyModifiers::NONE), finding, gate),
                InputAction::Help
            );
            assert_eq!(
                route_key(key(KeyCode::Char('m'), KeyModifiers::ALT), finding, gate),
                InputAction::Models
            );
            assert_eq!(
                route_key(key(KeyCode::Char('i'), KeyModifiers::ALT), finding, gate),
                InputAction::Context
            );
        }
        // Existing chords keep working when the terminal delivers them.
        assert_eq!(
            route_key(key(KeyCode::Char('m'), KeyModifiers::CONTROL), false, false),
            InputAction::Models
        );
        assert_eq!(
            route_key(key(KeyCode::Char('i'), KeyModifiers::CONTROL), false, false),
            InputAction::Context
        );
    }

    #[test]
    fn legacy_ctrl_h_is_backspace_and_enhanced_ctrl_h_is_help() {
        let ctrl_h = key(KeyCode::Char('h'), KeyModifiers::CONTROL);
        let legacy = normalize(ctrl_h, false);
        assert_eq!(legacy.code, KeyCode::Backspace);
        assert_eq!(legacy.modifiers, KeyModifiers::NONE);
        assert_eq!(route_key(legacy, false, false), InputAction::Key(legacy));
        let enhanced = normalize(ctrl_h, true);
        assert_eq!(route_key(enhanced, false, false), InputAction::Help);
        // Nothing else is rewritten.
        let enter = key(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(normalize(enter, false), enter);
        let tab = key(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(
            route_key(normalize(tab, false), false, false),
            InputAction::Key(tab)
        );
    }

    #[test]
    fn legacy_fallbacks_preserve_alt_and_key_event_state() {
        let alt_models = key(KeyCode::Char('m'), KeyModifiers::ALT);
        let alt_context = key(KeyCode::Char('i'), KeyModifiers::ALT);
        assert_eq!(normalize(alt_models, false), alt_models);
        assert_eq!(normalize(alt_context, false), alt_context);

        let repeated = KeyEvent::new_with_kind_and_state(
            KeyCode::Char('m'),
            KeyModifiers::ALT,
            crossterm::event::KeyEventKind::Repeat,
            crossterm::event::KeyEventState::KEYPAD,
        );
        assert_eq!(normalize(repeated, false), repeated);
    }

    #[test]
    fn non_shift_modifier_chords_are_reserved_without_affecting_shifted_text() {
        for modifier in [
            KeyModifiers::SUPER,
            KeyModifiers::HYPER,
            KeyModifiers::META,
            KeyModifiers::SHIFT | KeyModifiers::SUPER,
        ] {
            assert_eq!(
                route_key(key(KeyCode::Char('x'), modifier), false, false),
                InputAction::Ignore
            );
        }
        let uppercase = key(KeyCode::Char('X'), KeyModifiers::SHIFT);
        assert_eq!(
            route_key(uppercase, false, false),
            InputAction::Key(uppercase)
        );
    }

    #[test]
    fn hints_name_exactly_one_chord_and_the_labels_stay_honest() {
        // The composer hint line carries only the help chord.
        assert_eq!(key_hint(80, false), "F1 help");
        assert_eq!(key_hint(80, true), "Ctrl-H help");
        assert_eq!(key_hint(40, false), "F1 help");
        assert_eq!(key_hint(40, true), "Ctrl-H help");
        // Below 40 columns the action word drops; the chord name stays.
        assert_eq!(key_hint(39, false), "F1");
        assert_eq!(key_hint(39, true), "Ctrl-H");
        assert_eq!(key_hint(10, false), "F1");
        for width in [10, 40, 80] {
            let hint = key_hint(width, false);
            assert!(!hint.contains("Ctrl-C"), "{width}: {hint}");
            assert!(!hint.contains("Esc"), "{width}: {hint}");
            assert!(!hint.contains("Ctrl-J"), "{width}: {hint}");
            assert!(!hint.contains(" · "), "{width}: more than one hint: {hint}");
        }
        assert_eq!(labels(false).models, "Alt-m");
        assert!(labels(true).models.contains("Ctrl-M"));
        assert!(labels(true).context.contains("Alt-i"));
    }
}

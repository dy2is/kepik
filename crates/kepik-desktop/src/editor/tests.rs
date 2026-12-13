use super::*;
use egui::text::{CCursor, CCursorRange};

#[test]
fn inline_growth_leaves_the_conversation_readable() {
    let mut editor = Editor::default();
    for welcome in [true, false] {
        for narrow in [true, false] {
            let base = editor.height(640., welcome, narrow, true);
            editor.measured.y = 120.;
            let middle = editor.height(640., welcome, narrow, false);
            editor.measured.y = 90_000.;
            let cap = editor.height(640., welcome, narrow, false);
            assert!(base < middle && middle < cap);
            assert!(cap <= 320.);
            assert_eq!(editor.height(640., welcome, narrow, true), base);
        }
    }
    editor.toggle();
    assert_eq!(editor.height(640., false, true, false), 628.);
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        modifiers,
        pressed: true,
        repeat: false,
        physical_key: None,
    }
}

#[test]
fn expansion_uses_explicit_send_and_escape_restores_the_preference() {
    let ctx = Context::default();
    let mut editor = Editor::default();
    let prefs = Preferences::default();
    let command = Modifiers::COMMAND | Modifiers::CTRL;
    let _ = ctx.run(Default::default(), |ctx| {
        let press = |event| ctx.input_mut(|i| i.events = vec![event]);
        press(key(Key::E, command | Modifiers::SHIFT));
        assert_eq!(prefs.keys.take(ctx), Some(keys::Action::Expand));
        editor.toggle();
        press(key(Key::Enter, Modifiers::NONE));
        assert!(!editor.bindings(prefs).consume_send(ctx));
        assert_eq!(ctx.input(|i| i.events.len()), 1);
        press(key(Key::Enter, command));
        assert!(editor.bindings(prefs).consume_send(ctx));
        press(key(Key::Escape, Modifiers::NONE));
        assert!(editor.shortcut(ctx) && !editor.expanded);
        assert_eq!(editor.bindings(prefs), prefs);
    });
}

#[test]
fn large_paste_keeps_selection_across_width_changes() {
    let ctx = Context::default();
    let id = Id::new(("prompt", "test"));
    let source = "Vérifier le chemin et la ligne 🦔 avant de continuer. ".repeat(600);
    let mut draft = String::new();
    let mut editor = Editor::default();
    let selection = CCursorRange::two(CCursor::new(983), CCursor::new(1109));
    for frame in 0..4 {
        let mut input = RawInput::default();
        if frame == 1 {
            input.events.push(Event::Paste(source.clone()));
        }
        if frame >= 2 {
            editor.toggle();
        }
        let width = if editor.expanded { 880. } else { 360. };
        input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(width + 16., 540.)));
        let _ = ctx.run(input, |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                ui.set_width(width);
                ScrollArea::vertical().max_height(240.).show(ui, |ui| {
                    let response = editor.edit(ui, id, &mut draft, editor.expanded, "");
                    response.request_focus();
                });
            });
        });
        assert!((editor.measured.x - width).abs() < 24.);
        if frame == 0 {
            continue;
        }
        assert_eq!(source, draft);
        let mut state = TextEdit::load_state(&ctx, id).unwrap();
        if frame == 1 {
            assert!(editor.measured.y > 1_000., "actual {:?}", editor.measured);
            state.cursor.set_char_range(Some(selection));
            state.store(&ctx, id);
        } else {
            let range = state.cursor.char_range().unwrap();
            assert_eq!(range.primary.index, selection.primary.index);
            assert_eq!(range.secondary.index, selection.secondary.index);
        }
    }
}

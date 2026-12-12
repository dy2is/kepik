use kepik_tui::{composer::PasteOutcome, ComposerDraft, ComposerEditHistory, PromptHistory};
use unicode_segmentation::UnicodeSegmentation;

#[test]
fn crlf_end_stays_before_the_line_break() {
    let mut draft = ComposerDraft::from("e\u{301}\r\n\r\n界\n");
    assert!(!draft.move_home());
    assert!(!draft.move_end());
    assert!(!draft.move_right());
    assert!(!draft.delete());

    assert!(draft.move_left());
    assert!(draft.move_home());
    assert_eq!(draft.cursor(), "e\u{301}\r\n\r\n".len());
    assert!(draft.move_left());
    assert!(
        !draft.move_end(),
        "End must not enter an empty CRLF line break"
    );
    assert!(draft.move_left());
    assert!(draft.move_home());
    assert!(!draft.move_left());
    assert!(!draft.backspace());
    assert!(draft.move_end());
    assert_eq!(draft.cursor(), "e\u{301}".len());
    assert!(!draft.move_end());
    assert!(draft.delete());
    assert_eq!(draft.as_str(), "e\u{301}\r\n界\n");
}

#[test]
fn crlf_and_lf_each_advance_one_logical_row() {
    let draft = ComposerDraft::from("a\r\n\r\n界\nz");
    assert_eq!(draft.cursor_cell_position(12), (1, 3));
}

#[test]
fn cursor_walk_matches_extended_grapheme_boundaries_in_both_directions() {
    // Runs of regional indicators need left context to determine pairing.
    // Include an Indic conjunct, decomposed accent and an emoji ZWJ cluster.
    let text = "🇦🇧🇨🇩🇪 क्\u{200d}ष e\u{301} 👩\u{200d}💻\r\n🇦🇧🇨🇩🇪🇫";
    let mut draft = ComposerDraft::from(text);
    let offsets: Vec<_> = text
        .grapheme_indices(true)
        .map(|(start, _)| start)
        .collect();
    for &offset in offsets.iter().rev() {
        assert!(draft.move_left());
        assert_eq!(draft.cursor(), offset);
    }
    assert!(!draft.move_left());
    for &offset in offsets.iter().skip(1).chain(std::iter::once(&text.len())) {
        assert!(draft.move_right());
        assert_eq!(draft.cursor(), offset);
    }
    assert!(!draft.move_right());
}

#[test]
fn word_movement_handles_a_paste_limit_sized_draft() {
    let word = "é".repeat(ComposerDraft::MAX_PASTE_CHARS - 6);
    let text = format!("{word}\n next");
    let mut draft = ComposerDraft::new();
    assert!(!draft.insert_paste(&text).truncated);
    assert!(draft.move_word_left());
    assert_eq!(&draft.as_str()[draft.cursor()..], "next");
    assert!(draft.move_word_left());
    assert_eq!(draft.cursor(), 0);
    assert!(!draft.move_word_left());
    assert!(draft.move_word_right());
    assert_eq!(&draft.as_str()[draft.cursor()..], "next");
    assert!(draft.move_word_right());
    assert_eq!(draft.cursor(), text.len());
    assert!(!draft.move_word_right());
    assert_eq!(draft.as_str(), text);
}

#[test]
fn paste_at_an_interior_cursor_retains_only_the_prefix_that_fits() {
    let left = "a".repeat(ComposerDraft::MAX_PASTE_CHARS - 3);
    let original = format!("{left}尾");
    let mut draft = ComposerDraft::from(original.as_str());
    assert!(draft.move_left());
    let mut history = ComposerEditHistory::default();
    assert_eq!(
        history.insert_paste(&mut draft, "\n🦀ignored"),
        PasteOutcome {
            retained_chars: 2,
            truncated: true
        }
    );
    let pasted = draft.clone();
    assert_eq!(draft.as_str(), format!("{left}\n🦀尾"));
    assert_eq!(draft.cursor(), left.len() + "\n🦀".len());
    assert!(history.undo(&mut draft));
    assert_eq!(draft.as_str(), original);
    assert_eq!(draft.cursor(), left.len());

    // An empty paste must not change the draft or discard the redo entry.
    assert_eq!(
        history.insert_paste(&mut draft, ""),
        PasteOutcome {
            retained_chars: 0,
            truncated: false
        }
    );
    assert!(history.redo(&mut draft));
    assert_eq!(draft, pasted);

    // A paste with no remaining room also leaves text, cursor and undo intact.
    assert_eq!(
        history.insert_paste(&mut draft, "extra"),
        PasteOutcome {
            retained_chars: 0,
            truncated: true
        }
    );
    assert_eq!(draft, pasted);
    assert!(history.undo(&mut draft));
    assert_eq!(draft.as_str(), original);
    assert_eq!(draft.cursor(), left.len());
}

#[test]
fn deletion_that_joins_graphemes_snaps_to_a_whole_boundary() {
    let mut draft = ComposerDraft::from("🇦\n🇧!");
    assert!(draft.move_home());
    assert!(draft.backspace());
    assert_eq!(draft.as_str(), "🇦🇧!");
    assert_eq!(draft.cursor(), 0);
    assert!(draft.move_right());
    assert_eq!(draft.cursor(), "🇦🇧".len());
}

#[test]
fn accepted_prompt_history_ignores_blank_text() {
    let mut history = PromptHistory::default();
    for blank in ["", " \t\n", "\u{2003}\u{a0}"] {
        history.record(blank);
    }
    let mut draft = ComposerDraft::from(" \t\n");
    assert!(draft.is_blank());
    assert!(ComposerDraft::new().is_blank());
    assert!(ComposerDraft::from("\u{2003}\u{a0}").is_blank());
    assert!(!history.navigate_up(&mut draft));
    assert_eq!(draft.as_str(), " \t\n");
    assert!(
        !draft.is_empty(),
        "whitespace is still editable buffer content"
    );

    let prompt = "  first\nsecond\t";
    history.record(prompt);
    assert_eq!(history.entries().collect::<Vec<_>>(), [prompt]);
}

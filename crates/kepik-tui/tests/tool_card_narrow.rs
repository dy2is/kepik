//! Edge-case regressions for tool cards and quiet-run grouping (tui-toolcard
//! lane): 40-column cards, long status words, failed receipts, ASCII mode,
//! grouped ordering, and giant-output bounding.

use kepik_tui::capability::GlyphTier;
use kepik_tui::{Theme, ViewState};
use unicode_width::UnicodeWidthStr;

fn rows(view: &ViewState) -> Vec<String> {
    view.wrapped_lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.text.as_str())
                .collect::<String>()
        })
        .collect()
}

/// Three-cell ledger gutters on both sides and a two-cell card inset.
fn card_width(cols: u16) -> usize {
    usize::from(cols) - 6 - 2
}

#[test]
fn forty_column_card_keeps_the_outcome_word_the_label_and_the_receipt() {
    let theme = Theme::load();
    let mut view = ViewState::new(40, 20);
    view.push_activity(
        "activity:n1",
        '$',
        "exec cargo test --workspace --all-targets --all-features".into(),
        "running",
        &theme,
    );
    assert!(view.update_activity_result_with_projection(
        "n1",
        "test result: ok. 780 passed",
        "succeeded",
        Some("rc-40".into()),
        None,
        None,
        &theme,
    ));
    let rows = rows(&view);
    let joined = rows.join("\n");
    assert!(rows[0].trim_end().ends_with("succeeded"), "{rows:#?}");
    for part in ["Command · cargo", "test --workspace", "--all-features"] {
        assert!(joined.contains(part), "{rows:#?}");
    }
    assert!(joined.contains("rc-40"), "{rows:#?}");
    for (index, row) in rows.iter().enumerate() {
        assert!(
            row.width() <= card_width(40),
            "row {index} exceeds 40-col card: {row:?}"
        );
    }
}

#[test]
fn a_long_status_word_cannot_drop_the_outcome_chip_at_40_columns() {
    let theme = Theme::load();
    let mut view = ViewState::new(40, 20);
    view.push_activity(
        "activity:n2",
        '>',
        "exec deploy now".into(),
        "running",
        &theme,
    );
    assert!(view.update_activity_result_with_projection(
        "n2",
        "deploy body",
        "pending_remote_confirmation_from_daemon",
        None,
        None,
        None,
        &theme,
    ));
    let rows = rows(&view);
    let joined = rows.join("\n");
    // The chip (glyph + a visible prefix of the daemon word) must survive a
    // width where it would otherwise be wider than the card.
    assert!(rows[0].contains('!'), "{rows:#?}");
    assert!(rows[0].contains("pending"), "{rows:#?}");
    assert!(joined.contains("deploy"), "{rows:#?}");
    for (index, row) in rows.iter().enumerate() {
        assert!(
            row.width() <= card_width(40),
            "row {index} exceeds 40-col card: {row:?}"
        );
    }
}

#[test]
fn a_long_unbroken_tool_name_wraps_without_inserting_spaces() {
    let theme = Theme::load();
    let mut view = ViewState::new(40, 20);
    let name = "z".repeat(75);
    view.push_activity(
        "activity:long",
        '$',
        format!("{name} --flag"),
        "running",
        &theme,
    );
    let rows = rows(&view);
    // The headline continues at full width, not in fragments of the
    // smaller first-row budget reserved for the status chip.
    assert!(
        rows.iter()
            .any(|row| row.trim() == "z".repeat(card_width(40))),
        "{rows:#?}"
    );
    assert_eq!(rows.join("").matches('z').count(), name.len());
    assert!(rows.join("\n").contains("--flag"), "{rows:#?}");
}

#[test]
fn failed_card_at_40_columns_shows_the_error_tail_and_the_receipt() {
    let theme = Theme::load();
    let mut view = ViewState::new(40, 20);
    view.push_activity("activity:n3", '$', "exec deploy".into(), "running", &theme);
    assert!(view.update_activity_result_with_projection(
        "n3",
        "error: connection reset while uploading manifest",
        "failed",
        Some("rc-9".into()),
        None,
        None,
        &theme,
    ));
    let rows = rows(&view);
    let joined = rows.join("\n");
    assert!(joined.contains("connection reset"), "{rows:#?}");
    assert!(joined.contains("receipt rc-9"), "{rows:#?}");
    assert!(!joined.contains("succeeded"), "{rows:#?}");
    for (index, row) in rows.iter().enumerate() {
        assert!(
            row.width() <= card_width(40),
            "row {index} exceeds 40-col card: {row:?}"
        );
    }
}

#[test]
fn ascii_cards_keep_every_meta_separator_ascii() {
    let theme = Theme::load();
    let mut view = ViewState::new(60, 20);
    view.set_glyph_tier(GlyphTier::Ascii, &theme);
    view.push_activity("activity:n4", '$', "exec make".into(), "running", &theme);
    assert!(view.update_activity_result_with_projection(
        "n4",
        "line one\nline two",
        "succeeded",
        Some("rc-42".into()),
        None,
        None,
        &theme,
    ));
    // A fresh view starts collapsed so the meta row (and its separators) is
    // painted immediately.
    let rows = rows(&view);
    let joined = rows.join("\n");
    assert!(rows.iter().all(|row| row.is_ascii()), "{rows:#?}");
    assert!(
        joined.contains("2 lines folded | receipt rc-42 | Ctrl-E expands"),
        "{rows:#?}"
    );
}

#[test]
fn giant_tool_output_is_bounded_stated_and_never_breaks_the_row_width() {
    let theme = Theme::load();
    let mut view = ViewState::new(60, 20);
    view.push_activity("activity:n5", '$', "exec make".into(), "running", &theme);
    let body = "x".repeat(20_000);
    assert!(view.update_activity_result_with_receipt("n5", &body, "succeeded", None, &theme,));
    view.toggle_activity_details(&theme);
    let rows = rows(&view);
    let joined = rows.join("\n");
    assert!(joined.contains("chars omitted"), "{rows:#?}");
    assert!(joined.contains("3616 chars omitted"), "{rows:#?}");
    // 16 KiB bounded to ~30 cells per row stays well under a runaway count.
    assert!(rows.len() < 700, "unbounded body rows: {}", rows.len());
    for (index, row) in rows.iter().enumerate() {
        assert!(
            row.width() <= card_width(60),
            "row {index} exceeds 60-col card: {row:?}"
        );
    }
}

#[test]
fn grouped_reads_keep_first_appearance_order_and_the_expand_hint() {
    let theme = Theme::load();
    let mut view = ViewState::new(120, 20);
    for (id, label) in [
        ("g1", "read src/lib.rs"),
        ("g2", "read src/main.rs"),
        ("g3", "grep outcome_honesty"),
    ] {
        view.push_activity(
            format!("activity:{id}"),
            '>',
            label.into(),
            "running",
            &theme,
        );
    }
    for (id, label) in [
        ("g1", "read src/lib.rs"),
        ("g2", "read src/main.rs"),
        ("g3", "grep outcome_honesty"),
    ] {
        assert!(view.update_activity_result_with_projection(
            id,
            label,
            "succeeded",
            None,
            None,
            None,
            &theme,
        ));
    }
    let rows = rows(&view);
    let summary = rows
        .iter()
        .find(|row| row.contains("Explored"))
        .expect("quiet-run summary row");
    assert_eq!(
        summary.trim_end(),
        "▸ Explored 2 reads · 1 search — src/lib.rs  [Ctrl-E expand]",
        "{rows:#?}"
    );
}

//! T4 regressions: tool rows are compact cards and diffs are parsed hunks,
//! not raw text appended through Markdown.

use kepik_tui::{Theme, ViewState};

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

const DIFF: &str = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -10,2 +10,3 @@ fn answer()\n context one\n-old value\n+new value\n+extra value\n";

#[test]
fn edit_result_renders_a_file_header_and_numbered_signed_hunk_lines() {
    let theme = Theme::load();
    let mut view = ViewState::new(120, 40);
    view.push_activity(
        "activity:c1",
        '<',
        "edit src/lib.rs".into(),
        "running",
        &theme,
    );
    assert!(view.update_activity_result_with_projection(
        "c1",
        "edited",
        "succeeded",
        None,
        Some(DIFF.into()),
        None,
        &theme,
    ));
    view.toggle_activity_details(&theme);
    let rows = rows(&view);
    let joined = rows.join("\n");
    // File header: path on the left, counts and range on the right.
    assert!(
        rows.iter()
            .any(|row| row.starts_with("src/lib.rs") && row.trim_end().ends_with("+2 -1  L10-12")),
        "{joined}"
    );
    // Numbered context and signed change lines; headers are never content.
    assert!(
        rows.iter().any(|row| row.starts_with("10 10  context one")),
        "{joined}"
    );
    assert!(
        rows.iter().any(|row| row.starts_with("11    -old value")),
        "{joined}"
    );
    assert!(
        rows.iter().any(|row| row.starts_with("   11 +new value")),
        "{joined}"
    );
    assert!(!joined.contains("+++ b/src/lib.rs"), "{joined}");
    assert!(!joined.contains("DIFF "), "{joined}");
}

#[test]
fn tool_card_keeps_the_tool_label_after_the_result_and_states_the_outcome_in_words() {
    let theme = Theme::load();
    let mut view = ViewState::new(100, 30);
    view.push_activity(
        "activity:c2",
        '$',
        "exec cargo test".into(),
        "running",
        &theme,
    );
    let running = rows(&view);
    assert!(
        running[0].starts_with("Command · cargo test"),
        "{running:#?}"
    );
    assert!(running[0].trim_end().ends_with("running"), "{running:#?}");

    view.update_activity_result_with_projection(
        "c2",
        "test result: FAILED. 1 failed",
        "failed",
        None,
        None,
        None,
        &theme,
    );
    let failed = rows(&view);
    assert!(failed[0].starts_with("Command · cargo test"), "{failed:#?}");
    assert!(failed[0].trim_end().ends_with("failed"), "{failed:#?}");
    assert!(
        failed.iter().any(|row| row.contains("test result: FAILED")),
        "{failed:#?}"
    );
}

#[test]
fn collapsed_routine_success_keeps_label_outcome_diff_header_and_folded_count() {
    let theme = Theme::load();
    let mut view = ViewState::new(120, 40);
    view.push_activity(
        "activity:c3",
        '<',
        "edit src/lib.rs".into(),
        "running",
        &theme,
    );
    view.update_activity_result_with_projection(
        "c3",
        "line one\nline two",
        "succeeded",
        Some("rc-7".into()),
        Some(DIFF.into()),
        None,
        &theme,
    );
    let rows = rows(&view);
    let joined = rows.join("\n");
    assert!(rows[0].starts_with("Edit src/lib.rs"), "{joined}");
    assert!(joined.contains("succeeded"), "{joined}");
    assert!(joined.contains("2 lines folded"), "{joined}");
    assert!(joined.contains("+2 -1"), "{joined}");
    assert!(joined.contains("receipt rc-7"), "{joined}");
    assert!(!joined.contains("line one"), "{joined}");
    assert!(!joined.contains("new value"), "{joined}");
}

#[test]
fn card_rows_fill_the_island_width_at_120_and_60_columns() {
    let theme = Theme::load();
    for cols in [120u16, 60] {
        let mut view = ViewState::new(cols, 30);
        view.push_activity(
            "activity:c4",
            '>',
            "read src/main.rs".into(),
            "running",
            &theme,
        );
        view.update_activity_result_with_projection(
            "c4",
            "fn main() {}",
            "succeeded",
            None,
            Some(DIFF.into()),
            None,
            &theme,
        );
        let width = usize::from(cols) - 8;
        for (index, line) in view.wrapped_lines.iter().enumerate() {
            if line.bg.is_none() {
                continue;
            }
            let cells: usize = line
                .spans
                .iter()
                .map(|span| unicode_width::UnicodeWidthStr::width(span.text.as_str()))
                .sum();
            assert_eq!(
                cells,
                width,
                "row {index} at {cols} cols: {:?}",
                rows(&view)
            );
        }
    }
}

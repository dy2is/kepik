use kepik_tui::{Theme, ViewState};

fn rendered(view: &ViewState) -> String {
    view.wrapped_lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.text.as_str())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn assert_body_visible(view: &ViewState, body: &str) {
    let visible = rendered(view);
    for line in body.lines() {
        assert!(
            visible.contains(line),
            "activity evidence {line:?} was hidden; rendered transcript: {visible:?}"
        );
    }
}

fn assert_safety_outcome_stays_visible(status: &str, body: &str) {
    let theme = Theme::load();
    let mut view = ViewState::new(120, 30);
    view.push_activity("safety-result", '•', body.into(), status, &theme);
    assert!(!view.show_activity_details);
    assert_eq!(view.entries.len(), 1);
    assert_eq!(view.entries[0].raw_text, body);
    assert_eq!(view.entries[0].status.as_deref(), Some(status));
    assert!(rendered(&view).contains(status));
    assert_body_visible(&view, body);

    // Toggling details on and back off preserves safety visibility.
    view.toggle_activity_details(&theme);
    assert!(view.show_activity_details);
    assert_body_visible(&view, body);
    view.toggle_activity_details(&theme);
    assert!(!view.show_activity_details);
    assert_body_visible(&view, body);

    // Results arriving while collapsed have the same safety visibility policy.
    let mut quiet_view = ViewState::new(120, 30);
    quiet_view.push_activity("new-safety-result", '•', body.into(), status, &theme);
    assert!(!quiet_view.show_activity_details);
    assert_eq!(quiet_view.entries.len(), 1);
    assert_eq!(quiet_view.entries[0].raw_text, body);
    assert_eq!(quiet_view.entries[0].status.as_deref(), Some(status));
    assert_body_visible(&quiet_view, body);
}

#[test]
fn failed_result_keeps_failure_evidence_visible_when_details_are_collapsed() {
    assert_safety_outcome_stays_visible(
        "failed",
        "Compiler rejected the patch\nThe source file remains unchanged",
    );
}

#[test]
fn denied_result_keeps_refusal_reason_visible_when_details_are_collapsed() {
    assert_safety_outcome_stays_visible(
        "denied",
        "Approval was denied by the operator\nNo write was attempted",
    );
}

#[test]
fn refused_result_keeps_safety_reason_visible_when_details_are_collapsed() {
    assert_safety_outcome_stays_visible(
        "refused",
        "The target is outside the approved workspace\nThe sandbox refused this operation",
    );
}

#[test]
fn error_result_keeps_diagnostic_visible_when_details_are_collapsed() {
    assert_safety_outcome_stays_visible(
        "error",
        "The provider connection closed before completion\nNo final answer was received",
    );
}

#[test]
fn not_executed_result_keeps_dispatch_evidence_visible_when_details_are_collapsed() {
    assert_safety_outcome_stays_visible(
        "not executed",
        "Cancelled before tool dispatch\nNo process was started",
    );
}

#[test]
fn outcome_unknown_result_keeps_uncertainty_visible_when_details_are_collapsed() {
    assert_safety_outcome_stays_visible(
        "outcome unknown",
        "The connection dropped after sending the request\nInspect the target before retrying",
    );
}

#[test]
fn uncertain_result_keeps_effect_warning_visible_when_details_are_collapsed() {
    assert_safety_outcome_stays_visible(
        "uncertain",
        "The write may have reached the target\nIts completion could not be verified",
    );
}

#[test]
fn unrecognized_status_keeps_evidence_visible_when_details_are_collapsed() {
    assert_safety_outcome_stays_visible(
        "future_outcome",
        "The daemon reported a status this client does not recognize\nDo not assume the operation succeeded",
    );
}

#[test]
fn empty_status_keeps_evidence_visible_when_details_are_collapsed() {
    assert_safety_outcome_stays_visible(
        "",
        "No outcome was reported for this activity\nIts result still needs verification",
    );
}

#[test]
fn missing_status_keeps_evidence_visible_when_details_are_collapsed() {
    let theme = Theme::load();
    let mut view = ViewState::new(120, 30);
    let body = "The result lacks outcome metadata\nCheck the target before continuing";
    view.push_activity("legacy-result", '•', body.into(), "succeeded", &theme);
    // Direct ledger changes use the documented public recompute path.
    view.entries[0].status = None;
    view.recompute_layout(&theme);
    assert!(!view.show_activity_details);
    assert_body_visible(&view, body);

    view.toggle_activity_details(&theme);
    assert!(view.show_activity_details);
    view.toggle_activity_details(&theme);
    assert!(!view.show_activity_details);
    assert_eq!(view.entries.len(), 1);
    assert_eq!(view.entries[0].raw_text, body);
    assert_eq!(view.entries[0].status, None);
    assert_body_visible(&view, body);
}

#[test]
fn failed_result_keeps_changed_lines_and_receipt_visible_when_details_are_collapsed() {
    let theme = Theme::load();
    let mut view = ViewState::new(120, 30);
    let body = "The edit failed verification\nReview these changed lines before retrying";
    let diff = "--- a/module.rs\n+++ b/module.rs\n-missing_symbol\n+required_symbol";
    view.push_activity_with_projection(
        "failed-edit",
        '•',
        body.into(),
        "failed",
        Some("failed-edit-receipt".into()),
        Some(diff.into()),
        None,
        &theme,
    );

    assert!(!view.show_activity_details);
    assert_eq!(view.entries.len(), 1);
    assert_eq!(view.entries[0].raw_text, body);
    assert_eq!(view.entries[0].diff.as_deref(), Some(diff));
    assert_eq!(view.entries[0].diff_additions, Some(1));
    assert_eq!(view.entries[0].diff_deletions, Some(1));
    assert_eq!(
        view.entries[0].receipt_id.as_deref(),
        Some("failed-edit-receipt")
    );
    assert_body_visible(&view, body);
    let visible = rendered(&view);
    assert!(visible.contains("+required_symbol"), "{visible:?}");
    assert!(visible.contains("-missing_symbol"), "{visible:?}");
    assert!(visible.contains("failed-edit-receipt"), "{visible:?}");
}

#[test]
fn successful_tool_body_collapses_and_restores_without_losing_result_or_receipt() {
    let theme = Theme::load();
    let mut view = ViewState::new(120, 30);
    let body = "Read completed successfully\nThe file contains the requested configuration";
    view.push_activity(
        "activity:read-config",
        '•',
        "Read configuration".into(),
        "running",
        &theme,
    );
    assert!(view.update_activity_result_with_receipt(
        "read-config",
        body,
        "succeeded",
        Some("read-receipt".into()),
        &theme,
    ));
    assert!(!view.show_activity_details);
    assert_eq!(view.entries.len(), 1);
    assert_eq!(view.entries[0].raw_text, body);
    assert_eq!(view.entries[0].status.as_deref(), Some("succeeded"));
    assert_eq!(view.entries[0].receipt_id.as_deref(), Some("read-receipt"));
    let collapsed = rendered(&view);
    assert!(!collapsed.contains("Read completed successfully"));
    assert!(!collapsed.contains("The file contains the requested configuration"));
    assert!(collapsed.contains("succeeded"));
    assert!(collapsed.contains("read-receipt"));

    view.toggle_activity_details(&theme);
    assert!(view.show_activity_details);
    assert_eq!(view.entries.len(), 1);
    assert_eq!(view.entries[0].raw_text, body);
    assert_eq!(view.entries[0].receipt_id.as_deref(), Some("read-receipt"));
    assert_body_visible(&view, body);
}

#[test]
fn explicitly_shown_thinking_is_independent_of_routine_activity_details() {
    let theme = Theme::load();
    let mut view = ViewState::new(120, 30);
    let thinking = "Compare the two parser branches before choosing the next edit";
    let routine = "Routine file listing completed";
    view.push_activity("reasoning", '~', thinking.into(), "thinking", &theme);
    view.push_activity("listing", '•', routine.into(), "succeeded", &theme);
    assert!(!view.show_thinking);
    assert!(!view.show_activity_details);
    assert!(!rendered(&view).contains(thinking));
    assert!(!rendered(&view).contains(routine));

    view.toggle_thinking(&theme);
    assert!(view.show_thinking);
    assert_body_visible(&view, thinking);
    assert!(!rendered(&view).contains(routine));

    view.toggle_activity_details(&theme);
    assert!(view.show_thinking);
    assert!(view.show_activity_details);
    assert_body_visible(&view, routine);
    assert_body_visible(&view, thinking);

    view.toggle_activity_details(&theme);
    assert!(view.show_thinking);
    assert!(!view.show_activity_details);
    assert_eq!(view.entries.len(), 2);
    assert_eq!(view.entries[0].raw_text, thinking);
    assert_eq!(view.entries[1].raw_text, routine);
    assert!(!rendered(&view).contains(routine));
    assert_body_visible(&view, thinking);

    view.toggle_thinking(&theme);
    assert!(!view.show_thinking);
    assert!(!view.show_activity_details);
    assert!(!rendered(&view).contains(thinking));
    view.toggle_thinking(&theme);
    assert!(view.show_thinking);
    assert!(!view.show_activity_details);
    assert_body_visible(&view, thinking);
    assert!(!rendered(&view).contains(routine));
}

#[test]
fn streaming_failure_replaces_running_row_while_routine_details_are_collapsed() {
    let theme = Theme::load();
    let mut view = ViewState::new(120, 30);
    let routine = "Earlier file search found the requested module";
    let running = "Applying the requested patch";
    let failure = "The patch failed its postcondition\nThe expected symbol is still absent";
    let trailing_answer = "Waiting for the tool result before continuing";
    view.push_activity("search", '•', routine.into(), "succeeded", &theme);
    view.push_activity(
        "activity:apply-patch",
        '•',
        running.into(),
        "running",
        &theme,
    );
    view.push_turn(trailing_answer.into(), false, &theme);
    assert!(!view.show_activity_details);
    assert_body_visible(&view, running);
    assert!(!rendered(&view).contains(routine));
    assert!(rendered(&view).contains("running"));

    assert!(view.update_activity_result_with_receipt(
        "apply-patch",
        failure,
        "failed",
        Some("patch-receipt".into()),
        &theme,
    ));
    assert!(!view.show_activity_details);
    assert_eq!(view.entries.len(), 3);
    assert_eq!(view.entries[0].raw_text, routine);
    assert_eq!(view.entries[1].raw_text, failure);
    assert_eq!(view.entries[1].status.as_deref(), Some("failed"));
    assert_eq!(view.entries[1].receipt_id.as_deref(), Some("patch-receipt"));
    assert_eq!(view.entries[2].raw_text, trailing_answer);
    let visible = rendered(&view);
    assert!(!visible.contains(routine));
    // The intent stays as the card headline (M3E §7.1); the outcome word
    // replaces the running state rather than the label.
    assert!(visible.contains(running));
    assert!(!visible.contains("running"), "{visible}");
    assert!(visible.contains(trailing_answer));
    assert!(visible.contains("failed"));
    assert!(visible.contains("patch-receipt"));
    assert_body_visible(&view, failure);
}

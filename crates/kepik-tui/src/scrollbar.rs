//! Scrollbar visibility and hit-testing.

use std::ops::Range;

use crate::capability::LayoutBand;
use crate::state::{field_end_for_height, ViewState};

pub(crate) fn painted_track_rows(view_state: &ViewState, rows: u16) -> Range<usize> {
    let top = view_state.field_top();
    let frame_end = field_end_for_height(usize::from(rows));
    let end = top
        .saturating_add(view_state.viewport_height)
        .min(view_state.field_end())
        .min(frame_end);
    top..end
}

/// Whether the renderer paints a scrollbar for `view_state` right now.
///
/// This is the single shared predicate for painting and pointer handling.
/// The renderer may also pass an overlay that is still animating out.
pub(crate) fn scrollbar_visible(view_state: &ViewState, cols: u16, rows: u16) -> bool {
    scrollbar_visible_with(view_state, cols, rows, view_state.modal_open())
}

/// Overlay-explicit variant for callers that already hold the overlay state.
pub(crate) fn scrollbar_visible_with(
    view_state: &ViewState,
    cols: u16,
    rows: u16,
    overlay_open: bool,
) -> bool {
    !overlay_open
        && !view_state.focus_mode
        && LayoutBand::live(cols, rows) != LayoutBand::Recovery
        && !painted_track_rows(view_state, rows).is_empty()
        && view_state.total_lines > view_state.viewport_height
}

/// Return whether the pointer is over a scrollbar that the renderer paints.
pub(crate) fn scrollbar_hit_test(
    view_state: &ViewState,
    row: u16,
    column: u16,
    cols: u16,
    rows: u16,
) -> bool {
    scrollbar_visible(view_state, cols, rows)
        && painted_track_rows(view_state, rows).contains(&usize::from(row))
        && column.checked_add(1) == Some(cols)
}

#[cfg(test)]
mod scrollbar_routing_tests {
    use super::{scrollbar_hit_test, scrollbar_visible, scrollbar_visible_with, ViewState};
    use crate::state::HelpView;

    fn overflowing_view() -> ViewState {
        let mut view = ViewState::new(80, 24);
        view.total_lines = 40;
        view.viewport_height = 10;
        view.max_scroll_offset = 30;
        view.scroll_offset = 10;
        view.sticky_scroll = false;
        view
    }

    #[test]
    fn scrollbar_is_hidden_in_focus_mode() {
        let mut view = overflowing_view();
        view.focus_mode = true;
        assert!(!scrollbar_hit_test(&view, 1, 79, 80, 24));
    }

    #[test]
    fn overlay_open_hides_scrollbar_for_paint_and_hit_test() {
        let mut view = overflowing_view();
        assert!(scrollbar_visible(&view, 80, 24));
        assert!(scrollbar_hit_test(&view, 3, 79, 80, 24));

        // The help overlay paints over the trailing columns, so the shared
        // predicate hides the scrollbar for both the paint and the pointer.
        view.help = Some(HelpView::new(""));
        assert!(!scrollbar_visible(&view, 80, 24));
        assert!(!scrollbar_hit_test(&view, 3, 79, 80, 24));
        assert!(!scrollbar_visible_with(&view, 80, 24, true));
        assert!(scrollbar_visible_with(&view, 80, 24, false));
    }

    #[test]
    fn scrollbar_is_hidden_for_tiny_terminals() {
        let view = overflowing_view();
        assert!(!scrollbar_hit_test(&view, 1, 19, 19, 24));
        assert!(!scrollbar_hit_test(&view, 1, 79, 80, 7));
    }

    #[test]
    fn scrollbar_is_hidden_without_overflow() {
        let mut view = overflowing_view();
        view.total_lines = view.viewport_height;
        assert!(!scrollbar_hit_test(&view, 1, 79, 80, 24));
    }

    #[test]
    fn scrollbar_hit_test_matches_painted_transcript_rows() {
        let view = overflowing_view();

        // The renderer paints the scrollbar across the transcript field,
        // beginning at row 0 and ending directly above the composer-docked
        // notice band. The notice, composer, and status rows must not
        // capture drags.
        assert!(scrollbar_hit_test(&view, 0, 79, 80, 24));
        assert!(scrollbar_hit_test(&view, 4, 79, 80, 24));
        assert!(!scrollbar_hit_test(
            &view,
            view.notice_row() as u16,
            79,
            80,
            24
        ));
        assert!(!scrollbar_hit_test(&view, 20, 79, 80, 24));
    }

    #[test]
    fn zero_and_one_height_frames_never_capture_the_pointer() {
        let view = overflowing_view();
        for (cols, rows) in [(80, 0), (80, 1), (0, 24), (1, 24)] {
            assert!(!scrollbar_visible(&view, cols, rows));
            assert!(!scrollbar_hit_test(
                &view,
                2,
                cols.saturating_sub(1),
                cols,
                rows
            ));
        }
    }

    #[test]
    fn a_short_or_empty_viewport_only_hits_painted_track_rows() {
        let mut view = overflowing_view();
        view.viewport_height = 1;
        assert!(scrollbar_visible(&view, 80, 24));
        assert!(scrollbar_hit_test(&view, 0, 79, 80, 24));
        assert!(!scrollbar_hit_test(&view, 1, 79, 80, 24));
        view.viewport_height = 0;
        assert!(!scrollbar_visible(&view, 80, 24));
        assert!(!scrollbar_hit_test(&view, 1, 79, 80, 24));
    }

    #[test]
    fn hit_testing_stays_bounded_at_maximum_terminal_dimensions() {
        let mut view = ViewState::new(u16::MAX, u16::MAX);
        view.total_lines = usize::MAX;
        let column = u16::MAX - 1;
        let last_track_row = u16::try_from(view.field_end() - 1).unwrap();
        assert!(scrollbar_hit_test(
            &view,
            last_track_row,
            column,
            u16::MAX,
            u16::MAX
        ));
        assert!(!scrollbar_hit_test(
            &view,
            last_track_row + 1,
            column,
            u16::MAX,
            u16::MAX
        ));
        assert!(!scrollbar_hit_test(
            &view,
            last_track_row,
            u16::MAX,
            u16::MAX,
            u16::MAX
        ));
    }

    #[test]
    fn wheel_is_gated_by_scrollbar_visibility() {
        let mut focus = overflowing_view();
        focus.focus_mode = true;
        if scrollbar_visible(&focus, 80, 24) {
            focus.scroll_up(3);
        }
        assert_eq!(focus.scroll_offset, 10);

        let mut tiny = overflowing_view();
        if scrollbar_visible(&tiny, 19, 7) {
            tiny.scroll_up(3);
        }
        assert_eq!(tiny.scroll_offset, 10);

        let mut normal = overflowing_view();
        if scrollbar_visible(&normal, 80, 24) {
            normal.scroll_up(3);
        }
        assert_eq!(normal.scroll_offset, 7);
        if scrollbar_visible(&normal, 80, 24) {
            normal.scroll_down(3);
        }
        assert_eq!(normal.scroll_offset, 10);
    }

    #[test]
    fn track_click_pages_without_starting_a_drag() {
        let mut view = overflowing_view();
        assert!(scrollbar_hit_test(&view, 1, 79, 80, 24));

        // Row 1 is above the thumb (thumb starts at row 2), so a left-down pages up.
        // A track click has no grab offset and must not make a following drag move the thumb.
        let offset = view.scrollbar_drag_offset(1);
        let is_dragging = offset.is_some();
        view.handle_scrollbar_click(1, 24);
        assert_eq!(offset, None);
        assert!(!is_dragging);
        let after_click = view.scroll_offset;
        if let (true, Some(grab_offset)) = (is_dragging, offset) {
            view.handle_scrollbar_drag(8, 24, grab_offset);
        }
        assert_eq!(view.scroll_offset, after_click);
        assert!(after_click < 10);
    }

    #[test]
    fn thumb_down_starts_drag_and_drag_updates_scroll() {
        let mut view = overflowing_view();
        // At offset 10 the thumb starts at track row 2 (field top 0 + rel 2).
        let offset = view.scrollbar_drag_offset(2);
        assert_eq!(offset, Some(0));
        let is_dragging = offset.is_some();
        assert!(is_dragging);
        let before = view.scroll_offset;
        if is_dragging {
            view.handle_scrollbar_drag(8, 24, offset.expect("thumb offset"));
        }
        assert!(view.scroll_offset > before);
    }
}

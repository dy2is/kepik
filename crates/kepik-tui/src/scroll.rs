//! Local navigation shared by the startup switcher and attached session.
//! Editors keep their own caret keys. A wheel tick never wraps a selection.
use crate::capability::LayoutBand;
use crate::sessions::{
    picker_navigation, picker_selection_after_navigation, PickerNavigation as Nav,
};
use crate::ViewState;
use crossterm::event::{KeyCode, MouseEventKind};

const WHEEL_ROWS: usize = 3;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Scroll {
    Key(Nav),
    WheelUp,
    WheelDown,
}

impl Scroll {
    pub(crate) fn key(code: KeyCode) -> Option<Self> {
        picker_navigation(&code).map(Self::Key)
    }

    pub(crate) fn wheel(kind: MouseEventKind) -> Option<Self> {
        match kind {
            MouseEventKind::ScrollUp => Some(Self::WheelUp),
            MouseEventKind::ScrollDown => Some(Self::WheelDown),
            _ => None,
        }
    }

    /// Lists wrap on single arrow presses and clamp larger movements.
    pub(crate) fn navigation(self, page: usize) -> (Nav, usize) {
        match self {
            Self::Key(nav) => (nav, page),
            Self::WheelUp => (Nav::PageUp, WHEEL_ROWS),
            Self::WheelDown => (Nav::PageDown, WHEEL_ROWS),
        }
    }

    pub(crate) fn position(self, current: usize, total: usize, page: usize) -> usize {
        let (nav, step) = self.navigation(page);
        picker_selection_after_navigation(current, total, step, nav)
    }
}

/// Dispatch to the foremost surface only, even when it cannot scroll further.
/// Return false for keys owned by an editor or the draft/history handler.
pub(crate) fn dispatch(view: &mut ViewState, motion: Scroll, gate_exit: bool) -> bool {
    use Scroll::*;
    let (cols, rows) = (view.terminal_width, view.terminal_height);
    if LayoutBand::live(cols, rows) == LayoutBand::Recovery || gate_exit {
        return true;
    }
    let (width, height) = (usize::from(cols), usize::from(rows));
    if let Some(gate) = &mut view.gate_modal {
        if gate.is_editing() {
            return false;
        }
        crate::gate_modal::navigate(gate, motion);
    } else if let Some(switcher) = &mut view.session_switcher {
        switcher.scroll(motion);
    } else if let Some(picker) = &mut view.model_picker {
        match motion.navigation(8) {
            (Nav::Up, _) => picker.move_up(),
            (Nav::Down, _) => picker.move_down(),
            (Nav::PageUp, n) => picker.page_up(n),
            (Nav::PageDown, n) => picker.page_down(n),
            (Nav::Home, _) => picker.home(),
            (Nav::End, _) => picker.end(),
        }
    } else if let Some(help) = &mut view.help {
        match motion {
            Key(Nav::Up) => help.scroll_up(1, width, height),
            Key(Nav::Down) => help.scroll_down(1, width, height),
            WheelUp => help.scroll_up(WHEEL_ROWS, width, height),
            WheelDown => help.scroll_down(WHEEL_ROWS, width, height),
            Key(Nav::PageUp) => help.page_up(width, height),
            Key(Nav::PageDown) => help.page_down(width, height),
            Key(Nav::Home) => help.home(),
            Key(Nav::End) => help.end(width, height),
        }
    } else if let Some(inspector) = &mut view.inspector {
        if inspector.editing.is_some() {
            return false;
        }
        let data = crate::inspector::InspectorData {
            queue: &view.queue_items,
            tasks: &view.tasks,
            working_notes: &view.working_notes,
            review: view.review.as_ref(),
        };
        inspector.navigate(motion, data, width, height);
    } else if let Some(palette) = &mut view.palette {
        match motion {
            Key(Nav::Home | Nav::End) => return false,
            Key(Nav::Up) => palette.move_up(),
            Key(Nav::Down) => palette.move_down(),
            _ => palette.scroll(motion),
        }
    } else {
        match motion {
            Key(Nav::Up) => view.scroll_up(1),
            Key(Nav::Down) => view.scroll_down(1),
            Key(Nav::PageUp) => view.page_up(),
            Key(Nav::PageDown) => view.page_down(),
            Key(Nav::Home) => view.jump_home(),
            Key(Nav::End) => view.jump_end(),
            WheelUp | WheelDown if !crate::scrollbar::scrollbar_visible(view, cols, rows) => {}
            WheelUp => view.scroll_up(WHEEL_ROWS),
            WheelDown => view.scroll_down(WHEEL_ROWS),
        }
    }
    true
}

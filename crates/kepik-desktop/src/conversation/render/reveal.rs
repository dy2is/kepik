//! Search points at the message, never at the reasoning or a tool in its turn.
use crate::design::{shape, Theme};
use egui::{pos2, Align, Rect, Ui};
use std::time::Duration;

pub(in crate::conversation) struct Reveal {
    row: usize,
    started: Option<f64>,
}

impl Reveal {
    pub(in crate::conversation) fn new(row: usize) -> Self {
        Self { row, started: None }
    }

    pub(super) fn mark(active: &mut Option<Self>, ui: &Ui, t: Theme, row: usize, rect: Rect) {
        let Some(hit) = active.as_mut().filter(|hit| hit.row == row) else {
            return;
        };
        let now = ui.input(|input| input.time);
        let started = hit.started.get_or_insert_with(|| {
            // Only request scrolling once. The reader is free to scroll away
            // while the marker is still visible. Start long answers at the top.
            if rect.height() > ui.clip_rect().height() * 0.55 {
                ui.scroll_to_rect(rect.expand(12.), Some(Align::TOP));
            } else {
                ui.scroll_to_rect(rect, Some(Align::Center));
            }
            ui.ctx().request_repaint();
            now
        });
        let remaining = 2. - (now - *started);
        if remaining <= 0. {
            *active = None;
            return;
        }
        let fade = if t.motion { 0.24 } else { 0. };
        let alpha = if remaining > fade {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(remaining - fade));
            1.
        } else {
            ui.ctx().request_repaint();
            (remaining / fade) as f32
        };
        // A rounded margin marker preserves the contrast and selection of
        // every span, including inline code and nested table backgrounds.
        let marker = Rect::from_min_max(
            pos2(rect.left() - 10., rect.top()),
            pos2(rect.left() - 6., rect.bottom()),
        );
        ui.painter().rect_filled(
            marker,
            shape::full(marker.width()),
            t.muted.gamma_multiply(alpha),
        );
    }
}

#[cfg(test)]
mod tests;

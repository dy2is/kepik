//! Live feedback only. Never queue text for playback or alter what can be copied.
use super::{tr, ty, Theme};
use egui::{pos2, text::LayoutJob, vec2, Color32, Sense, Stroke, Ui};
use std::time::Duration;
use unicode_segmentation::UnicodeSegmentation;

const SETTLE: f64 = 0.16;

#[derive(Default)]
pub(in crate::conversation) struct Ink {
    // Measured from the end of the last rendered Markdown block. A new
    // block can contain fewer bytes than the delta that introduced it.
    pending: usize,
    arrivals: Vec<(usize, f64)>,
}

impl Ink {
    pub(in crate::conversation) fn arrive(&mut self, previous: usize, bytes: usize) {
        if previous == 0 {
            self.pending = 0;
            self.arrivals.clear();
        }
        self.pending += bytes;
    }

    pub(super) fn advance(&mut self, now: f64, enabled: bool) {
        if !enabled {
            self.arrivals.clear();
        } else {
            self.arrivals.retain(|(_, at)| now - at < SETTLE);
            if self.pending > 0 {
                for (bytes, _) in &mut self.arrivals {
                    *bytes += self.pending;
                }
                self.arrivals.push((self.pending, now));
            }
        }
        self.pending = 0;
    }

    pub(super) fn active(&self) -> bool {
        !self.arrivals.is_empty()
    }

    // Only the tint changes. The first frame contains the entire received
    // string, including combining marks and joined emoji.
    pub(super) fn tint(&self, job: &mut LayoutJob, now: f64, primary: Color32) {
        if self.arrivals.is_empty() || job.text.is_empty() {
            return;
        }
        let mut end = job.text.len();
        let mut boundaries = job.text.grapheme_indices(true).rev().peekable();
        for &(bytes, at) in self.arrivals.iter().rev() {
            let target = job.text.len().saturating_sub(bytes);
            while boundaries.peek().is_some_and(|(pos, _)| *pos > target) {
                boundaries.next();
            }
            let start = boundaries.peek().map_or(0, |(pos, _)| *pos);
            if start >= end {
                continue;
            }
            let amount = 0.76 * (1. - ((now - at) / SETTLE).clamp(0., 1.) as f32).powi(2);
            let mut first = job.sections.partition_point(|s| s.byte_range.end <= start);
            if first < job.sections.len() && job.sections[first].byte_range.start < start {
                let mut tail = job.sections[first].clone();
                tail.leading_space = 0.;
                tail.byte_range.start = start;
                job.sections[first].byte_range.end = start;
                first += 1;
                job.sections.insert(first, tail);
            }
            for part in &mut job.sections[first..] {
                if part.byte_range.start >= end {
                    break;
                }
                part.format.color = part.format.color.lerp_to_gamma(primary, amount);
            }
            end = start;
            if end == 0 {
                break;
            }
        }
    }
}

// One uninterrupted stroke, like a row of quills. Animate the envelope
// instead of moving the label or suggesting a percentage of completion.
pub(super) fn working(ui: &mut Ui, t: Theme, progress: Option<&str>) {
    let label = progress.unwrap_or(tr("Working"));
    let width = ui.available_width();
    let text = ui.painter().layout(
        label.into(),
        ty::label_large(),
        t.muted,
        (width - 57.).max(1.),
    );
    let (rect, response) =
        ui.allocate_exact_size(vec2(width, (text.size().y + 8.).max(32.)), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label));
    if !ui.is_rect_visible(rect) {
        return;
    }
    let y = rect.center().y;
    let x = rect.left() + 2.;
    wave(ui, t, x, y, 42.);
    ui.painter()
        .galley(pos2(x + 55., y - text.size().y * 0.5), text, t.muted);
}

pub(super) fn wave(ui: &Ui, t: Theme, x: f32, y: f32, width: f32) {
    // A tall status row can remain visible after its indicator has scrolled
    // away. Include every crest, the stroke and the antialias fringe.
    let scale = (width / 42.).sqrt();
    let amplitude = 6. * scale;
    let bounds = egui::Rect::from_min_max(pos2(x, y - amplitude), pos2(x + width, y + amplitude))
        .expand(3. + 2. / ui.ctx().pixels_per_point());
    if !ui.is_rect_visible(bounds) {
        return;
    }
    let phase = if t.motion {
        crate::design::motion::request_repaint_if_visible(
            ui.ctx(),
            Some(Duration::from_millis(32)),
        );
        ui.input(|input| (input.time * 4.2).rem_euclid(std::f64::consts::TAU) as f32)
    } else {
        0.
    };
    let points = (0..=48)
        .map(|i| {
            let u = i as f32 / 48.;
            let envelope = (u * std::f32::consts::PI).sin();
            let wave = (u * std::f32::consts::TAU * 3. - phase).sin();
            pos2(x + u * width, y + wave * (2. + 4. * envelope) * scale)
        })
        .collect();
    ui.painter().line(
        points,
        Stroke::new(if width >= 40. { 2.6_f32 } else { 2. }, t.primary),
    );
}

#[test]
fn clipped_wave_sleeps_and_partial_crests_keep_animating() {
    use egui::{CentralPanel, Context, RawInput, Rect, Shape, ViewportId};
    let ctx = Context::default();
    let theme = Theme::new(Color32::BLUE, false, true);
    let render = |top: f32, motion: bool| {
        let out = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                ui.set_clip_rect(Rect::from_min_max(pos2(0., top), pos2(200., 200.)));
                wave(ui, Theme { motion, ..theme }, 20., 60., 42.);
            });
        });
        (
            out.shapes.iter().any(|s| matches!(s.shape, Shape::Path(_))),
            out.viewport_output[&ViewportId::ROOT].repaint_delay,
        )
    };
    for _ in 0..3 {
        render(80., true);
    }
    assert_eq!(render(80., true), (false, Duration::MAX));
    let (painted, delay) = render(61., true);
    assert!(painted && delay < Duration::MAX);
    assert_eq!(render(61., false), (true, Duration::MAX));
}

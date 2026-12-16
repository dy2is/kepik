//! A dismissed dialog has no controls. Paint its last visible frame during
//! the short exit so it cannot trap focus, repeat an action or change copy.
use super::*;

pub(crate) struct Outgoing {
    pub(crate) panel: Panel,
    layer: LayerId,
    view: Rect,
    scale: f32,
    offset: Vec2,
    alpha: f32,
    shapes: Vec<epaint::ClippedShape>,
}

impl Outgoing {
    pub(super) fn record(
        ctx: &Context,
        panel: Panel,
        layer: LayerId,
        offset: Vec2,
        alpha: f32,
        previous: Option<Self>,
    ) -> Self {
        let mut shapes = previous.map(|p| p.shapes).unwrap_or_default();
        shapes.clear();
        ctx.graphics(|g| {
            if let Some(list) = g.get(layer) {
                shapes.extend(list.all_entries().cloned());
            }
        });
        Self {
            panel,
            layer,
            view: ctx.screen_rect(),
            scale: ctx.pixels_per_point(),
            offset,
            alpha,
            shapes,
        }
    }

    pub(super) fn paint(&self, ctx: &Context, reveal: chrome::Reveal) {
        if self.view != ctx.screen_rect()
            || self.scale != ctx.pixels_per_point()
            || self.alpha <= 0.001
        {
            return;
        }
        let mut painter = ctx.layer_painter(self.layer);
        painter.set_opacity((reveal.opacity / self.alpha).min(1.));
        let offset = vec2(0., (1. - reveal.position) * 24.) - self.offset;
        for entry in &self.shapes {
            let mut shape = entry.shape.clone();
            // The scrim belongs to the window. Only dialog content moves.
            let delta = if matches!(&shape, Shape::Rect(r) if r.rect == self.view) {
                Vec2::ZERO
            } else {
                offset
            };
            shape.translate(delta);
            painter
                .with_clip_rect(entry.clip_rect.translate(delta))
                .add(shape);
        }
    }
}

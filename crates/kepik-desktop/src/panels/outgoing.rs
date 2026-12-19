//! A dismissed dialog or popover has no controls. Paint its last visible frame
//! during the short exit so it cannot trap focus, repeat an action or change copy.
use super::*;

enum ExitKind {
    Modal {
        offset: Vec2,
        alpha: f32,
    },
    Popover {
        start_rect: Rect,
        target_rect: Rect,
        captured_rect: Rect,
        safe: Rect,
        captured_alpha: f32,
        corner_start: f32,
        corner_end: f32,
        theme: Theme,
    },
}

pub(crate) struct Outgoing {
    pub(crate) panel: Panel,
    exit_id: Id,
    view: Rect,
    scale: f32,
    kind: ExitKind,
    shapes: Vec<epaint::ClippedShape>,
}

fn collect_shapes(ctx: &Context, layer: LayerId, take_layer: bool) -> Vec<epaint::ClippedShape> {
    if take_layer {
        ctx.graphics_mut(|g| g.get_mut(layer).map(std::mem::take))
            .map(|list| list.all_entries().cloned().collect())
            .unwrap_or_default()
    } else {
        ctx.graphics(|g| {
            g.get(layer)
                .map(|list| list.all_entries().cloned().collect())
                .unwrap_or_default()
        })
    }
}

fn is_outer_popover_frame(shape: &Shape, captured_rect: Rect) -> bool {
    match shape {
        Shape::Vec(items) => items
            .iter()
            .any(|s| matches!(s, Shape::Rect(r) if r.blur_width > 0.)),
        Shape::Rect(r) => {
            r.blur_width > 0.
                || (r.rect.min.distance(captured_rect.min) < 2.
                    && r.rect.max.distance(captured_rect.max) < 2.)
        }
        _ => false,
    }
}

impl Outgoing {
    pub(super) fn record_modal(
        ctx: &Context,
        panel: Panel,
        exit_id: Id,
        layer: LayerId,
        offset: Vec2,
        alpha: f32,
        take_layer: bool,
    ) -> Option<Self> {
        let shapes = collect_shapes(ctx, layer, take_layer);
        if shapes.is_empty() {
            return None;
        }
        Some(Self {
            panel,
            exit_id,
            view: ctx.screen_rect(),
            scale: ctx.pixels_per_point(),
            kind: ExitKind::Modal { offset, alpha },
            shapes,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn record_popover(
        ctx: &Context,
        panel: Panel,
        exit_id: Id,
        layer: LayerId,
        start_rect: Rect,
        target_rect: Rect,
        captured_rect: Rect,
        safe: Rect,
        captured_alpha: f32,
        corner_start: f32,
        corner_end: f32,
        theme: Theme,
        take_layer: bool,
    ) -> Option<Self> {
        let mut shapes = collect_shapes(ctx, layer, take_layer);
        shapes.retain(|entry| !is_outer_popover_frame(&entry.shape, captured_rect));
        if shapes.is_empty() {
            return None;
        }
        Some(Self {
            panel,
            exit_id,
            view: ctx.screen_rect(),
            scale: ctx.pixels_per_point(),
            kind: ExitKind::Popover {
                start_rect,
                target_rect,
                captured_rect,
                safe,
                captured_alpha,
                corner_start,
                corner_end,
                theme,
            },
            shapes,
        })
    }

    /// Paint the outgoing snapshot using its exit `Presence`.
    /// Returns `true` while still mounted, `false` once finished.
    pub(super) fn paint(&self, ctx: &Context, motion: bool, active_modal: bool) -> bool {
        if !motion
            || design::motion::is_window_minimized(ctx)
            || self.view != ctx.screen_rect()
            || self.scale != ctx.pixels_per_point()
        {
            design::motion::Presence::clear(ctx, self.exit_id);
            return false;
        }

        match &self.kind {
            ExitKind::Modal { offset, alpha } => {
                if *alpha <= 0.001 {
                    design::motion::Presence::clear(ctx, self.exit_id);
                    return false;
                }
                let presence = design::motion::Presence::sample(
                    ctx,
                    self.exit_id,
                    false,
                    motion,
                    design::motion::PresenceSpec::STANDARD,
                );
                if !presence.mounted {
                    return false;
                }
                let mut painter = ctx.layer_painter(LayerId::new(Order::Foreground, self.exit_id));
                painter.set_opacity((presence.effects / *alpha).min(1.));
                let travel = vec2(0., (1. - presence.spatial) * 24.) - *offset;
                for entry in &self.shapes {
                    let is_scrim = matches!(&entry.shape, Shape::Rect(r) if r.rect == self.view);
                    if active_modal && is_scrim {
                        continue;
                    }
                    let mut shape = entry.shape.clone();
                    let delta = if is_scrim { Vec2::ZERO } else { travel };
                    shape.translate(delta);
                    painter
                        .with_clip_rect(entry.clip_rect.translate(delta))
                        .add(shape);
                }
                true
            }
            ExitKind::Popover {
                start_rect,
                target_rect,
                captured_rect,
                safe,
                captured_alpha,
                corner_start,
                corner_end,
                theme,
            } => {
                if *captured_alpha <= 0.001 {
                    design::motion::Presence::clear(ctx, self.exit_id);
                    return false;
                }
                let presence = design::motion::Presence::sample(
                    ctx,
                    self.exit_id,
                    false,
                    motion,
                    design::motion::PresenceSpec::POPOVER,
                );
                if !presence.mounted {
                    return false;
                }
                let k = presence.spatial.clamp(0., 1.);
                let alpha = presence.effects.clamp(0., 1.);
                let cur_min = pos2(
                    lerp(start_rect.min.x..=target_rect.min.x, k),
                    lerp(start_rect.min.y..=target_rect.min.y, k),
                );
                let cur_max = pos2(
                    lerp(start_rect.max.x..=target_rect.max.x, k),
                    lerp(start_rect.max.y..=target_rect.max.y, k),
                );
                let cur_rect = Rect::from_min_max(cur_min.max(safe.min), cur_max.min(safe.max));
                if cur_rect.width() < 2. || cur_rect.height() < 2. {
                    return true;
                }
                let p = ctx.layer_painter(LayerId::new(Order::Foreground, self.exit_id));
                let corner_r = lerp(*corner_start..=*corner_end, k).round() as u8;
                let radius = CornerRadius::same(corner_r);
                let shadow =
                    design::elevation_shadow(*theme, 3, (0.35 + 0.65 * alpha).min(1.0) * alpha);
                p.add(Shape::Rect(shadow.as_shape(cur_rect, radius)));
                p.rect(
                    cur_rect,
                    radius,
                    theme.raised.gamma_multiply(alpha),
                    Stroke::new(1_f32, theme.outline.gamma_multiply(alpha)),
                    StrokeKind::Inside,
                );

                let inner_clip = cur_rect.shrink(1.0);
                if inner_clip.is_positive() {
                    let delta = cur_rect.left_bottom() - captured_rect.left_bottom();
                    let mut inner_p = p.with_clip_rect(inner_clip);
                    inner_p.set_opacity((alpha / *captured_alpha).min(1.));
                    for entry in &self.shapes {
                        let clip = entry.clip_rect.translate(delta).intersect(inner_clip);
                        if clip.is_positive() {
                            let mut shape = entry.shape.clone();
                            shape.translate(delta);
                            inner_p.with_clip_rect(clip).add(shape);
                        }
                    }
                }
                true
            }
        }
    }
}

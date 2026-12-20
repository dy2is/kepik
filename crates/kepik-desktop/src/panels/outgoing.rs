//! Retain only the last painted panel. Replaying a disabled UI here would
//! re-run widget code and a new egui Area has an invisible first sizing pass.
use super::*;
use design::motion::{Presence, PresenceSpec};

pub(super) enum ExitKind {
    Modal {
        offset: Vec2,
        alpha: f32,
    },
    Popover {
        geo: PopoverGeometry,
        captured: Rect,
        alpha: f32,
        raised: Color32,
        outline: Color32,
        shadow: epaint::Shadow,
        body: std::ops::Range<usize>,
    },
}

pub(crate) struct Outgoing {
    pub(crate) panel: Panel,
    view: Rect,
    scale: f32,
    kind: ExitKind,
    shapes: Vec<epaint::ClippedShape>,
}

impl Desktop {
    pub(super) fn remember_panel(
        &mut self,
        ctx: &Context,
        panel: Panel,
        layer: LayerId,
        kind: ExitKind,
    ) {
        // Reuse storage across open frames. Galleys and meshes are Arc-backed;
        // never retain the catalog, request IDs, input handlers or widget tree.
        let mut shapes = self
            .panel_paint
            .take()
            .map(|p| p.shapes)
            .unwrap_or_default();
        shapes.clear();
        if self.theme.motion {
            ctx.graphics(|g| {
                if let Some(list) = g.get(layer) {
                    shapes.extend(list.all_entries().cloned());
                }
            });
        }
        self.panel_paint = Some(Outgoing {
            panel,
            view: ctx.screen_rect(),
            scale: ctx.pixels_per_point(),
            kind,
            shapes,
        });
        self.retire_panel(ctx);
    }

    /// The panel can change before layout (RPC, keyboard or composer trigger)
    /// or inside it. In either case start the exit at the dismissal timestamp.
    pub(super) fn retire_panel(&mut self, ctx: &Context) {
        let active = self.panel.map(panel_presence_id);
        if self
            .outgoing
            .as_ref()
            .is_some_and(|p| Some(p.id()) == active)
        {
            // Reverse in place. The live surface will sample the same spring,
            // including the velocity it had when the user reopened it.
            self.outgoing = None;
        }
        let Some(paint) = self.panel_paint.take_if(|p| Some(p.id()) != active) else {
            return;
        };
        if let Some(previous) = self.outgoing.take() {
            Presence::clear(ctx, previous.id());
        }
        if paint.can_paint(ctx, self.theme.motion) && paint.exit(ctx).mounted {
            self.outgoing = Some(paint);
        } else {
            Presence::clear(ctx, paint.id());
        }
        design::motion::request_repaint_if_visible(ctx, None);
    }
}

impl Outgoing {
    fn id(&self) -> Id {
        panel_presence_id(self.panel)
    }

    fn exit(&self, ctx: &Context) -> Presence {
        let spec = if self.panel.is_popover() {
            PresenceSpec::POPOVER
        } else {
            PresenceSpec::STANDARD
        };
        Presence::sample(ctx, self.id(), false, true, spec)
    }

    fn can_paint(&self, ctx: &Context, motion: bool) -> bool {
        let alpha = match self.kind {
            ExitKind::Modal { alpha, .. } | ExitKind::Popover { alpha, .. } => alpha,
        };
        motion
            && alpha > 0.001
            && !self.shapes.is_empty()
            && !design::motion::is_window_minimized(ctx)
            && self.view == ctx.screen_rect()
            && self.scale == ctx.pixels_per_point()
    }

    pub(super) fn paint(&self, ctx: &Context, motion: bool, active_modal: bool) -> bool {
        if !self.can_paint(ctx, motion) {
            Presence::clear(ctx, self.id());
            return false;
        }
        let presence = self.exit(ctx);
        if !presence.mounted {
            return false;
        }
        // A successor's controls must remain above the paint-only layer.
        let mut p = ctx.layer_painter(LayerId::new(Order::Middle, self.id()));
        match &self.kind {
            ExitKind::Modal { offset, alpha } => {
                p.set_opacity((presence.effects / *alpha).min(1.));
                let travel = vec2(0., (1. - presence.spatial) * 24.) - *offset;
                for entry in &self.shapes {
                    let is_scrim = matches!(&entry.shape, Shape::Rect(r) if r.rect == self.view);
                    if active_modal && is_scrim {
                        continue;
                    }
                    let mut shape = entry.shape.clone();
                    let delta = if is_scrim { Vec2::ZERO } else { travel };
                    shape.translate(delta);
                    p.with_clip_rect(entry.clip_rect.translate(delta))
                        .add(shape);
                }
            }
            ExitKind::Popover {
                geo,
                captured,
                alpha,
                raised,
                outline,
                shadow,
                body,
            } => {
                let (rect, radius) = geo.frame(presence.spatial);
                let opacity = presence.effects;
                if rect.width() < 2. || rect.height() < 2. {
                    return true;
                }
                let mut shadow = *shadow;
                shadow.color = shadow
                    .color
                    .gamma_multiply((0.35 + 0.65 * opacity) * opacity);
                p.add(Shape::Rect(shadow.as_shape(rect, radius)));
                p.rect(
                    rect,
                    radius,
                    raised.gamma_multiply(opacity),
                    Stroke::new(1_f32, outline.gamma_multiply(opacity)),
                    StrokeKind::Inside,
                );
                let inner = rect.shrink(1.);
                let (contents, _) = geo.body_clip(rect);
                let top = rect.min - captured.min;
                let bottom = if geo.close_left() {
                    rect.left_bottom() - captured.left_bottom()
                } else {
                    rect.right_bottom() - captured.right_bottom()
                };
                p.set_opacity((opacity / *alpha).min(1.));
                // The live body is laid out from the moving top. Only the
                // divider and fused trigger are anchored to the bottom.
                for (i, entry) in self.shapes.iter().enumerate().skip(body.start) {
                    let (delta, bounds) = if i < body.end {
                        (top, contents)
                    } else {
                        (bottom, inner)
                    };
                    let clip = entry.clip_rect.translate(delta).intersect(bounds);
                    if clip.is_positive() {
                        let mut shape = entry.shape.clone();
                        shape.translate(delta);
                        p.with_clip_rect(clip).add(shape);
                    }
                }
            }
        }
        true
    }
}

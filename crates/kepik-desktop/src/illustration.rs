//! The night watch. The eye follows the pointer, and the quills lift on hover.
use crate::design::{
    hex,
    motion::{watch_mascot, MascotWatch, Spring},
    Theme,
};
use egui::*;
use std::f32::consts::TAU;

pub const QUILL_RADIUS: f32 = 100.;
pub const FLOWER_RADIUS: f32 = 96.;

/// The watch uses the flower's coordinates. The mascot is slightly larger
/// and shifted relative to it, including its quill response and gaze origin.
pub fn welcome_body(center: Pos2, scale: f32) -> (Pos2, f32) {
    (center + vec2(2., 2.) * scale, scale * 1.03)
}

fn scene_rect(ui: &Ui) -> Rect {
    // The workspace paints the banner before allocating any widgets in its
    // scope. Its min_rect (used by ui_contains_pointer) is still empty here.
    ui.clip_rect().intersect(ui.max_rect())
}

pub fn scene_position(
    ctx: &Context,
    layer: LayerId,
    scene: Rect,
    top_layer: Option<LayerId>,
    pos: Pos2,
) -> Option<Pos2> {
    if top_layer != Some(layer) || !scene.is_positive() {
        return None;
    }
    let local = ctx
        .layer_transform_from_global(layer)
        .map_or(pos, |t| t * pos);
    scene.contains(local).then_some(local)
}

fn scene_pointer(ui: &Ui) -> Option<Pos2> {
    let pos = ui.input(|i| i.pointer.hover_pos())?;
    scene_position(
        ui.ctx(),
        ui.layer_id(),
        scene_rect(ui),
        ui.ctx().layer_id_at(pos),
        pos,
    )
}

pub fn mascot(ui: &Ui, center: Pos2, s: f32, t: Theme, scene: bool, backdrop: bool) {
    let p = ui.painter();
    let at = |x: f32, y: f32| center + vec2(x - 100., y - 64.) * s;
    let pointer = (scene && t.motion).then(|| scene_pointer(ui)).flatten();
    let lift = if scene {
        Spring::Spatial.sample(
            ui.ctx(),
            ui.id().with("quills"),
            pointer.is_some_and(|pt| pt.distance(center) < QUILL_RADIUS * s),
            t.motion,
        )
    } else {
        0.
    };
    let dot = |x, y, r: f32, c| {
        p.circle_filled(at(x, y), r * s, c);
    };
    let oval = |x, y, w: f32, h: f32, c| {
        p.add(Shape::ellipse_filled(at(x, y), vec2(w, h) * s, c));
    };
    let poly = |v: &[(f32, f32)], c| {
        p.add(Shape::convex_polygon(
            v.iter().map(|(x, y)| at(*x, *y)).collect(),
            c,
            Stroke::NONE,
        ));
    };
    let line = |v: &[(f32, f32)], c, w: f32| {
        p.add(Shape::line(
            v.iter().map(|(x, y)| at(*x, *y)).collect(),
            Stroke::new(s * w, c),
        ));
    };
    let brown = hex("#402116");
    let ember = hex("#D44E14");
    let mango = hex("#FFAA58");
    let peach = hex("#FFD8AA");
    if backdrop {
        let straw = t.primary_container;
        let sage = t.primary;
        let mist = t.tertiary_container;
        dot(99., 65., 61., straw);
        oval(101., 108., 102., 6., mist);
        for (x, y, dir, r) in [
            (31., 105., -1., 34.),
            (35., 102., 1., 19.),
            (167., 107., 1., 39.),
            (184., 107., 1., 25.),
        ] {
            let end = (x + dir * r * 0.49, y - r);
            let mut pts = vec![];
            for i in 0..24 {
                let a = TAU * (i as f32) / 24.;
                let k = (a.cos() + 1.) * 0.5;
                pts.push((
                    x + (end.0 - x) * k + a.sin() * r * 0.17,
                    y - r * k + a.sin() * dir * r * 0.07,
                ));
            }
            poly(&pts, if r > 30. { sage } else { mist });
            line(
                &[(x, y), (x + dir * r * 0.36, y - r * 0.72)],
                if r > 30. { mist } else { sage },
                1.2,
            );
        }
        oval(99., 108., 59., 3., hex("#799882"));
    }
    oval(75., 102., 11., 6., brown);
    oval(124., 102., 11., 6., brown);
    oval(91., 69., 55., 36., ember);
    for i in 0..12 {
        let a = 3.0 + (i as f32) * 0.285;
        let tip = |theta: f32, w: f32, h: f32| (92. + theta.cos() * w, 72. + theta.sin() * h);
        // The middle quills rise furthest. Keep both ends rooted in the body.
        let reach = lift * (1. - a.sin() * 0.45);
        let b = tip(a - 0.06 * reach, 65. + reach * 5., 59. + reach * 7.);
        poly(
            &[tip(a - 0.31, 50., 43.), b, tip(a + 0.21, 52., 45.)],
            ember,
        );
    }
    oval(90., 65., 53., 44., ember);
    for (x, y) in [
        (53., 54.),
        (71., 39.),
        (81., 60.),
        (53., 82.),
        (100., 34.),
        (69., 73.),
        (118., 38.),
        (67., 91.),
    ] {
        line(&[(x - 3., y - 2.), (x + 2., y + 3.)], mango, 3.8);
    }
    oval(109., 79., 37., 28., mango);
    dot(98., 57., 13., brown);
    dot(98., 57., 9., mango);
    oval(123., 75., 30., 27., peach);
    poly(
        &[
            (139., 53.),
            (166., 76.),
            (149., 92.),
            (123., 101.),
            (122., 66.),
        ],
        peach,
    );
    dot(162., 75., 6.5, brown);
    dot(134., 67., 4.7, brown);
    let gaze = pointer.map_or(Vec2::ZERO, |m| (m - at(134., 67.)).normalized());
    dot(135. + gaze.x, 65.6 + gaze.y, 1.45, Color32::WHITE);
    oval(122., 78., 6., 3.8, hex("#FA9775"));
    line(
        &[(137., 81.), (140., 83.), (144., 83.), (147., 80.)],
        brown,
        1.7,
    );
}
/// The local mascot sits in a single fluted shape. Use a triangle fan so
/// inward curves stay smooth. Only the pointer response changes the silhouette.
pub fn welcome(ui: &Ui, center: Pos2, s: f32, t: Theme) {
    let p = ui.painter();
    let (body, scale) = welcome_body(center, s);
    if t.motion {
        watch_mascot(
            ui,
            MascotWatch {
                layer_id: ui.layer_id(),
                scene_rect: scene_rect(ui),
                center,
                eye: body + vec2(34., 3.) * scale,
                scale: s,
            },
        );
    }
    let hot = t.motion
        && scene_pointer(ui).is_some_and(|point| point.distance(center) < FLOWER_RADIUS * s);
    let lift = Spring::Spatial.sample(ui.ctx(), ui.id().with("welcome-shape"), hot, t.motion);
    let mut mesh = Mesh::default();
    let tint = t.tertiary_container;
    let origin = center - vec2(2., 0.) * s;
    mesh.colored_vertex(origin, tint);
    for j in 0..=192 {
        let angle = TAU * (j as f32) / 192.;
        let direction = Vec2::angled(angle);
        let lobes = (8. * angle - 0.42 - lift * 0.52).cos();
        let k = 1. + (0.064 + 0.026 * lift) * lobes;
        let pt = origin + direction * Vec2::splat(84.) * s * k;
        mesh.colored_vertex(pt, tint);
        if j > 0 {
            mesh.add_triangle(0, j, j + 1);
        }
    }
    p.add(mesh);
    let foot = center + vec2(0., 52.) * s;
    p.add(Shape::ellipse_filled(
        foot,
        vec2(67., 5.) * s,
        t.on_tertiary_container.gamma_multiply(0.16),
    ));
    mascot(ui, body, scale, t, true, false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn welcome_star_is_circular_and_balanced() {
        let ctx = Context::default();
        let t = Theme::new(hex("#0470D1"), true, false);
        let center = pos2(240., 200.);
        let scale = 1.25;
        let out = ctx.run(Default::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                welcome(ui, center, scale, t);
            });
        });
        let mesh = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Mesh(m) if m.vertices.len() == 194 => Some(m),
                _ => None,
            })
            .expect("welcome M3E star mesh");
        let origin = mesh.vertices[0].pos;
        assert!((origin - (center - vec2(2., 0.) * scale)).length() < 0.01);
        let bounds =
            Rect::from_points(&mesh.vertices[1..].iter().map(|v| v.pos).collect::<Vec<_>>());
        assert!(
            (bounds.width() - bounds.height()).abs() < 0.5,
            "expected circular 8-lobed star, got {}x{}",
            bounds.width(),
            bounds.height()
        );
        let expected_radius = 84. * scale;
        for v in &mesh.vertices[1..] {
            let r = v.pos.distance(origin);
            assert!(
                (r - expected_radius).abs() <= expected_radius * 0.065,
                "unexpected lobe radius {r} vs {expected_radius}"
            );
        }
    }
}

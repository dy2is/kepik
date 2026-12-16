//! The night watch. The eye follows the pointer, and the quills lift on hover.
use crate::design::{hex, motion::Spring, Theme};
use egui::*;
use std::f32::consts::TAU;

pub fn hedgehog(ui: &Ui, center: Pos2, s: f32, t: Theme, scene: bool) {
    mascot(ui, center, s, t, scene, scene);
}

pub fn mascot(ui: &Ui, center: Pos2, s: f32, t: Theme, scene: bool, backdrop: bool) {
    let p = ui.painter();
    let at = |x: f32, y: f32| center + vec2(x - 100., y - 64.) * s;
    // Keep the empty canvas quiet behind a dialog. Only the welcome
    // illustration reacts, never the small app mark or a reduced-motion view.
    let pointer = (scene && t.motion && ui.ui_contains_pointer())
        .then(|| ui.input(|i| i.pointer.hover_pos()))
        .flatten();
    let lift = if scene {
        Spring::Spatial.sample(
            ui.ctx(),
            ui.id().with("quills"),
            pointer.is_some_and(|pt| pt.distance(center) < 100. * s),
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
        let straw = t.tint;
        let sage = t.primary;
        let mist = t.tertiary;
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
/// Two low ridgelines join the empty project canvas to the composer.
pub fn landscape(ui: &Ui, r: Rect, t: Theme) {
    let p = ui.painter();
    let w = r.width();
    let s = (w / 760.).clamp(0.60, 1.);
    let foot = r.bottom() + 16.;
    for layer in [0, 1] {
        let mut mesh = Mesh::default();
        for j in 0..=96 {
            let u = j as f32 / 96.;
            let x = r.left() + 8. + u * (w - 16.);
            let hill = if layer == 0 {
                16. + 33. * (u * 7.7 + 0.9).sin().powi(2) + u * 35.
            } else {
                13. + 22. * (u * 8.6 + 2.4).sin().powi(2) + u * 25.
            };
            let height = hill * (u * 5.).min(1.) * ((1. - u) * 10.).min(1.) * s;
            let c = if layer == 0 { t.container } else { t.accent };
            mesh.colored_vertex(pos2(x, foot - height), c);
            mesh.colored_vertex(pos2(x, foot), c);
            if j > 0 {
                let a = j * 2;
                mesh.add_triangle(a - 2, a - 1, a);
                mesh.add_triangle(a - 1, a + 1, a);
            }
        }
        p.add(mesh);
    }
    hedgehog(
        ui,
        pos2(r.right() - 122. * s, r.bottom() - 58. * s),
        s * 1.10,
        t,
        true,
    );
}

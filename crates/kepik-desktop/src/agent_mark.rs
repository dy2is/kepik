//! Stable subagent portraits. The name and status remain separate text.
use egui::{vec2, Color32, Mesh, Painter, Rect, Shape, Vec2};
use std::f32::consts::TAU;
use std::sync::OnceLock;

const FORMS: usize = 12;
const SAMPLES: usize = 72;
const TILTS: [f32; 3] = [0., 0.26, -0.26];

// Light and dark foregrounds, ordered around the hue circle. Two intermediate
// tones between each pair let a second group keep its own colors.
const TONES: [[u32; 2]; 11] = [
    [0xA43528, 0xFFB3A5],
    [0x994500, 0xFFB779],
    [0x735200, 0xF6CE65],
    [0x476412, 0xB9DE80],
    [0x006740, 0x7CDEB2],
    [0x006861, 0x79DBCD],
    [0x00667F, 0x81D6EF],
    [0x0059A6, 0xA4CDFF],
    [0x4D45AB, 0xC4BCFF],
    [0x82349E, 0xE6B1FF],
    [0xA12467, 0xFFAFD5],
];

fn identity(seed: &str, ordinal: usize) -> (usize, usize) {
    // FNV-1a fixes the starting point across launches. Advance by creation
    // order, jumping nearly halfway around the palette between neighbors.
    let hash = seed.bytes().fold(0x811c_9dc5_u32, |h, byte| {
        (h ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    let form = (hash as usize % FORMS + ordinal % FORMS) % FORMS;
    let hue = ((hash >> 16) as usize + ordinal % TONES.len() * 5) % TONES.len();
    (
        form + FORMS * (ordinal / FORMS % TILTS.len()),
        hue * 3 + ordinal / TONES.len() % 3,
    )
}

fn colors(tone: usize, dark: bool) -> (Color32, Color32) {
    let hue = tone / 3;
    let mix = (tone % 3) as u16;
    let swatch = |i: usize| TONES[i % TONES.len()][usize::from(dark)].to_be_bytes();
    let (a, b) = (swatch(hue), swatch(hue + 1));
    let channel = |i: usize| ((a[i] as u16 * (3 - mix) + b[i] as u16 * mix) / 3) as u8;
    let eyes = if dark {
        Color32::from_rgb(30, 23, 36)
    } else {
        Color32::WHITE
    };
    (Color32::from_rgb(channel(1), channel(2), channel(3)), eyes)
}

// Sample clockwise from the top. Each contour is star-shaped about the
// origin, including the concave petals, so a triangle fan fills it exactly.
fn point(form: usize, angle: f32) -> Vec2 {
    let (x, y) = angle.sin_cos();
    let y = -y;
    let ray = vec2(x, y);
    let wave = |n: f32| (n * angle).cos();
    let rounded = |p: f32| ray / (x.abs().powf(p) + y.abs().powf(p)).powf(1. / p);
    match form {
        0 => ray * (0.86 + 0.14 * wave(6.)), // scallop
        1 => {
            let p = rounded(4.);
            vec2(0.83 * p.x - 0.17 * p.y, 0.91 * p.y)
        }
        2 => ray * (1.02 - 0.27 * wave(4.)), // clover
        3 => vec2(x * (0.96 + 0.34 * y), y),
        4 => ray * (0.85 + 0.15 * wave(8.)), // sun
        5 if y < 0. => vec2(0.91 * x, y),
        5 => {
            let p = rounded(5.);
            vec2(0.91 * p.x, 0.89 * p.y)
        }
        6 => ray * (0.76 + 0.205 * wave(4.) + 0.035 * wave(8.)), // spark
        7 => vec2(x - 0.18 * (2. * angle).sin(), y - 0.18 * wave(2.) + 0.17),
        8 => ray * (0.85 + 0.19 * wave(5.)),
        9 => rounded(1.29), // soft diamond
        10 => {
            let p = rounded(3.2);
            vec2(p.x, 0.85 * p.y - 0.14 * p.y.max(0.) * (p.x * TAU).cos())
        }
        _ => vec2(x, y * (0.84 + 0.24 * x * x) - 0.25 * x),
    }
}

type Outline = [Vec2; SAMPLES];

fn outline(shape: usize) -> &'static Outline {
    static SHAPES: OnceLock<[Outline; FORMS * TILTS.len()]> = OnceLock::new();
    &SHAPES.get_or_init(|| {
        std::array::from_fn(|i| {
            let (s, c) = TILTS[i / FORMS].sin_cos();
            let mut extent = 0_f32;
            let mut points = std::array::from_fn(|j| {
                let p = point(i % FORMS, TAU * j as f32 / SAMPLES as f32);
                let v = vec2(c * p.x - s * p.y, s * p.x + c * p.y);
                extent = extent.max(v.x.abs()).max(v.y.abs());
                v
            });
            for p in &mut points {
                *p /= extent;
            }
            points
        })
    })[shape]
}

// Face geometry is expressed in radii. Keep the features in the central
// disk shared by all outlines, including the small diamond and the spark.
fn expression(seed: &str, ordinal: usize) -> usize {
    let start = seed
        .bytes()
        .fold(0_u32, |h, b| h.rotate_left(5) ^ u32::from(b));
    // Thirteen expressions and twelve contours walk through all 156 pairs.
    (start as usize % 13 + (ordinal % 13) * 5) % 13
}

// The ordinal is permuted, never reduced to a portrait table index.
// The odd products and xor shifts are invertible on u64, so two siblings
// cannot share a recipe. Rasterization at finite resolution is lossy.
fn recipe(parent: &str, n: usize) -> u64 {
    let salt = parent.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |x, b| {
        (x ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    let x = salt.wrapping_add((n as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

struct Portrait {
    pose: usize,
    // Independent controls for the outline and facial proportions.
    aspect: f32,
    turn: f32,
    taper: f32,
    ripple: f32,
    phase: f32,
    spread: f32,
    height: f32,
    gaze: f32,
    curl: f32,
    weight: f32,
    freckles: bool,
    flip: f32,
    tint: f32,
}

impl Portrait {
    fn new(parent: &str, n: usize) -> Self {
        let key = recipe(parent, n);
        // All 64 bits drive visible parameters. Keep neighboring agents on
        // different base silhouettes and expressions even in monochrome.
        let unit = |i: u32| ((key >> (5 * i)) & 31) as f32 / 15.5 - 1.;
        Self {
            pose: expression(parent, n),
            aspect: 0.14 * unit(0),
            turn: 0.28 * unit(1),
            taper: 0.16 * unit(2),
            ripple: 0.095 * unit(3),
            phase: TAU * unit(4) * 0.46,
            spread: 1. + 0.16 * unit(5),
            height: 1. + 0.13 * unit(6),
            gaze: 0.069 * unit(7),
            curl: 1. + 0.45 * unit(8),
            weight: 1. + 0.125 * unit(9),
            freckles: unit(10) > 0.26,
            flip: if key >> 63 == 0 { -1. } else { 1. },
            tint: ((key >> 55) & 255) as f32 / 255.,
        }
    }

    fn contour(&self, shape: usize, lift: f32) -> Outline {
        let (s, c) = (self.turn + lift).sin_cos();
        let mut extent = 0_f32;
        let mut points = std::array::from_fn(|i| {
            let p = outline(shape)[i];
            // Modulate the radial envelope. Preserve angular order and a
            // clear central area for the face even on a narrow diamond.
            let (x, y) = (p.x, p.y);
            let wave = (3. * TAU * i as f32 / SAMPLES as f32 + self.phase).cos();
            let scale = 1. + self.ripple * wave;
            let x = x * (1. + self.aspect + self.taper * y) * scale;
            let y = y * (1. - self.aspect * 0.55) * scale;
            let v = vec2(c * x - s * y, s * x + c * y);
            extent = extent.max(v.x.abs()).max(v.y.abs());
            v
        });
        for p in &mut points {
            *p /= extent;
        }
        points
    }

    fn palette(&self, tone: usize, dark: bool) -> (Color32, Color32) {
        let (color, ink) = colors(tone, dark);
        let next = colors((tone + 2) % (TONES.len() * 3), dark).0;
        (color.lerp_to_gamma(next, self.tint * 0.54), ink)
    }
}

// Ink bounds in face-local radii, including round caps and the minimum
// stroke width at small sizes. Measure before rotating the whole face.
fn feature_bounds(d: &Portrait, r: f32) -> (f32, f32) {
    let h = d.height;
    let cap = |w: f32| (w * d.weight).max(1.05 / r) * 0.5;
    let eye = -0.015 * h + cap(0.158);
    let grin = 0.17 * h - cap(0.105);
    match d.pose {
        0 => (-0.075 * h + 0.195 + 0.5 * 0.092_f32.max(1. / r), grin),
        1 => (-0.025 * h + cap(0.113), 0.135 * h - cap(0.134)),
        2 => (eye.max(0.005 * h + cap(0.11)), grin),
        3 => (-0.07 * h + 0.195, 0.18 * h - cap(0.104)),
        4 => (
            -0.105 * h + 0.095,
            0.213 * h - 0.107 - 0.5 * 0.115_f32.max(1.1 / r),
        ),
        5 => (
            (-0.105 + 0.078 * d.curl) * h + cap(0.115),
            0.19 * h - cap(0.11),
        ),
        6 => (0., 1.), // No mouth
        7 => (eye, (0.146 * h - cap(0.105)).min(0.113 * h - 0.064)),
        8 => (0.069 * h + cap(0.103), grin),
        9 => (-0.046 * h + 0.187, 0.23 * h - cap(0.092)),
        10 => (eye, 0.146 * h - cap(0.103)),
        11 => (-0.118 * h + 0.097, 0.078 * h),
        _ => (eye.max(-0.036 * h + 0.102), grin),
    }
}

fn separation(d: &Portrait, r: f32) -> f32 {
    let (bottom, top) = feature_bounds(d, r);
    // Split only the missing space between the eyes and the mouth.
    (0.13_f32.max(1.65 / r) - (top - bottom)).max(0.)
}

fn face(p: &Painter, rect: Rect, design: &Portrait, fill: Color32, ink: Color32, lean: f32) {
    let r = rect.width().min(rect.height()) * 0.48;
    let (sin, cos) = lean.sin_cos();
    let pose = design.pose;
    let gap = separation(design, r);
    let mouth = |y: f32| y + gap / design.height;
    let at = |x: f32, y: f32| {
        let x = (x * design.spread * design.flip + design.gaze) * 0.97;
        let y = y * design.height - gap * 0.5;
        rect.center() + vec2(cos * x - sin * y, sin * x + cos * y) * r
    };
    let dot = |x, y, w| {
        p.circle_filled(at(x, y), r * w, ink);
    };
    let line = |x, y, u, v, w: f32| {
        let a = at(x, y);
        let b = at(u, v);
        let width = (r * w * design.weight).max(1.05);
        p.line_segment([a, b], (width, ink));
        for pt in [a, b] {
            p.circle_filled(pt, width * 0.5, ink);
        }
    };
    let arc = |x: f32, y: f32, a: f32, h: f32, w: f32| {
        let points = (0..=10)
            .map(|i| {
                let u = i as f32 * 0.2 - 1.;
                at(x + a * u, y + h * design.curl * (1. - u * u))
            })
            .collect::<Vec<_>>();
        let width = (r * w * design.weight).max(1.05);
        p.circle_filled(points[0], width * 0.5, ink);
        p.circle_filled(points[10], width * 0.5, ink);
        p.add(Shape::line(points, (width, ink)));
    };
    let eye = |x| line(x, -0.15, x, -0.015, 0.158);
    let grin = || arc(0., mouth(0.17), 0.165, 0.092, 0.105);
    let large = r >= 13.;
    if design.freckles && large && !matches!(pose, 0 | 3 | 6 | 9) {
        for side in [-1., 1.] {
            dot(side * 0.373, mouth(0.15), 0.044);
            dot(side * 0.448, mouth(0.114), 0.034);
        }
    }
    match pose {
        0 => {
            // Round spectacles
            for x in [-0.244, 0.244] {
                p.circle_stroke(at(x, -0.075), 0.195 * r, ((0.092 * r).max(1.), ink));
                dot(x, -0.07, 0.065);
            }
            line(-0.05, -0.09, 0.05, -0.09, 0.08);
            if large {
                grin();
            }
        }
        1 => {
            // Beaming
            for x in [-0.24, 0.24] {
                arc(x, -0.025, 0.107, -0.12, 0.113);
            }
            arc(0., mouth(0.135), 0.19, 0.155, 0.134);
        }
        2 => {
            // A tiny comet
            eye(-0.235);
            line(0.13, -0.165, 0.325, -0.045, 0.11);
            line(0.325, -0.045, 0.13, 0.005, 0.11);
            grin();
        }
        3 => {
            // Visor
            for x in [-0.232, 0.232] {
                p.rect_filled(
                    Rect::from_center_size(at(x, -0.07), vec2(0.407, 0.31) * r),
                    0.105 * r,
                    ink,
                );
                if large {
                    p.line_segment([at(x - 0.09, -0.03), at(x, -0.133)], (r * 0.06, fill));
                }
            }
            line(-0.09, -0.11, 0.09, -0.11, 0.10);
            arc(0.05, mouth(0.18), 0.135, 0.058, 0.104);
        }
        4 => {
            // Whistling
            dot(-0.24, -0.105, 0.095);
            dot(0.24, -0.105, 0.095);
            p.circle_stroke(at(0., mouth(0.213)), r * 0.107, ((r * 0.115).max(1.1), ink));
        }
        5 => {
            // Drowsy
            for x in [-0.235, 0.235] {
                arc(x, -0.105, 0.115, 0.078, 0.115);
            }
            line(-0.062, mouth(0.19), 0.062, mouth(0.19), 0.11);
        }
        6 => {
            // One big eye
            p.circle_filled(at(0., -0.035), 0.317 * r, ink);
            p.circle_filled(at(0.052, -0.04), 0.186 * r, fill);
            dot(0.115, -0.115, 0.062);
        }
        7 => {
            // Feline
            for x in [-0.25, 0.25] {
                eye(x);
            }
            arc(-0.098, mouth(0.146), 0.098, 0.096, 0.105);
            arc(0.098, mouth(0.146), 0.098, 0.096, 0.105);
            if large {
                dot(0., mouth(0.113), 0.064);
            }
        }
        8 => {
            // Starry-eyed
            for x in [-0.245, 0.245] {
                line(x, -0.243, x, 0.069, 0.103);
                line(x - 0.118, -0.086, x + 0.118, -0.086, 0.103);
            }
            grin();
        }
        9 => {
            // Side glance
            for x in [-0.217, 0.217] {
                dot(x, -0.046, 0.187);
                p.circle_filled(at(x + 0.06, -0.026), 0.099 * r, fill);
            }
            if large {
                line(0., mouth(0.26), 0.112, mouth(0.23), 0.092);
            }
        }
        10 => {
            // Split fringe
            for x in [-0.24, 0.24] {
                eye(x);
            }
            if large {
                line(-0.031, -0.53, -0.15, -0.345, 0.102);
                line(0.158, -0.49, 0.077, -0.335, 0.102);
            }
            arc(0., mouth(0.146), 0.233, 0.164, 0.103);
        }
        11 => {
            // Laughing
            for x in [-0.24, 0.24] {
                dot(x, -0.118, 0.097);
            }
            let mut smile = vec![at(-0.213, mouth(0.078)), at(0.213, mouth(0.078))];
            for i in 1..12 {
                let (s, c) = (TAU * i as f32 / 24.).sin_cos();
                smile.push(at(0.213 * c, mouth(0.078) + 0.25 * s));
            }
            p.add(Shape::convex_polygon(smile, ink, egui::Stroke::NONE));
        }
        _ => {
            eye(-0.23);
            dot(0.225, -0.036, 0.102);
            line(0.132, -0.301, 0.292, -0.357, 0.103);
            grin();
        }
    }
}

pub(crate) fn interactive(
    p: &Painter,
    slot: Rect,
    seed: &str,
    n: usize,
    t: crate::design::Theme,
    response: &egui::Response,
) {
    let lift = crate::design::motion::Spring::FastSpatial.sample(
        &response.ctx,
        response.id.with(("portrait", seed, n)),
        response.hovered() || response.has_focus(),
        t.motion,
    );
    let rect = slot.shrink((1. - lift) * slot.width() * 0.046);
    draw(p, rect, seed, n, t, lift);
}

pub(crate) fn paint(p: &Painter, slot: Rect, seed: &str, n: usize, t: crate::design::Theme) {
    draw(p, slot, seed, n, t, 0.);
}

/// Pass the same parent session ID and zero-based spawn ordinal in every view.
fn draw(
    painter: &Painter,
    rect: Rect,
    seed: &str,
    ordinal: usize,
    t: crate::design::Theme,
    lift: f32,
) {
    let radius = rect.width().min(rect.height()) * 0.48;
    if radius < 2. || !painter.is_visible() {
        return;
    }
    let (shape, tone) = identity(seed, ordinal);
    let design = Portrait::new(seed, ordinal);
    let (fill, eyes) = if t.primary.r() == t.primary.g() && t.primary.g() == t.primary.b() {
        (t.primary, t.on_primary)
    } else {
        design.palette(tone, t.dark)
    };
    let angle = lift
        * if ordinal.is_multiple_of(2) {
            0.135
        } else {
            -0.135
        };
    let contour = design.contour(shape, angle);
    let center = rect.center();
    let feather = (1. / painter.pixels_per_point()).min(radius * 0.25);
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(1 + 2 * SAMPLES);
    mesh.reserve_triangles(3 * SAMPLES);
    mesh.colored_vertex(center, fill);
    for p in contour {
        let edge = center + p * radius;
        mesh.colored_vertex(edge - p.normalized() * feather, fill);
        mesh.colored_vertex(edge, Color32::TRANSPARENT);
    }
    for i in 0..SAMPLES as u32 {
        let a = 1 + 2 * i;
        let b = 1 + 2 * ((i + 1) % SAMPLES as u32);
        mesh.add_triangle(0, a, b);
        mesh.add_triangle(a, a + 1, b);
        mesh.add_triangle(b, a + 1, b + 1);
    }
    painter.add(mesh);
    let inset = contour
        .iter()
        .map(|v| v.length_sq())
        .fold(1_f32, f32::min)
        .sqrt();
    let scale = (inset / 0.61).clamp(0.78, 1.);
    face(
        painter,
        Rect::from_center_size(center, rect.size() * scale),
        &design,
        fill,
        eyes,
        angle + design.turn * 0.45,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn eyes_clear_the_mouth_at_card_and_gallery_sizes() {
        for n in 0..10_000 {
            let d = Portrait::new("Almanach", n);
            for r in [10., 13., 16., 32.] {
                let (bottom, top) = feature_bounds(&d, r);
                let space = (top - bottom + separation(&d, r)) * r;
                assert!(space >= 1.649, "pose {} at {r}: {space}", d.pose);
            }
        }
    }

    #[test]
    fn expressions_and_silhouettes_do_not_repeat_as_a_pair_in_a_large_team() {
        for seed in ["", "session-a", "projet-🦔"] {
            let mut ids = HashSet::new();
            for i in 0..156 {
                let pose = expression(seed, i);
                assert!(ids.insert((identity(seed, i).0 % FORMS, pose)));
                assert_ne!(pose, expression(seed, i + 1));
            }
        }
    }

    #[test]
    fn large_teams_keep_distinct_portraits_without_color() {
        let mut seen = HashSet::new();
        for n in (0..100_000).chain([usize::MAX - 1, usize::MAX]) {
            let face = Portrait::new("studio", n);
            let (shape, _) = identity("studio", n);
            let contour = face.contour(shape, 0.);
            // Positions quantized to a 32-point icon with subpixel edges.
            let edges: [(i8, i8); 18] = std::array::from_fn(|i| {
                let p = contour[4 * i];
                ((p.x * 64.).round() as i8, (p.y * 64.).round() as i8)
            });
            assert!(
                seen.insert((edges, face.pose, face.flip > 0., face.freckles)),
                "collision at {n}"
            );
        }
    }

    // Sample the outline at the smallest supported size, without its color.
    fn silhouette(shape: usize) -> [u16; 16] {
        let points = outline(shape);
        std::array::from_fn(|row| {
            let y = (row as f32 - 7.5) / (16. * 0.48);
            let mut bits = 0;
            let mut a = points[SAMPLES - 1];
            for &b in points {
                if (a.y > y) != (b.y > y) {
                    let x = a.x + (b.x - a.x) * (y - a.y) / (b.y - a.y);
                    for column in 0..16 {
                        if column as f32 - 7.5 < x * 16. * 0.48 {
                            bits ^= 1 << column;
                        }
                    }
                }
                a = b;
            }
            bits
        })
    }

    #[test]
    fn distinct_small_silhouettes_and_tones_survive_reordering() {
        assert_eq!(identity("session-a", 0), (9, 3));
        assert_eq!(identity("session-a", 31), (28, 8));
        for seed in ["", "session-a", "projet-🦔"] {
            let mut shapes = HashSet::new();
            let mut light = HashSet::new();
            let mut dark = HashSet::new();
            for ordinal in (0..32).rev() {
                let (shape, tone) = identity(seed, ordinal);
                assert!(shapes.insert(silhouette(shape)));
                assert!(light.insert(colors(tone, false).0));
                assert!(dark.insert(colors(tone, true).0));
            }
            // 396 is the common period of 36 contours and 33 tones.
            for ordinal in 0..396 {
                let (a, b) = identity(seed, ordinal);
                let (c, d) = identity(seed, ordinal + 1);
                assert_ne!(a % FORMS, c % FORMS);
                assert_ne!(b / 3, d / 3);
            }
        }
    }

    #[test]
    fn painted_mesh_stays_inside_the_given_slot() {
        let ctx = egui::Context::default();
        let theme = crate::design::Theme::new(Color32::BLUE, false, false);
        let center = egui::pos2(50., 50.);
        for size in [vec2(16., 24.), vec2(48., 40.)] {
            let rect = Rect::from_center_size(center, size);
            let output = ctx.run(Default::default(), |ctx| {
                let painter = ctx.layer_painter(egui::LayerId::background());
                for ordinal in 0..FORMS * TILTS.len() {
                    paint(&painter, rect, "session-a", ordinal, theme);
                }
            });
            let mut count = 0;
            for entry in output.shapes {
                if let Shape::Mesh(mesh) = entry.shape {
                    assert!(mesh.is_valid());
                    assert!(mesh.vertices.iter().all(|v| rect.contains(v.pos)));
                    count += 1;
                }
            }
            assert_eq!(count, FORMS * TILTS.len());
        }
    }

    #[test]
    fn foregrounds_contrast_with_themes_and_eyes() {
        let luminance = |color| {
            let c = egui::Rgba::from(color);
            0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
        };
        for dark in [false, true] {
            for seed in [Color32::BLACK, Color32::BLUE, Color32::RED, Color32::WHITE] {
                let t = crate::design::Theme::new(seed, dark, false);
                for tone in 0..3 * TONES.len() {
                    let (fill, eyes) = colors(tone, dark);
                    for background in [t.surface, t.container, eyes] {
                        let (a, b) = (luminance(fill), luminance(background));
                        assert!((a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5);
                    }
                }
            }
        }
    }
}

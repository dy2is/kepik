//! Dusk over the lake. All coordinates refer to the 360 × 520 poster.
use crate::{
    design::{bold, hex, Theme},
    illustration,
};
use egui::*;

struct Poster {
    p: Painter,
    frame: Rect,
}

impl Poster {
    fn at(&self, x: f32, y: f32) -> Pos2 {
        self.frame.lerp_inside(vec2(x / 360., y / 520.))
    }

    fn polygon(&self, points: &[(f32, f32)], ink: Color32) {
        self.p.add(Shape::convex_polygon(
            points.iter().map(|&(x, y)| self.at(x, y)).collect(),
            ink,
            Stroke::NONE,
        ));
    }

    fn sky(&self) {
        let mut mesh = Mesh::default();
        for (i, (y, c)) in [
            (0., "#212040"),
            (83., "#433D78"),
            (144., "#955D95"),
            (201., "#F4897B"),
            (253., "#FFBD7C"),
            (353., "#DC7C85"),
        ]
        .into_iter()
        .enumerate()
        {
            mesh.colored_vertex(self.at(0., y), hex(c));
            mesh.colored_vertex(self.at(420., y), hex(c));
            if i > 0 {
                let n = 2 * i as u32;
                mesh.add_triangle(n - 2, n - 1, n);
                mesh.add_triangle(n - 1, n + 1, n);
            }
        }
        self.p.add(mesh);

        let unit = self.frame.width().min(self.frame.height()) / 360.;
        for (x, y, r) in [
            (38., 92., 1.),
            (73., 134., 1.4),
            (108., 82., 4.),
            (122., 112., 0.9),
            (148., 35., 1.4),
            (174., 68., 1.),
            (206., 46., 4.7),
            (245., 66., 1.1),
            (284., 31., 1.),
            (301., 99., 6.),
            (323., 55., 1.6),
            (351., 77., 0.9),
            (274., 132., 1.),
            (47., 154., 4.6),
            (180., 95., 1.3),
        ] {
            let cream = hex("#FFEECF");
            if r < 2. {
                self.p.circle_filled(self.at(x, y), r * unit, cream);
            } else {
                for (w, h) in [(0.23 * r, r), (r * 0.85, 0.23 * r)] {
                    self.polygon(&[(x - w, y), (x, y - h), (x + w, y), (x, y + h)], cream);
                }
            }
        }
        let moon = self.at(212., 169.);
        for (r, alpha) in [(76., 12), (64., 24), (53., 255)] {
            self.p.circle_filled(
                moon,
                r * unit,
                Color32::from_rgba_unmultiplied(255, 230, 167, alpha),
            );
        }
        for (x, y, w, h) in [
            (20., 177., 78., 3.),
            (69., 184., 109., 4.),
            (219., 197., 64., 3.),
            (261., 152., 65., 2.),
        ] {
            self.p.rect_filled(
                Rect::from_min_max(self.at(x, y), self.at(x + w, y + h)),
                4,
                hex("#FFB68D"),
            );
        }
    }

    // A strip avoids triangulating non-convex silhouettes as a single polygon.
    fn ridge(&self, points: &[(f32, f32)], bottom: f32, ink: Color32) {
        let mut mesh = Mesh::default();
        for &(x, y) in points {
            let n = mesh.vertices.len() as u32;
            mesh.colored_vertex(self.at(x, y), ink);
            mesh.colored_vertex(self.at(x, bottom), ink);
            if n > 0 {
                mesh.add_triangle(n - 2, n - 1, n);
                mesh.add_triangle(n - 1, n + 1, n);
            }
        }
        self.p.add(mesh);
    }

    fn fir(&self, x: f32, ground: f32, height: f32, ink: Color32) {
        let y = ground - height;
        self.polygon(
            &[
                (x, y),
                (x + 0.028 * height, ground),
                (x - 0.028 * height, ground),
            ],
            ink,
        );
        for i in 0..4 {
            let k = i as f32;
            let peak = y + height * 0.175 * k;
            let base = peak + height * (0.32 + k * 0.02);
            let half = height * (0.088 + 0.035 * k);
            self.polygon(&[(x, peak), (x + half, base), (x - half, base)], ink);
        }
    }

    fn valley(&self) {
        self.ridge(
            &[
                (0., 182.),
                (47., 204.),
                (79., 189.),
                (135., 222.),
                (171., 208.),
                (202., 228.),
                (232., 212.),
                (242., 213.),
                (279., 180.),
                (360., 220.),
            ],
            289.,
            hex("#B46685"),
        );
        self.polygon(&[(279., 180.), (247., 226.), (216., 227.)], hex("#CD7481"));
        self.ridge(
            &[
                (0., 219.),
                (36., 231.),
                (108., 198.),
                (190., 249.),
                (222., 256.),
                (305., 214.),
                (360., 190.),
            ],
            288.,
            hex("#784E7F"),
        );
        self.polygon(&[(108., 198.), (190., 249.), (131., 233.)], hex("#93547F"));
        let far = hex("#4A416D");
        self.ridge(
            &[(0., 186.), (140., 254.), (231., 280.), (360., 221.)],
            288.,
            far,
        );
        for i in 0..73 {
            let x = 5. * i as f32;
            let y = (258. + (x - 140.) * 0.29).min(284. - (x - 231.) * 0.46);
            self.fir(x, y, 10. + (i * 37 % 13) as f32, far);
        }
        for (x, y, w) in [
            (148., 288., 112.),
            (185., 294., 49.),
            (161., 300., 86.),
            (203., 306., 59.),
            (177., 313., 40.),
        ] {
            self.p.line_segment(
                [self.at(x, y), self.at(x + w, y)],
                Stroke::new(2.0f32, hex("#FFD495")),
            );
        }
        let near = hex("#302D53");
        self.ridge(
            &[
                (0., 243.),
                (80., 275.),
                (183., 310.),
                (266., 308.),
                (360., 261.),
            ],
            404.,
            near,
        );
        for (x, base, h) in [
            (0., 276., 164.),
            (30., 287., 106.),
            (60., 288., 86.),
            (87., 294., 52.),
            (100., 291., 32.),
            (119., 302., 42.),
            (140., 304., 25.),
            (279., 315., 34.),
            (299., 302., 63.),
            (326., 291., 93.),
            (359., 295., 167.),
        ] {
            self.fir(x, base, h, near);
        }
        let pine = hex("#19223F");
        self.ridge(
            &[(0., 307.), (116., 350.), (266., 356.), (360., 290.)],
            520.,
            pine,
        );
        for (x, base, h) in [
            (-7., 339., 177.),
            (45., 367., 145.),
            (70., 354., 83.),
            (309., 362., 121.),
            (357., 353., 180.),
        ] {
            self.fir(x, base, h, pine);
        }
    }

    fn meadow(&self) {
        let moss = hex("#376164");
        let fern = hex("#508170");
        let mint = hex("#83BC87");
        self.ridge(
            &[(0., 425.), (92., 403.), (224., 396.), (360., 423.)],
            520.,
            moss,
        );
        self.ridge(
            &[
                (0., 443.),
                (65., 421.),
                (147., 410.),
                (249., 412.),
                (360., 447.),
            ],
            520.,
            fern,
        );
        self.p.add(Shape::ellipse_filled(
            self.at(178., 422.),
            vec2(self.frame.width() * 0.26, 6.),
            hex("#305058"),
        ));
        for (x, y, flip) in [(75., 425., -1.), (278., 428., 1.)] {
            for (dx, h, w, ink) in [
                (-9., 50., 9., mint),
                (8., 74., 12., fern),
                (41., 65., 12., moss),
                (44., 37., 10., mint),
            ] {
                let v = self.at(x + dx * flip, y - h) - self.at(x, y);
                let mut leaf = Vec::new();
                for i in 0..24 {
                    let a = std::f32::consts::TAU * i as f32 / 24.;
                    leaf.push(
                        self.at(x, y)
                            + v * (0.5 + 0.5 * a.cos())
                            + v.normalized().rot90() * w * a.sin(),
                    );
                }
                self.p.add(Shape::convex_polygon(leaf, ink, Stroke::NONE));
                self.p.line_segment(
                    [self.at(x, y), self.at(x, y) + v * 0.83],
                    Stroke::new(1.7f32, hex("#24484F")),
                );
            }
        }
        let shadow = hex("#142C3B");
        self.ridge(
            &[
                (0., 400.),
                (56., 419.),
                (161., 458.),
                (230., 468.),
                (329., 453.),
                (360., 422.),
            ],
            520.,
            hex("#215056"),
        );
        self.ridge(
            &[
                (0., 427.),
                (106., 447.),
                (209., 490.),
                (293., 437.),
                (360., 413.),
                (420., 405.),
            ],
            520.,
            shadow,
        );
        for (x, y, h, dir) in [
            (19., 463., 73., 1.),
            (96., 488., 43., -1.),
            (145., 515., 36., 1.),
            (267., 498., 44., -1.),
            (325., 481., 88., -1.),
        ] {
            for dx in [-0.65, -0.23, 0.12, 0.54] {
                self.polygon(
                    &[
                        (x - 9., y),
                        (x + dx * h * dir, y - (1. - dx * dx) * h),
                        (x + 8., y),
                    ],
                    shadow,
                );
            }
        }
        for (x, y, r) in [
            (41., 416., 4.),
            (55., 433., 3.),
            (89., 437., 3.),
            (113., 452., 5.),
            (318., 420., 4.),
            (300., 427., 3.),
            (284., 443., 5.),
        ] {
            self.p.line_segment(
                [self.at(x, y), self.at(x + 4., y + 17.)],
                Stroke::new(2.0f32, mint),
            );
            self.p.circle_filled(self.at(x, y), r, hex("#FFAA58"));
        }
    }
}

pub(super) fn paint(ui: &mut Ui, frame: Rect, t: Theme) {
    let poster = Poster {
        p: ui.painter_at(frame.expand2(vec2(60., 0.))),
        frame,
    };
    poster.sky();
    poster.valley();
    poster.meadow();
    poster.p.text(
        poster.at(30., 39.),
        Align2::LEFT_CENTER,
        "Kepik",
        bold(29.),
        hex("#FFF6EB"),
    );
    let scale = (frame.width() / 360.).min(frame.height() / 520.);
    let size = 1.38 * scale;
    let feet = poster.at(178., 422.);
    illustration::mascot(ui, feet - vec2(0., 44. * size), size, t, true, false);
    for (x, y, r) in [
        (54., 310., 2.),
        (95., 284., 1.4),
        (265., 336., 2.8),
        (293., 353., 1.6),
        (236., 435., 2.),
        (137., 458., 1.5),
    ] {
        let light = poster.at(x, y);
        poster.p.circle_filled(
            light,
            r * 3.5,
            Color32::from_rgba_unmultiplied(255, 215, 100, 23),
        );
        poster.p.circle_filled(light, r, hex("#FFE58C"));
    }
}

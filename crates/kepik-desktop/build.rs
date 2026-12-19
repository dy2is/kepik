//! Rasterize the geometric `K` monogram at build time for the native window and executable.
use std::{env, fs, path::PathBuf};

const ICON_SIZES: [usize; 4] = [16, 32, 48, 256];

const BG_FILL: [u8; 3] = [0x13, 0x11, 0x1C];
const BG_STROKE: [u8; 3] = [0x2D, 0x27, 0x42];
const SPINE_COLOR: [u8; 3] = [0xE9, 0xD5, 0xFF];
const CHEVRON_TOP: [u8; 3] = [0xE9, 0xD5, 0xFF];
const CHEVRON_MID: [u8; 3] = [0xA8, 0x55, 0xF7];
const CHEVRON_BOT: [u8; 3] = [0x7C, 0x3A, 0xED];

#[derive(Clone, Copy)]
struct Vec2 {
    x: f32,
    y: f32,
}

impl Vec2 {
    const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

struct ChevronMeta {
    min_x: f32,
    max_x: f32,
    min_y: f32,
    max_y: f32,
}

fn srgb_f32_to_linear(s: f32) -> f32 {
    let s = s.clamp(0.0, 1.0);
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

fn srgb_to_linear(c: u8) -> f32 {
    srgb_f32_to_linear(c as f32 / 255.0)
}

fn linear_to_srgb(l: f32) -> u8 {
    let l = l.clamp(0.0, 1.0);
    let s = if l <= 0.003_130_8 {
        l * 12.92
    } else {
        1.055 * l.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

fn rgb_to_linear(rgb: [u8; 3]) -> [f32; 3] {
    [
        srgb_to_linear(rgb[0]),
        srgb_to_linear(rgb[1]),
        srgb_to_linear(rgb[2]),
    ]
}

fn lerp_srgb_to_linear(a: [u8; 3], b: [u8; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    let mix = |ca: u8, cb: u8| -> f32 {
        let sa = ca as f32 / 255.0;
        let sb = cb as f32 / 255.0;
        srgb_f32_to_linear(sa + (sb - sa) * t)
    };
    [mix(a[0], b[0]), mix(a[1], b[1]), mix(a[2], b[2])]
}

fn chevron_gradient(y: f32, y_min: f32, y_max: f32) -> [f32; 3] {
    let t = ((y - y_min) / (y_max - y_min)).clamp(0.0, 1.0);
    if t <= 0.5 {
        lerp_srgb_to_linear(CHEVRON_TOP, CHEVRON_MID, t * 2.0)
    } else {
        lerp_srgb_to_linear(CHEVRON_MID, CHEVRON_BOT, (t - 0.5) * 2.0)
    }
}

fn push_cubic(pts: &mut Vec<Vec2>, p0: Vec2, p1: Vec2, p2: Vec2, p3: Vec2, steps: usize) {
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        let u = 1.0 - t;
        let uu = u * u;
        let tt = t * t;
        let x = u * uu * p0.x + 3.0 * uu * t * p1.x + 3.0 * u * tt * p2.x + tt * t * p3.x;
        let y = u * uu * p0.y + 3.0 * uu * t * p1.y + 3.0 * u * tt * p2.y + tt * t * p3.y;
        pts.push(Vec2::new(x, y));
    }
}

/// Exact contour of the K-chevron path from `docs/assets/kepik-mark.svg`.
fn build_chevron_polygon() -> (Vec<Vec2>, ChevronMeta) {
    let mut pts = Vec::with_capacity(104);
    pts.push(Vec2::new(56.0, 64.0));
    pts.push(Vec2::new(88.0, 30.0));
    push_cubic(
        &mut pts,
        Vec2::new(88.0, 30.0),
        Vec2::new(91.0, 27.0),
        Vec2::new(97.0, 29.0),
        Vec2::new(97.0, 34.0),
        24,
    );
    pts.push(Vec2::new(97.0, 42.0));
    push_cubic(
        &mut pts,
        Vec2::new(97.0, 42.0),
        Vec2::new(97.0, 45.0),
        Vec2::new(95.0, 47.0),
        Vec2::new(93.0, 49.0),
        24,
    );
    pts.push(Vec2::new(74.0, 64.0));
    pts.push(Vec2::new(93.0, 79.0));
    push_cubic(
        &mut pts,
        Vec2::new(93.0, 79.0),
        Vec2::new(95.0, 81.0),
        Vec2::new(97.0, 83.0),
        Vec2::new(97.0, 86.0),
        24,
    );
    pts.push(Vec2::new(97.0, 94.0));
    push_cubic(
        &mut pts,
        Vec2::new(97.0, 94.0),
        Vec2::new(97.0, 99.0),
        Vec2::new(91.0, 101.0),
        Vec2::new(88.0, 98.0),
        24,
    );
    let mut meta = ChevronMeta {
        min_x: f32::INFINITY,
        max_x: f32::NEG_INFINITY,
        min_y: f32::INFINITY,
        max_y: f32::NEG_INFINITY,
    };
    for &p in &pts {
        meta.min_x = meta.min_x.min(p.x);
        meta.max_x = meta.max_x.max(p.x);
        meta.min_y = meta.min_y.min(p.y);
        meta.max_y = meta.max_y.max(p.y);
    }
    (pts, meta)
}

fn sd_rounded_rect(x: f32, y: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let dx = (x - cx).abs() - (hw - r);
    let dy = (y - cy).abs() - (hh - r);
    dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r
}

fn sd_spine(x: f32, y: f32) -> f32 {
    let cy = y.clamp(35.0, 93.0);
    (x - 43.0).hypot(y - cy) - 7.0
}

fn sd_polygon(x: f32, y: f32, poly: &[Vec2]) -> f32 {
    let mut d2 = f32::INFINITY;
    let mut inside = false;
    let mut prev = poly[poly.len() - 1];
    for &curr in poly {
        let ex = curr.x - prev.x;
        let ey = curr.y - prev.y;
        let wx = x - prev.x;
        let wy = y - prev.y;
        let denom = ex * ex + ey * ey;
        let t = if denom > 0.0 {
            ((wx * ex + wy * ey) / denom).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let dx = wx - ex * t;
        let dy = wy - ey * t;
        d2 = d2.min(dx * dx + dy * dy);
        if ((prev.y > y) != (curr.y > y))
            && (x < (curr.x - prev.x) * (y - prev.y) / (curr.y - prev.y) + prev.x)
        {
            inside = !inside;
        }
        prev = curr;
    }
    let d = d2.sqrt();
    if inside {
        -d
    } else {
        d
    }
}

fn blend_over(dst: [f32; 4], src_rgb: [f32; 3], cov: f32) -> [f32; 4] {
    let inv = 1.0 - cov;
    [
        src_rgb[0] * cov + dst[0] * inv,
        src_rgb[1] * cov + dst[1] * inv,
        src_rgb[2] * cov + dst[2] * inv,
        cov + dst[3] * inv,
    ]
}

fn render_mark(size: usize, chevron: &[Vec2], meta: &ChevronMeta) -> Vec<u8> {
    let bg_fill = rgb_to_linear(BG_FILL);
    let bg_stroke = rgb_to_linear(BG_STROKE);
    let spine_lin = rgb_to_linear(SPINE_COLOR);
    let px_unit = 128.0 / size as f32;
    let aa = px_unit * 0.25;
    let mut rgba = Vec::with_capacity(size * size * 4);

    for py in 0..size {
        let cy = (py as f32 + 0.5) * px_unit;
        for px in 0..size {
            let cx = (px as f32 + 0.5) * px_unit;
            if sd_rounded_rect(cx, cy, 64.0, 64.0, 60.0, 60.0, 28.0) > 1.0 + px_unit {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }
            let chev_uniform = if cx < meta.min_x - px_unit
                || cx > meta.max_x + px_unit
                || cy < meta.min_y - px_unit
                || cy > meta.max_y + px_unit
            {
                Some(0.0)
            } else {
                let dc = sd_polygon(cx, cy, chevron);
                if dc > px_unit {
                    Some(0.0)
                } else if dc < -px_unit {
                    Some(1.0)
                } else {
                    None
                }
            };

            let mut acc = [0.0_f32; 4];
            for sy in 0..4 {
                let y = (py as f32 + (sy as f32 + 0.5) * 0.25) * px_unit;
                let chev_rgb = chevron_gradient(y, meta.min_y, meta.max_y);
                for sx in 0..4 {
                    let x = (px as f32 + (sx as f32 + 0.5) * 0.25) * px_unit;
                    let d_rect = sd_rounded_rect(x, y, 64.0, 64.0, 60.0, 60.0, 28.0);
                    let cov_outer = (0.5 - (d_rect - 1.0) / aa).clamp(0.0, 1.0);
                    let cov_inner = (0.5 - (d_rect + 1.0) / aa).clamp(0.0, 1.0);
                    let cov_stroke = (cov_outer - cov_inner).max(0.0);

                    let mut sample = [
                        bg_fill[0] * cov_inner + bg_stroke[0] * cov_stroke,
                        bg_fill[1] * cov_inner + bg_stroke[1] * cov_stroke,
                        bg_fill[2] * cov_inner + bg_stroke[2] * cov_stroke,
                        cov_outer,
                    ];

                    let cov_spine = (0.5 - sd_spine(x, y) / aa).clamp(0.0, 1.0);
                    if cov_spine > 0.0 {
                        sample = blend_over(sample, spine_lin, cov_spine);
                    }

                    let cov_chev = match chev_uniform {
                        Some(v) => v,
                        None => (0.5 - sd_polygon(x, y, chevron) / aa).clamp(0.0, 1.0),
                    };
                    if cov_chev > 0.0 {
                        sample = blend_over(sample, chev_rgb, cov_chev);
                    }

                    acc[0] += sample[0];
                    acc[1] += sample[1];
                    acc[2] += sample[2];
                    acc[3] += sample[3];
                }
            }

            let a = acc[3] / 16.0;
            if a <= 1e-6 {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                let inv_a = 1.0 / acc[3];
                rgba.extend_from_slice(&[
                    linear_to_srgb(acc[0] * inv_a),
                    linear_to_srgb(acc[1] * inv_a),
                    linear_to_srgb(acc[2] * inv_a),
                    (a * 255.0).round().clamp(0.0, 255.0) as u8,
                ]);
            }
        }
    }
    rgba
}

fn encode_ico(images: &[(usize, Vec<u8>)]) -> Vec<u8> {
    let count = images.len();
    let mut ico = Vec::new();
    // ICONDIR header: reserved=0, type=1 (ICO), count=4.
    ico.extend_from_slice(&0u16.to_le_bytes());
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&(count as u16).to_le_bytes());

    let mut offset = 6 + count * 16;
    for (size, _) in images {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        let xor_bytes = size * size * 4;
        let and_bytes = size.div_ceil(32) * 4 * size;
        let image_bytes = 40 + xor_bytes + and_bytes;
        ico.push(dim);
        ico.push(dim);
        ico.push(0);
        ico.push(0);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(image_bytes as u32).to_le_bytes());
        ico.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += image_bytes;
    }

    for (size, rgba) in images {
        let size = *size;
        let xor_bytes = size * size * 4;
        let and_row_bytes = size.div_ceil(32) * 4;
        // BITMAPINFOHEADER (40 bytes): biHeight = XOR + AND = 2 * size.
        for field in [
            40u32,
            size as u32,
            (size * 2) as u32,
            0x0020_0001,
            0,
            xor_bytes as u32,
            0,
            0,
            0,
            0,
        ] {
            ico.extend_from_slice(&field.to_le_bytes());
        }
        // Bottom-up 32-bpp BGRA XOR mask.
        for py in (0..size).rev() {
            let row = &rgba[py * size * 4..(py + 1) * size * 4];
            for px in row.as_chunks::<4>().0 {
                ico.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
            }
        }
        // Bottom-up 1-bpp AND mask padded to 4-byte rows.
        for py in (0..size).rev() {
            let row = &rgba[py * size * 4..(py + 1) * size * 4];
            let mut and_row = vec![0u8; and_row_bytes];
            for (px, pixel) in row.as_chunks::<4>().0.iter().enumerate() {
                if pixel[3] == 0 {
                    and_row[px / 8] |= 0x80 >> (px % 8);
                }
            }
            ico.extend_from_slice(&and_row);
        }
    }
    ico
}

pub fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let (chevron, meta) = build_chevron_polygon();
    let rgba_128 = render_mark(128, &chevron, &meta);
    fs::write(out.join("mark.rgba"), &rgba_128).unwrap();

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let images: Vec<(usize, Vec<u8>)> = ICON_SIZES
        .iter()
        .map(|&size| (size, render_mark(size, &chevron, &meta)))
        .collect();
    let ico = encode_ico(&images);
    let path = out.join("kepik.ico");
    fs::write(&path, ico).unwrap();

    let mut res = winresource::WindowsResource::new();
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") && !cfg!(windows) {
        res.set_windres_path("x86_64-w64-mingw32-windres")
            .set_ar_path("x86_64-w64-mingw32-ar");
    }
    res.set_icon(path.to_str().unwrap())
        .set("ProductName", "Kepik")
        .set("ProductVersion", env!("CARGO_PKG_VERSION"))
        .set(
            "FileDescription",
            if env!("CARGO_PKG_NAME") == "kepik-setup" {
                "Kepik Setup"
            } else {
                "Kepik Desktop"
            },
        )
        .compile()
        .unwrap();
}

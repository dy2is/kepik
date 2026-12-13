//! Rasterize the small quill mark at build time for the native window and executable.
use std::{env, fs, path::PathBuf};

fn pixel(x: f32, y: f32) -> [u8; 4] {
    let circle = |cx: f32, cy: f32, r: f32| (x - cx).hypot(y - cy) < r;
    let dx = x - 0.47;
    let dy = y - 0.55;
    let r = dx.hypot(dy);
    let angle = dy.atan2(dx);
    let quill = 0.36 + 0.07 * (angle * 10.0).cos();
    if circle(0.843, 0.598, 0.057) || circle(0.632, 0.518, 0.033) {
        [49, 33, 26, 255]
    } else if circle(0.56, 0.592, 0.175) || circle(0.705, 0.645, 0.12) {
        [255, 234, 203, 255]
    } else if r < quill && y < 0.756 || circle(0.43, 0.53, 0.32) {
        [226, 76, 15, 255]
    } else if circle(0.50, 0.5, 0.495) {
        [255, 211, 173, 255]
    } else {
        [0, 0, 0, 0]
    }
}
pub fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let rgba: Vec<u8> = (0..128 * 128)
        .flat_map(|i| pixel((i % 128) as f32 / 128., (i / 128) as f32 / 128.))
        .collect();
    fs::write(out.join("mark.rgba"), &rgba).unwrap();
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut ico = vec![0, 0, 1, 0, 1, 0, 128, 128, 0, 0, 1, 0, 32, 0];
    for n in [
        40_u32 + 65536 + 2048,
        22,
        40,
        128,
        256,
        0x00200001,
        0,
        65536,
        0,
        0,
        0,
        0,
    ] {
        ico.extend(n.to_le_bytes());
    }
    for row in rgba.as_chunks::<512>().0.iter().rev() {
        for c in row.as_chunks::<4>().0 {
            ico.extend([c[2], c[1], c[0], c[3]]);
        }
    }
    ico.resize(ico.len() + 2048, 0);
    let path = out.join("kepik.ico");
    fs::write(&path, ico).unwrap();
    let mut res = winresource::WindowsResource::new();
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") && !cfg!(windows) {
        res.set_windres_path("x86_64-w64-mingw32-windres")
            .set_ar_path("x86_64-w64-mingw32-ar");
    }
    res.set_icon(path.to_str().unwrap())
        .set("ProductName", "Kepik")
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

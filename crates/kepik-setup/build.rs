use sha2::{Digest, Sha256};
use std::{env, fs, io::Write, path::PathBuf};
#[path = "../kepik-desktop/build.rs"]
mod mark;
include!("src/files.rs");

fn main() {
    mark::main();
    println!("cargo:rerun-if-changed=../kepik-desktop/build.rs");
    println!("cargo:rerun-if-changed=src/files.rs");
    println!("cargo:rerun-if-env-changed=KEPIK_SETUP_SOURCE");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    println!("cargo:rerun-if-env-changed=KEPIK_PREVIEW_BUILD");
    let preview = env::var("KEPIK_PREVIEW_BUILD").ok();
    if let Some(number) = &preview {
        assert!(number
            .parse::<u64>()
            .is_ok_and(|n| n > 0 && n.to_string() == *number));
        assert!(env::var_os("KEPIK_RELEASE_CERT_SHA256").is_none());
        assert!(
            env::var_os("KEPIK_SETUP_SOURCE").is_some(),
            "Preview setup needs a complete payload"
        );
    }
    let mut embedded = String::new();
    let mut list = String::new();
    if let Some(dir) = env::var_os("KEPIK_SETUP_SOURCE") {
        for name in NAMES {
            let path = PathBuf::from(&dir).join(name);
            println!("cargo:rerun-if-changed={}", path.display());
            let bytes = fs::read(path).expect("setup input missing");
            if preview.is_some() {
                let input = out.join(format!("{name}.zlib"));
                let mut encoder = flate2::write::ZlibEncoder::new(
                    fs::File::create(&input).expect("create preview payload"),
                    flate2::Compression::default(),
                );
                encoder.write_all(&bytes).expect("compress preview payload");
                encoder.finish().expect("finish preview payload");
                embedded.push_str(&format!(
                    "include_bytes!({:?}),",
                    input.to_str().expect("UTF-8 build path")
                ));
            }
            assert!(bytes.starts_with(b"MZ"), "expected a Windows executable");
            list.push_str(&format!(
                "({}, \"{:x}\"),",
                bytes.len(),
                Sha256::digest(&bytes)
            ));
        }
    }
    fs::write(
        out.join("package.rs"),
        format!("pub const PACKAGE: &[(u64,&str)] = &[{list}]; pub static EMBEDDED: &[&[u8]] = &[{embedded}];"),
    )
    .unwrap();
}

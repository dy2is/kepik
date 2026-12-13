use sha2::{Digest, Sha256};
use std::{env, fs, path::PathBuf};
#[path = "../kepik-desktop/build.rs"]
mod mark;
include!("src/files.rs");

fn main() {
    mark::main();
    println!("cargo:rerun-if-changed=../kepik-desktop/build.rs");
    println!("cargo:rerun-if-changed=src/files.rs");
    println!("cargo:rerun-if-env-changed=KEPIK_SETUP_SOURCE");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let mut list = String::new();
    if let Some(dir) = env::var_os("KEPIK_SETUP_SOURCE") {
        for name in NAMES {
            let path = PathBuf::from(&dir).join(name);
            println!("cargo:rerun-if-changed={}", path.display());
            let bytes = fs::read(path).expect("setup input missing");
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
        format!("pub const PACKAGE: &[(u64,&str)] = &[{list}];"),
    )
    .unwrap();
}

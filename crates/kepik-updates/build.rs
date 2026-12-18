fn main() {
    println!("cargo:rerun-if-env-changed=KEPIK_PREVIEW_BUILD");
    let mut version = std::env::var("CARGO_PKG_VERSION").unwrap();
    if let Ok(number) = std::env::var("KEPIK_PREVIEW_BUILD") {
        assert!(number
            .parse::<u64>()
            .is_ok_and(|n| n > 0 && n.to_string() == number));
        version.push_str(&format!("+preview.{number}"));
    }
    println!("cargo:rustc-env=KEPIK_DISPLAY_VERSION={version}");
}

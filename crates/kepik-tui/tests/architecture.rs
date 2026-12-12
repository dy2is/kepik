use std::fs;
use std::path::Path;

fn source_files(root: &Path) -> Vec<String> {
    // Recursive walk: every .rs file under src/ (including subdirectories)
    // must satisfy the daemon-only ownership rules.
    let mut sources = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
                sources.push(fs::read_to_string(&path).unwrap());
            }
        }
    }
    sources
}

#[test]
fn tui_has_no_direct_engine_provider_or_local_journal_ownership() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let source = source_files(&root).join("\n");
    for forbidden in [
        "kepik_core",
        "ProviderClient",
        "Engine",
        "events.jsonl",
        "~/.kern/sessions",
        "~/.kepik/sessions",
        "read session journal",
    ] {
        assert!(
            !source.contains(forbidden),
            "TUI source must remain daemon-only; found forbidden reference {forbidden:?}"
        );
    }
}

#[test]
fn tui_manifest_has_no_core_dependency() {
    let manifest =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")).unwrap();
    assert!(!manifest.lines().any(|line| {
        let line = line.trim();
        line.starts_with("kepik-core") || line.starts_with("kepik-provider")
    }));
    // The actual daemon fixture must remain test-only, never a production
    // dependency of the daemon-client-only TUI.
    let production = manifest
        .split("[target.'cfg(unix)'.dev-dependencies]")
        .next()
        .unwrap();
    assert!(!production
        .lines()
        .any(|line| line.trim().starts_with("kepik-daemon")));
}

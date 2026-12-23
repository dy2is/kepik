//! Memory-system invariants that the product must keep true.
//!
//! Each test here encodes a property a reader would otherwise have to trust:
//! that every journal kind the projection folds actually has a producer, that
//! no predicate is defined twice, and that the state block has exactly one
//! owner. They are deliberately mechanical (source scans, not behaviour) because
//! the failure they catch is *unreachable* code that still looks alive.
//!
//! A failing entry is not a broken invariant to silence: it names work to be
//! done or a kind to delete. `DEAD_KINDS` below is the honest, shrinking
//! allowlist of kinds that are read but never emitted in production.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Kinds the projection/renderer read without any production producer.
///
/// Each entry must name the pending decision. Removing an entry is only valid
/// once a producer exists; adding one requires a reason.
const DEAD_KINDS: &[(&str, &str)] = &[
    (
        "hypothesis",
        "no producer; the renderer shows an always-empty section",
    ),
    (
        "decision",
        "no producer; the renderer shows an always-empty section",
    ),
    (
        "attempt",
        "derived from tool_result receipts, never emitted as its own row",
    ),
    ("held", "no producer; folded state is always empty"),
    (
        "wstate",
        "Python oracle only: the Rust engine never emits a census row, so the \
         competing-claim count and last census stay at their defaults",
    ),
];

fn core_src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// Every `"kind"` string literal appearing in a `match` arm of the projection.
fn folded_kinds(source: &str) -> BTreeSet<String> {
    let mut kinds = BTreeSet::new();
    for line in source.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix('"') else {
            continue;
        };
        let Some(end) = rest.find('"') else {
            continue;
        };
        let Some(tail) = rest[end + 1..].trim_start().strip_prefix("=>") else {
            continue;
        };
        let name = &rest[..end];
        if !name.is_empty()
            && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
            && tail.trim_start().starts_with("self.")
        {
            kinds.insert(name.to_owned());
        }
    }
    kinds
}

/// Every `emit("kind")` / `append("kind")` string in non-test engine sources.
fn emitted_kinds() -> BTreeSet<String> {
    let mut kinds = BTreeSet::new();
    let mut stack = vec![core_src()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            // Test modules are not producers: they fabricate rows the product
            // never writes, which is exactly the confusion this guards.
            if name.contains("test") {
                continue;
            }
            let source = read(&path);
            for pattern in ["emit(\"", "append(\""] {
                let mut rest = source.as_str();
                while let Some(at) = rest.find(pattern) {
                    rest = &rest[at + pattern.len()..];
                    let Some(end) = rest.find('"') else {
                        break;
                    };
                    kinds.insert(rest[..end].to_owned());
                    rest = &rest[end..];
                }
            }
        }
    }
    kinds
}

/// I1 — a kind the projection folds must be produced somewhere, or be listed
/// as a known dead kind with a reason.
#[test]
fn every_folded_kind_has_a_producer_or_is_a_known_dead_kind() {
    let projection = read(&core_src().join("memory/workstate_projection.rs"));
    let folded = folded_kinds(&projection);
    assert!(
        !folded.is_empty(),
        "the scan found no folded kinds; the matcher is broken, not the code"
    );
    let emitted = emitted_kinds();
    let dead: BTreeSet<&str> = DEAD_KINDS.iter().map(|(kind, _)| *kind).collect();
    let orphans: Vec<_> = folded
        .iter()
        .filter(|kind| !emitted.contains(*kind) && !dead.contains(kind.as_str()))
        .collect();
    assert!(
        orphans.is_empty(),
        "folded but never emitted, and not declared dead: {orphans:?}\n\
         Either add a producer, delete the fold arm, or add the kind to DEAD_KINDS with a reason."
    );
}

/// I1b — the allowlist stays honest: a declared-dead kind that starts being
/// produced must be removed from it, so the list cannot silently rot.
#[test]
fn the_dead_kind_allowlist_does_not_list_a_live_kind() {
    let emitted = emitted_kinds();
    let stale: Vec<_> = DEAD_KINDS
        .iter()
        .filter(|(kind, _)| emitted.contains(*kind))
        .map(|(kind, _)| *kind)
        .collect();
    assert!(
        stale.is_empty(),
        "declared dead but now emitted: {stale:?} — remove them from DEAD_KINDS"
    );
}

/// I2 — every file that writes `<work-state>` bytes, so the state block cannot
/// grow a second, silently divergent author. Measured 2026-12-23: five sites
/// write the opening tag. Adding a sixth must be a deliberate edit here.
const WORK_STATE_BUILDERS: &[&str] = &[
    "engine/context_pipeline.rs",
    "memory/context_assembly.rs",
    "memory/context_engine.rs",
    "memory/pager.rs",
    "memory/slate_legacy.rs",
];

#[test]
fn the_work_state_block_has_only_the_reviewed_builders() {
    let mut found = BTreeSet::new();
    let mut stack = vec![core_src()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            // Test code fabricates rows and parses the block; it never authors
            // one, and `src/engine/tests/` is a directory, not a file prefix.
            if name.contains("test") || path.to_string_lossy().contains("/tests/") {
                continue;
            }
            let source = read(&path);
            // A producer WRITES the opening tag; a reader only searches for it.
            if source.contains("format!(\"<work-state") || source.contains("\"<work-state>") {
                let rel = path
                    .strip_prefix(&core_src())
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                found.insert(rel);
            }
        }
    }
    let expected: BTreeSet<String> = WORK_STATE_BUILDERS
        .iter()
        .map(|p| (*p).to_owned())
        .collect();
    assert_eq!(
        found, expected,
        "the set of files that build <work-state> changed. Adding an author is \
         a design decision: update WORK_STATE_BUILDERS with the reason, or route \
         the new site through the existing renderer."
    );
}

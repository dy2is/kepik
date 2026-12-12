//! The fixture hygiene scanner's public contract, fixed before the port.
//!
//! `fixture_package` consumes the scanner, exactly as the Python package builder
//! imported `fixture_scan`. Pinning the shape here first means the two ports are
//! written against one interface instead of two invented ones.
//!
//! Field names and string values are the on-disk `kepik.fixture-scan/2` document
//! and must not drift: existing reports and reviewers' digests depend on them.

use serde_json::Value;
use std::path::{Path, PathBuf};

/// Why an inventoried entry was not inspected as text.
///
/// Every variant is *visible*: an entry the scanner could not read is recorded,
/// never silently dropped, because a partially uninspectable root must not be
/// able to read as a clean scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    Symlink,
    NotRegular,
    NotUtf8Text,
    NulBytes,
    UnreadableFile,
    UnreadableDirectory,
}

impl SkipReason {
    /// The exact `skipped` string in the report document.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Symlink => "symlink",
            Self::NotRegular => "not_regular",
            Self::NotUtf8Text => "not_utf8_text",
            Self::NulBytes => "nul_bytes",
            Self::UnreadableFile => "unreadable_file",
            Self::UnreadableDirectory => "unreadable_directory",
        }
    }

    /// Unreadable paths fail coverage; other skips are honest inventory.
    pub fn fails_coverage(self) -> bool {
        matches!(self, Self::UnreadableFile | Self::UnreadableDirectory)
    }
}

/// One inventoried entry, relative to its root, slash-separated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanEntry {
    pub path: String,
    /// sha256 of exact on-disk bytes; `None` for anything not read.
    pub sha256: Option<String>,
    pub skipped: Option<SkipReason>,
}

impl ScanEntry {
    /// An entry counts toward inspectable-text coverage only when it was read
    /// as UTF-8 text without NUL bytes.
    pub fn is_inspectable_text(&self) -> bool {
        self.skipped.is_none()
    }
}

/// One rule hit. The matched text is deliberately absent: a leak is identified
/// by rule, position and digest, never re-printed into a report or a log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// Present only for findings that came from a scanned tree.
    pub path: Option<String>,
    pub line: usize,
    pub rule: String,
    pub match_sha256: String,
}

/// Per-root coverage accounting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootReport {
    pub root: String,
    pub files_scanned: usize,
    pub text_files_scanned: usize,
    pub skipped_files: usize,
    pub skipped_symlinks: usize,
    pub skipped_non_regular: usize,
    pub unreadable_paths: usize,
    pub findings: usize,
    pub coverage: bool,
}

/// The whole scan document, schema `kepik.fixture-scan/2`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanReport {
    pub roots: Vec<String>,
    pub root_reports: Vec<RootReport>,
    pub files: Vec<ScanEntry>,
    pub findings: Vec<Finding>,
    pub coverage: bool,
    pub passed: bool,
    /// Rendered as the on-disk document, including the fixed `limitations` list.
    pub document: Value,
}

/// Implemented by `fixture_scan`. Callers depend on this, not on the module's
/// internals, so the rule set can grow without touching `fixture_package`.
pub trait Scanner {
    /// Scan text in isolation. Findings carry no `path`.
    fn scan_text(&self, text: &str) -> Vec<Finding>;

    /// Scan one or more real directories. An empty root list, a root that is
    /// not a real directory, or a symlinked root is an error, never an empty
    /// clean report.
    fn scan(&self, roots: &[PathBuf]) -> Result<ScanReport, String>;
}

/// Convenience for callers holding a single root.
pub fn scan_one(scanner: &dyn Scanner, root: &Path) -> Result<ScanReport, String> {
    scanner.scan(&[root.to_path_buf()])
}

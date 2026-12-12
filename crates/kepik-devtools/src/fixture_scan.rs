//! Fail-closed hygiene scan of checked-in fixture trees for unsanitized content.
//!
//! Fixture corpora back parity and evidence gates; they must not carry a real
//! user's home paths, live-state paths, or credential-shaped strings. This
//! scanner is deliberately narrow and deterministic: a small set of concrete
//! rules, generic placeholder names allowed, everything else refused. It never
//! prints or stores the matched text — a finding carries the rule, file, line
//! and a sha256 of the match, so a leak is identifiable without re-printing it.
//!
//! The inventory is complete and honest: symlinks and non-regular files are
//! recorded as visible skipped entries and never followed; unreadable paths are
//! recorded and fail coverage; NUL-byte and non-UTF8 files are inventoried but
//! do not count as inspectable text. A root with no inspectable text, or with
//! any unreadable path, can never read as a clean scan.
//!
//! What this tool explicitly does NOT establish: passing is necessary hygiene
//! evidence, never sufficient for any formal gate. The rule set is narrow and
//! has no semantic understanding of fixture content, so it cannot prove the
//! absence of leaks it does not model. It is not a gate record, grants no
//! release approval, and never reads live user state — every root is an explicit
//! operator argument.
//!
//! Boundary semantics: the `regex` crate has no lookaround, so each rule carries
//! its boundary in the way that actually reproduces Python's backtracking.
//!
//! * HOME_PATH keeps a position-stepping loop with char-class post-filters for
//!   the leading lookbehind and the tilde letter rule (`scan_home`). Its trailing
//!   boundary needs no filter: the greedy name class is exactly the forbidden
//!   class, so the character after a greedy match can never be a name byte.
//! * KEPIK_STATE carries its trailing boundary INSIDE the pattern as a consuming
//!   alternation (`scan_kern`). A post-filter on the single leftmost-first match
//!   is NOT equivalent to Python's lookahead: when the greedy name run swallows
//!   a separator and a second `.kern`, the boundary rejects that whole match
//!   while a SHORTER run at the SAME start still satisfies it. Only the engine's
//!   own backtracking retries those decompositions, so the boundary has to be
//!   part of the pattern. `kern_state_retries_the_shorter_name_run_at_the_same_start`
//!   is the control for the leak that post-filtering silently dropped.

use crate::fixture_scan_contract::{
    Finding, RootReport, ScanEntry, ScanReport, Scanner, SkipReason,
};
use crate::support::{
    pretty_json, refuse_output_inside_repo, repo_root, sha256_hex, write_new_file, ExitCode,
    Subcommand, ToolError, ToolResult,
};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// The on-disk document schema. Pinned: existing reports and reviewers' digests
/// depend on this exact string.
pub const SCHEMA: &str = "kepik.fixture-scan/2";

/// Generic placeholder home names — the sanctioned anonymous form. A concrete
/// username is a finding; these names (case-insensitively) are exempt.
const GENERIC_HOME_NAMES: [&str; 10] = [
    "user",
    "fixture",
    "example",
    "sample",
    "demo",
    "test",
    "tests",
    "tmp",
    "temp",
    "placeholder",
];

/// The fixed limitations list, verbatim from the Python oracle so report digests
/// stay comparable.
const LIMITATIONS: [&str; 7] = [
    "A narrow deterministic rule set; a clean scan is necessary hygiene evidence, never sufficient for any formal gate",
    "No semantic understanding of fixture content",
    "Empty or all-skipped roots fail coverage rather than implying a clean scan",
    "Symlinks and non-regular files are inventoried as skipped, never followed; unreadable paths fail coverage",
    "NUL-byte files are inventoried but do not count as inspectable text coverage",
    "No guarantee against hostile concurrent filesystem mutation during a scan",
    "Not a formal gate record and grants no release approval",
];

/// Secret rule families in the Python dict's insertion order. Order matters:
/// findings are stably sorted by (line, rule), and within a (line, rule) the
/// insertion order is the left-to-right match order under this rule sequence.
const SECRET_RULES: [(&str, &str); 7] = [
    ("openai_key", r"sk-(?:proj-)?[A-Za-z0-9_-]{16,}"),
    (
        "github_token",
        r"(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}",
    ),
    // AKIA (long-term) and ASIA (temporary) are both AWS access key IDs.
    ("aws_access_key", r"(?:AKIA|ASIA)[0-9A-Z]{16}"),
    // xox* bot/user/app tokens and xapp- app-level tokens.
    ("slack_token", r"(?:xox[baprs]|xapp)-[A-Za-z0-9-]{10,}"),
    ("google_api_key", r"AIza[0-9A-Za-z_-]{35}"),
    // Includes PGP armor ("...PRIVATE KEY BLOCK-----").
    (
        "private_key_block",
        r"-----BEGIN [A-Z ]*PRIVATE KEY(?: BLOCK)?-----",
    ),
    // The HTTP auth scheme is case-insensitive in practice.
    (
        "bearer_credential",
        r"(?i:Bearer)[ ]+[A-Za-z0-9._~+/=-]{24,}",
    ),
];

/// HOME_PATH without lookaround. The leading `(?<![\w~])` and the tilde
/// `(?=[A-Za-z])` are applied as post-filters in `scan_home`; the trailing
/// `(?![A-Za-z0-9._-])` is automatic because the greedy name consumes the whole
/// run. `prefix` records which branch matched so the tilde letter rule can be
/// enforced.
const HOME_PATH_PATTERN: &str =
    r"(?P<prefix>/home/|/Users/|(?i:C:\\Users\\)|~)(?P<name>[A-Za-z0-9._-]+)";

/// KEPIK_STATE with the trailing boundary folded into the pattern. Deliberately
/// NO leading lookbehind: embedded references ("a~/.kern", "cd/home/x/.kern")
/// are still live-state leaks.
///
/// Python's `(?![A-Za-z0-9._-])` becomes the consuming `boundary` alternation,
/// and that is what makes the engine backtrack over the name-run decompositions.
/// For "x~alice.kern/.kernx" the greedy run "alice.kern" plus "/" plus ".kern"
/// fails the boundary on "x", so the engine must retry tname="alice" with no
/// separator, which passes on "/". Post-filtering the one greedy match cannot
/// perform that retry and loses the leak.
///
/// `path` is the reported match. `boundary` is consumed only to force the
/// backtracking: it is excluded from the finding and from the resume position,
/// because Python's lookahead is zero-width and the boundary character can
/// itself begin the next leak.
const KEPIK_STATE_PATTERN: &str = r"(?P<path>(?:~(?P<tname>[A-Za-z0-9._-]*)|/home/(?P<hname>[A-Za-z0-9._-]+))(?:/|\\)?(?:\.kepik|\.kern(?:-rust-native)?))(?P<boundary>[^A-Za-z0-9._-]|\z)";

/// The fixture hygiene scanner. Implements [`Scanner`] so `fixture_package`
/// consumes it through the pinned contract, never through module internals.
pub struct FixtureScanner {
    secret_rules: Vec<(&'static str, Regex)>,
    home_path: Regex,
    kern_state: Regex,
}

impl FixtureScanner {
    /// Compile the fixed rule set. The patterns are compile-time constants; a
    /// failure here is a programming error, not operator input.
    pub fn new() -> Self {
        let secret_rules = SECRET_RULES
            .iter()
            .map(|(name, pattern)| {
                (
                    *name,
                    Regex::new(pattern)
                        .unwrap_or_else(|error| panic!("fixture-scan rule {name}: {error}")),
                )
            })
            .collect();
        Self {
            secret_rules,
            home_path: Regex::new(HOME_PATH_PATTERN)
                .unwrap_or_else(|error| panic!("fixture-scan home_path rule: {error}")),
            kern_state: Regex::new(KEPIK_STATE_PATTERN)
                .unwrap_or_else(|error| panic!("fixture-scan kern_state rule: {error}")),
        }
    }

    fn scan_home(
        &self,
        line: &str,
        line_number: usize,
        findings: &mut Vec<Finding>,
        seen: &mut HashSet<(usize, String, String)>,
    ) {
        let mut pos = 0;
        while let Some(caps) = self.home_path.captures_at(line, pos) {
            let whole = caps.get(0).expect("group 0 always participates");
            let name = caps.name("name").expect("name group always participates");
            let prefix = caps
                .name("prefix")
                .expect("prefix group always participates");
            let name = name.as_str();
            // Leading boundary `(?<![\w~])`. DELIBERATE STRENGTHENING: Python's
            // `\w` is Unicode-aware, so a home path glued to a non-ASCII letter
            // (e.g. "é/home/alice") was silently suppressed there. We suppress
            // only on ASCII word chars and `~`, so such a path is still detected.
            // ASCII identifier glue ("x/home/alice", "_/home/alice") is still
            // suppressed, preserving the token-boundary intent. See the
            // `non_ascii_glue_does_not_hide_a_home_path` test.
            let suppressed = preceding_char(line, whole.start())
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '~');
            // Tilde branch requires a letter-leading name; digit-leading tilde
            // tokens ("~5 minutes", "~100ms", "~0u") are prose, not homes.
            let tilde_ok = prefix.as_str() != "~"
                || name.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
            if suppressed || !tilde_ok {
                pos = next_char_boundary(line, whole.start());
                continue;
            }
            if !is_generic(name) {
                record(findings, seen, line_number, "home_path", whole.as_str());
            }
            pos = whole.end();
        }
    }

    fn scan_kern(
        &self,
        line: &str,
        line_number: usize,
        findings: &mut Vec<Finding>,
        seen: &mut HashSet<(usize, String, String)>,
    ) {
        let mut pos = 0;
        while let Some(caps) = self.kern_state.captures_at(line, pos) {
            // The pattern matches only where the trailing boundary holds, so the
            // engine has already backtracked to the decomposition Python picks.
            // There is nothing left to post-filter and no rejected candidate to
            // step past.
            let path = caps.name("path").expect("path group always participates");
            let tname = caps.name("tname").map(|m| m.as_str());
            let hname = caps.name("hname").map(|m| m.as_str());
            // Python: `name = tname or hname`; an empty tilde name ("~/.kern")
            // falls through to a None name and is NOT exempt.
            let name = tname.filter(|n| !n.is_empty()).or(hname).unwrap_or("");
            let exempt = !name.is_empty() && is_generic(name);
            if !exempt {
                record(
                    findings,
                    seen,
                    line_number,
                    "kern_state_path",
                    path.as_str(),
                );
            }
            // Resume at the PATH end, not the boundary end: Python's lookahead is
            // zero-width, and the boundary character can itself start the next
            // leak ("~a.kern/home/bob/.kern" carries two).
            pos = path.end();
        }
    }

    /// Inventory one real directory without following symlinks, recording every
    /// entry. This is an error-recording inventory walk, deliberately distinct
    /// from `support::walk_files`: that primitive aborts the whole traversal on
    /// the first unreadable directory, whereas the fixture-scan contract requires
    /// an unreadable directory to be RECORDED as a visible skipped entry that
    /// fails coverage while the rest of the tree is still scanned. The two walks
    /// have different failure contracts, so this one cannot be the shared
    /// primitive without changing that contract.
    ///
    /// `root` must already be normalized by [`normalize_root`]; `scan` does that
    /// once so the symlink check, the traversal and the reported string all
    /// agree.
    fn inventory_root(&self, root: &Path) -> Result<(Vec<ScanEntry>, Vec<Finding>), String> {
        let meta = fs::symlink_metadata(root)
            .map_err(|_| format!("fixture root is not a real directory: {}", root.display()))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(format!(
                "fixture root is not a real directory: {}",
                root.display()
            ));
        }
        let mut files = Vec::new();
        let mut findings = Vec::new();
        self.inventory_dir(root, root, &mut files, &mut findings);
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok((files, findings))
    }

    fn inventory_dir(
        &self,
        root: &Path,
        dir: &Path,
        files: &mut Vec<ScanEntry>,
        findings: &mut Vec<Finding>,
    ) {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(_) => {
                files.push(ScanEntry {
                    path: rel_path(root, dir),
                    sha256: None,
                    skipped: Some(SkipReason::UnreadableDirectory),
                });
                return;
            }
        };
        let mut entries: Vec<_> = entries.collect();
        entries.sort_by_key(|entry| entry.as_ref().map(|e| e.file_name()).unwrap_or_default());
        let mut subdirs = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    files.push(ScanEntry {
                        path: rel_path(root, dir),
                        sha256: None,
                        skipped: Some(SkipReason::UnreadableDirectory),
                    });
                    continue;
                }
            };
            let path = entry.path();
            let rel = rel_path(root, &path);
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(_) => {
                    files.push(ScanEntry {
                        path: rel,
                        sha256: None,
                        skipped: Some(SkipReason::UnreadableFile),
                    });
                    continue;
                }
            };
            if kind.is_symlink() {
                // Symlinked file OR directory: listed, never followed/descended.
                files.push(ScanEntry {
                    path: rel,
                    sha256: None,
                    skipped: Some(SkipReason::Symlink),
                });
            } else if kind.is_dir() {
                subdirs.push(path);
            } else if !kind.is_file() {
                files.push(ScanEntry {
                    path: rel,
                    sha256: None,
                    skipped: Some(SkipReason::NotRegular),
                });
            } else {
                self.inventory_file(&path, rel, files, findings);
            }
        }
        // Recurse only after this directory's files are scanned, mirroring
        // os.walk's top-down order so cross-file finding order matches Python.
        for subdir in subdirs {
            self.inventory_dir(root, &subdir, files, findings);
        }
    }

    fn inventory_file(
        &self,
        path: &Path,
        rel: String,
        files: &mut Vec<ScanEntry>,
        findings: &mut Vec<Finding>,
    ) {
        let raw = match fs::read(path) {
            Ok(raw) => raw,
            Err(_) => {
                files.push(ScanEntry {
                    path: rel,
                    sha256: None,
                    skipped: Some(SkipReason::UnreadableFile),
                });
                return;
            }
        };
        let digest = sha256_hex(&raw);
        let text = match String::from_utf8(raw) {
            Ok(text) => text,
            Err(_) => {
                files.push(ScanEntry {
                    path: rel,
                    sha256: Some(digest),
                    skipped: Some(SkipReason::NotUtf8Text),
                });
                return;
            }
        };
        if text.contains('\0') {
            files.push(ScanEntry {
                path: rel,
                sha256: Some(digest),
                skipped: Some(SkipReason::NulBytes),
            });
            return;
        }
        files.push(ScanEntry {
            path: rel.clone(),
            sha256: Some(digest),
            skipped: None,
        });
        for finding in self.scan_text(&text) {
            findings.push(Finding {
                path: Some(rel.clone()),
                ..finding
            });
        }
    }
}

impl Default for FixtureScanner {
    fn default() -> Self {
        Self::new()
    }
}

impl Scanner for FixtureScanner {
    fn scan_text(&self, text: &str) -> Vec<Finding> {
        let mut findings = Vec::new();
        let mut seen: HashSet<(usize, String, String)> = HashSet::new();
        for (index, line) in split_lines(text).into_iter().enumerate() {
            let line_number = index + 1;
            for (rule, pattern) in &self.secret_rules {
                for m in pattern.find_iter(line) {
                    record(&mut findings, &mut seen, line_number, rule, m.as_str());
                }
            }
            self.scan_home(line, line_number, &mut findings, &mut seen);
            self.scan_kern(line, line_number, &mut findings, &mut seen);
        }
        findings.sort_by(|a, b| a.line.cmp(&b.line).then_with(|| a.rule.cmp(&b.rule)));
        findings
    }

    fn scan(&self, roots: &[PathBuf]) -> Result<ScanReport, String> {
        if roots.is_empty() {
            return Err("at least one --root is required".to_string());
        }
        let mut files = Vec::new();
        let mut findings = Vec::new();
        let mut root_reports = Vec::new();
        let mut root_strings = Vec::new();
        for raw_root in roots {
            // Normalize once: the symlink check, the walk and the reported string
            // must all see the same path (Python normalizes through `Path`).
            let root = normalize_root(raw_root);
            let root_string = root.display().to_string();
            let (root_files, root_findings) = self.inventory_root(&root)?;
            let text_files = root_files
                .iter()
                .filter(|e| e.is_inspectable_text())
                .count();
            let unreadable = root_files
                .iter()
                .filter(|e| e.skipped.is_some_and(|s| s.fails_coverage()))
                .count();
            let skipped_symlinks = root_files
                .iter()
                .filter(|e| e.skipped == Some(SkipReason::Symlink))
                .count();
            let skipped_non_regular = root_files
                .iter()
                .filter(|e| e.skipped == Some(SkipReason::NotRegular))
                .count();
            root_strings.push(root_string.clone());
            root_reports.push(RootReport {
                root: root_string,
                files_scanned: root_files.len(),
                text_files_scanned: text_files,
                skipped_files: root_files.len() - text_files,
                skipped_symlinks,
                skipped_non_regular,
                unreadable_paths: unreadable,
                findings: root_findings.len(),
                coverage: text_files > 0 && unreadable == 0,
            });
            files.extend(root_files);
            findings.extend(root_findings);
        }
        let coverage = root_reports.iter().all(|r| r.coverage);
        let passed = coverage && findings.is_empty();
        let document = render_document(
            &root_strings,
            &root_reports,
            &files,
            &findings,
            coverage,
            passed,
        );
        Ok(ScanReport {
            roots: root_strings,
            root_reports,
            files,
            findings,
            coverage,
            passed,
            document,
        })
    }
}

fn record(
    findings: &mut Vec<Finding>,
    seen: &mut HashSet<(usize, String, String)>,
    line_number: usize,
    rule: &str,
    matched: &str,
) {
    let key = (line_number, rule.to_string(), matched.to_string());
    if !seen.insert(key) {
        return;
    }
    findings.push(Finding {
        path: None,
        line: line_number,
        rule: rule.to_string(),
        match_sha256: sha256_hex(matched.as_bytes()),
    });
}

fn is_generic(name: &str) -> bool {
    let lower = name.to_lowercase();
    GENERIC_HOME_NAMES.contains(&lower.as_str())
}

fn preceding_char(text: &str, index: usize) -> Option<char> {
    text[..index].chars().next_back()
}

fn next_char_boundary(text: &str, index: usize) -> usize {
    let mut i = index + 1;
    while i < text.len() && !text.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// Split on the same boundaries as Python's `str.splitlines` (\n, \r, \r\n, \v,
/// \f, \x1c-\x1e, NEL, LS, PS) so finding line numbers match the oracle. A
/// trailing break does not yield a phantom empty line.
fn split_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let is_break = matches!(
            c,
            '\n' | '\r'
                | '\u{0b}'
                | '\u{0c}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if !is_break {
            continue;
        }
        lines.push(&text[start..i]);
        let mut end = i + c.len_utf8();
        if c == '\r' {
            if let Some(&(j, '\n')) = chars.peek() {
                chars.next();
                end = j + 1;
            }
        }
        start = end;
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// Normalize an operator root the way Python's `str(Path(root))` does, so the
/// reported `roots` and `root_reports[].root` stay byte-comparable with the
/// oracle's report.
///
/// This is LEXICAL, exactly like `pathlib`: redundant separators collapse, `.`
/// components drop, a trailing separator drops, and `..` is preserved rather than
/// resolved. Exactly two leading slashes survive because POSIX leaves `//`
/// implementation-defined and `pathlib` keeps them; three or more collapse to
/// one. Backslash is an ordinary character on POSIX, not a separator.
///
/// Normalizing BEFORE the symlink check is also what closes the trailing-slash
/// bypass: `symlink_metadata("link/")` follows the link (POSIX trailing-slash
/// semantics) and reports a real directory, while `symlink_metadata("link")`
/// reports the link itself and is refused.
fn normalize_root(raw: &Path) -> PathBuf {
    let encoded = raw.as_os_str().as_encoded_bytes();
    let leading = encoded.iter().take_while(|&&byte| byte == b'/').count();
    let mut out = PathBuf::new();
    match leading {
        0 => {}
        2 => out.push("//"),
        _ => out.push("/"),
    }
    for component in raw.components() {
        match component {
            std::path::Component::Normal(part) => out.push(part),
            std::path::Component::ParentDir => out.push(".."),
            // RootDir is already represented by the leading-slash prefix; CurDir
            // is dropped by pathlib wherever it appears.
            _ => {}
        }
    }
    if out.as_os_str().is_empty() {
        // `Path("")` and `Path(".")` both render as ".".
        out.push(".");
    }
    out
}

/// Root-relative slash path; the root itself renders as "." (matching Python's
/// `os.path.relpath(root, root)`).
fn rel_path(root: &Path, path: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(rel) if rel.as_os_str().is_empty() => ".".to_string(),
        Ok(rel) => rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/"),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

fn entry_value(entry: &ScanEntry) -> Value {
    let mut map = Map::new();
    map.insert("path".to_string(), json!(entry.path));
    if let Some(sha) = &entry.sha256 {
        map.insert("sha256".to_string(), json!(sha));
    }
    if let Some(skipped) = entry.skipped {
        map.insert("skipped".to_string(), json!(skipped.as_str()));
    }
    Value::Object(map)
}

fn finding_value(finding: &Finding) -> Value {
    let mut map = Map::new();
    if let Some(path) = &finding.path {
        map.insert("path".to_string(), json!(path));
    }
    map.insert("line".to_string(), json!(finding.line));
    map.insert("rule".to_string(), json!(finding.rule));
    map.insert("match_sha256".to_string(), json!(finding.match_sha256));
    Value::Object(map)
}

fn root_report_value(report: &RootReport) -> Value {
    json!({
        "root": report.root,
        "files_scanned": report.files_scanned,
        "text_files_scanned": report.text_files_scanned,
        "skipped_files": report.skipped_files,
        "skipped_symlinks": report.skipped_symlinks,
        "skipped_non_regular": report.skipped_non_regular,
        "unreadable_paths": report.unreadable_paths,
        "findings": report.findings,
        "coverage": report.coverage,
    })
}

fn render_document(
    roots: &[String],
    root_reports: &[RootReport],
    files: &[ScanEntry],
    findings: &[Finding],
    coverage: bool,
    passed: bool,
) -> Value {
    json!({
        "schema": SCHEMA,
        "signed": false,
        "formal_gate_pass": false,
        "roots": roots,
        "root_reports": root_reports.iter().map(root_report_value).collect::<Vec<_>>(),
        "files": files.iter().map(entry_value).collect::<Vec<_>>(),
        "findings": findings.iter().map(finding_value).collect::<Vec<_>>(),
        "coverage": coverage,
        "passed": passed,
        "limitations": LIMITATIONS,
    })
}

/// The subcommands this module contributes to the `kepik-devtools` binary.
pub fn subcommands() -> Vec<Subcommand> {
    vec![("fixture-scan", run)]
}

struct Arguments {
    roots: Vec<PathBuf>,
    report: Option<PathBuf>,
}

/// Whether a token is option-shaped rather than a value, the way argparse
/// decides: a leading `-` that is not a bare `-` and not a negative number.
/// `--root --report` must not silently take `--report` as the root. An inline
/// `--root=-x` never reaches here, so a genuine leading-dash path stays usable.
fn is_flag_shaped(token: &str) -> bool {
    let Some(rest) = token.strip_prefix('-') else {
        return false;
    };
    !rest.is_empty() && !rest.starts_with(|c: char| c.is_ascii_digit())
}

fn parse_arguments(argv: &[String]) -> ToolResult<Arguments> {
    let mut roots = Vec::new();
    let mut report = None;
    let mut index = 0;
    while index < argv.len() {
        let arg = &argv[index];
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value.to_string())),
            None => (arg.as_str(), None),
        };
        match flag {
            "--root" | "--report" => {
                let value = match inline {
                    Some(value) => value,
                    None => {
                        index += 1;
                        let next = argv
                            .get(index)
                            .ok_or_else(|| ToolError::at(flag, "requires a path argument"))?;
                        if is_flag_shaped(next) {
                            return Err(ToolError::at(
                                flag,
                                format!(
                                    "expected a path argument, got option-shaped {next:?}; \
                                     write a leading-dash path as {flag}=<path> or ./{next}"
                                ),
                            ));
                        }
                        next.clone()
                    }
                };
                if value.is_empty() {
                    return Err(ToolError::at(flag, "path argument must not be empty"));
                }
                if flag == "--root" {
                    roots.push(PathBuf::from(value));
                } else {
                    report = Some(PathBuf::from(value));
                }
            }
            _ => {
                return Err(ToolError::at(
                    "fixture-scan",
                    format!("unrecognized argument {arg:?}; expected --root <dir> (repeatable) and optional --report <path>"),
                ));
            }
        }
        index += 1;
    }
    if roots.is_empty() {
        return Err(ToolError::new(
            "fixture-scan: at least one --root is required",
        ));
    }
    Ok(Arguments { roots, report })
}

fn run(argv: &[String]) -> ToolResult<ExitCode> {
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "fixture-scan — fail-closed fixture hygiene scan\n\n\
             Usage: kepik-devtools fixture-scan --root <dir> [--root <dir> ...] [--report <path>]\n\n\
             Scans fixture trees for home paths, live-state paths and credential-shaped\n\
             strings. Findings carry rule, line and a sha256 of the match, never the text.\n\
             The optional --report must stay outside the repository and is written once."
        );
        return Ok(ExitCode::Ok);
    }
    let args = parse_arguments(argv)?;
    if let Some(report) = &args.report {
        refuse_output_inside_repo(&repo_root(), report)?;
    }
    let scanner = FixtureScanner::new();
    let report = scanner
        .scan(&args.roots)
        .map_err(|error| ToolError::at("fixture scan", error))?;
    if let Some(path) = &args.report {
        write_report(path, &report.document)?;
    }
    let summary = json!({
        "schema": report.document["schema"],
        "roots": report.roots,
        "root_reports": report.root_reports.iter().map(root_report_value).collect::<Vec<_>>(),
        "files_scanned": report.files.len(),
        "findings": report.findings.len(),
        "coverage": report.coverage,
        "passed": report.passed,
    });
    print!(
        "{}",
        String::from_utf8(pretty_json(&summary))
            .map_err(|error| ToolError::at("fixture scan summary", error))?
    );
    for finding in &report.findings {
        eprintln!(
            "FINDING {}:{} rule={} match_sha256={}",
            finding.path.as_deref().unwrap_or("<text>"),
            finding.line,
            finding.rule,
            finding.match_sha256
        );
    }
    Ok(if report.passed {
        ExitCode::Ok
    } else {
        ExitCode::Findings
    })
}

/// Whether a failed write left a partial report this run should remove.
///
/// Only a file that did NOT exist before this run AND is byte-for-byte a strict
/// prefix of the payload we were writing may be removed. A pre-existing report is
/// never touched, and neither is a file whose bytes differ from ours — that could
/// be a concurrent writer's evidence, and deleting it would destroy real results.
fn owns_partial_report(existed_before: bool, on_disk: Option<&[u8]>, payload: &[u8]) -> bool {
    if existed_before {
        return false;
    }
    match on_disk {
        Some(bytes) => bytes.len() < payload.len() && payload.starts_with(bytes),
        None => false,
    }
}

/// Write the report with exclusive create, serializing first so a write failure
/// cannot cement a corrupt partial report.
///
/// On failure a file is removed only when this run created it AND its on-disk
/// bytes are a STRICT PREFIX of the payload — a genuinely truncated write. A
/// pre-existing report is never touched, and neither is a COMPLETE file this run
/// created: those bytes are already a whole report, so deleting them would
/// destroy evidence rather than clean up a partial write. Python deleted
/// unconditionally after `open("x")`; this is the stronger rule, and
/// [`owns_partial_report`] is its predicate.
fn write_report(path: &Path, document: &Value) -> ToolResult<()> {
    let payload = pretty_json(document);
    let existed_before = path.symlink_metadata().is_ok();
    if let Err(error) = write_new_file(path, &payload) {
        let on_disk = fs::read(path).ok();
        if owns_partial_report(existed_before, on_disk.as_deref(), &payload) {
            let _ = fs::remove_file(path);
        }
        return Err(ToolError::at("fixture scan report", error));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture_scan_contract::scan_one;
    use std::os::unix::fs::PermissionsExt;

    fn scanner() -> FixtureScanner {
        FixtureScanner::new()
    }

    fn rules(text: &str) -> Vec<(usize, String)> {
        scanner()
            .scan_text(text)
            .into_iter()
            .map(|f| (f.line, f.rule))
            .collect()
    }

    fn assert_clean(text: &str) {
        let findings = scanner().scan_text(text);
        assert!(
            findings.is_empty(),
            "{text:?} must be clean, got {findings:?}"
        );
    }

    /// Assert one rule stays silent while other rules may legitimately fire
    /// (a concrete home path is itself a finding, independent of KEPIK_STATE).
    fn assert_no_rule(text: &str, rule: &str) {
        let findings = scanner().scan_text(text);
        assert!(
            !findings.iter().any(|f| f.rule == rule),
            "{text:?} must not fire {rule}, got {findings:?}"
        );
    }

    fn assert_match(text: &str, rule: &str, matched: &str) {
        let findings = scanner().scan_text(text);
        let expected = sha256_hex(matched.as_bytes());
        assert!(
            findings
                .iter()
                .any(|f| f.rule == rule && f.match_sha256 == expected),
            "{text:?} must yield {rule} matching {matched:?}; got {findings:?}"
        );
    }

    fn write(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(path, bytes).expect("write");
    }

    // ---- findings never echo the matched text ------------------------------

    #[test]
    fn findings_carry_only_rule_line_and_digest_never_the_text() {
        let secret = "sk-abcdefghijklmnopqrstuvwx";
        let text = format!("key={secret} home=/home/alice");
        let findings = scanner().scan_text(&text);
        assert!(!findings.is_empty());
        for finding in &findings {
            let serialized = serde_json::to_string(&finding_value(finding)).expect("json");
            assert!(
                !serialized.contains(secret),
                "finding must not echo the secret: {serialized}"
            );
            assert!(
                !serialized.contains("/home/alice"),
                "finding must not echo the home path: {serialized}"
            );
            assert_eq!(finding.line, 1);
        }
        assert_match(&text, "openai_key", secret);
        assert_match(&text, "home_path", "/home/alice");
    }

    // ---- the seven secret rule families ------------------------------------

    #[test]
    fn openai_key_family_fires_and_short_body_is_refused() {
        assert_match(
            "sk-abcdefghijklmnopqrst",
            "openai_key",
            "sk-abcdefghijklmnopqrst",
        );
        assert_match(
            "sk-proj-abcdefghijklmnopqrstuvwx",
            "openai_key",
            "sk-proj-abcdefghijklmnopqrstuvwx",
        );
        assert_clean("sk-short");
        assert_clean("sk-abcdefghijklmno"); // 15 body chars, below the 16 floor
    }

    #[test]
    fn github_token_family_fires_and_short_body_is_refused() {
        assert_match(
            "ghp_abcdefghijklmnopqrstuvwx",
            "github_token",
            "ghp_abcdefghijklmnopqrstuvwx",
        );
        assert_match(
            "github_pat_abcdefghijklmnopqrstuvwx",
            "github_token",
            "github_pat_abcdefghijklmnopqrstuvwx",
        );
        assert_clean("ghp_short");
        assert_clean("github_pat_short");
    }

    #[test]
    fn aws_access_key_family_fires_for_akia_and_asia() {
        assert_match(
            "AKIAIOSFODNN7EXAMPLE",
            "aws_access_key",
            "AKIAIOSFODNN7EXAMPLE",
        );
        assert_match(
            "ASIAIOSFODNN7EXAMPLE",
            "aws_access_key",
            "ASIAIOSFODNN7EXAMPLE",
        );
        assert_clean("AKIAIOSFODNN7EXAMPL"); // 15 trailing chars, needs 16
        assert_clean("AKIAiosfodnn7example"); // lowercase not in [0-9A-Z]
    }

    #[test]
    fn slack_token_family_fires_and_short_body_is_refused() {
        assert_match(
            "xoxb-123456789012-abcdefghij",
            "slack_token",
            "xoxb-123456789012-abcdefghij",
        );
        assert_match(
            "xapp-1234567890-abcdefghij",
            "slack_token",
            "xapp-1234567890-abcdefghij",
        );
        assert_clean("xoxb-short");
    }

    #[test]
    fn google_api_key_family_fires_and_wrong_length_is_refused() {
        // The body is not length-constrained, so a 36-char body matches its
        // greedy 35-char prefix — exactly as the Python rule does.
        let exact = "AIzaSyA11111111111111111111111111111111";
        assert_match(exact, "google_api_key", exact);
        assert_clean("AIzaSyA123"); // far below 35 trailing chars
    }

    #[test]
    fn private_key_block_family_covers_pgp_armor() {
        assert_match(
            "-----BEGIN RSA PRIVATE KEY-----",
            "private_key_block",
            "-----BEGIN RSA PRIVATE KEY-----",
        );
        assert_match(
            "-----BEGIN PRIVATE KEY BLOCK-----",
            "private_key_block",
            "-----BEGIN PRIVATE KEY BLOCK-----",
        );
        assert_match(
            "-----BEGIN OPENSSH PRIVATE KEY-----",
            "private_key_block",
            "-----BEGIN OPENSSH PRIVATE KEY-----",
        );
        assert_clean("-----BEGIN PUBLIC KEY-----");
    }

    #[test]
    fn bearer_credential_scheme_is_case_insensitive_body_is_not() {
        assert_match(
            "Bearer abcdefghijklmnopqrstuvwx",
            "bearer_credential",
            "Bearer abcdefghijklmnopqrstuvwx",
        );
        assert_match(
            "BEARER abcdefghijklmnopqrstuvwx",
            "bearer_credential",
            "BEARER abcdefghijklmnopqrstuvwx",
        );
        assert_clean("Bearer short");
        assert_clean("Bear abcdefghijklmnopqrstuvwx"); // not the Bearer scheme
    }

    // ---- HOME_PATH generic exemption and name boundary ---------------------

    #[test]
    fn generic_placeholder_home_names_are_exempt_case_insensitively() {
        assert_clean("/home/user");
        assert_clean("/home/USER");
        assert_clean("/home/User");
        assert_clean("/home/fixture");
        assert_clean("/Users/example");
        assert_clean("~demo");
    }

    #[test]
    fn a_longer_home_name_is_not_the_generic_placeholder() {
        // /home/user-backup is a DIFFERENT name than /home/user: the greedy name
        // capture plus trailing boundary keeps the whole "user-backup".
        assert_match("/home/user-backup", "home_path", "/home/user-backup");
        assert_match("/home/user2", "home_path", "/home/user2");
        assert_clean("/home/user");
        assert_match("/home/alice", "home_path", "/home/alice");
    }

    #[test]
    fn windows_and_posix_home_prefixes_are_detected() {
        assert_match("/Users/alice/Library", "home_path", "/Users/alice");
        assert_match("C:\\Users\\Alice", "home_path", "C:\\Users\\Alice");
        assert_match("c:\\users\\bob", "home_path", "c:\\users\\bob");
        // /Users/ is case-sensitive in the oracle; lowercase /users/ is not a match.
        assert_clean("/users/alice");
    }

    #[test]
    fn ascii_word_glue_before_a_home_prefix_suppresses_the_match() {
        assert_clean("prefix/home/alice");
        assert_clean("a/home/alice");
        assert_clean("1/home/alice");
        assert_clean("_/home/alice");
        assert_clean("a~alice");
        assert_clean("~~alice");
    }

    #[test]
    fn non_ascii_glue_does_not_hide_a_home_path() {
        // DELIBERATE STRENGTHENING over Python: its Unicode `\w` lookbehind
        // treated "é" as a word char and suppressed "/home/alice" here. We
        // suppress only ASCII word chars, so the concrete home path is detected.
        assert_match("é/home/alice", "home_path", "/home/alice");
        assert_match("café/home/alice", "home_path", "/home/alice");
    }

    #[test]
    fn digit_leading_tilde_tokens_are_prose_not_homes() {
        assert_clean("~5 minutes");
        assert_clean("~100ms");
        assert_clean("~0u");
        assert_clean("~5");
        // A letter-leading tilde name IS a home.
        assert_match("~alice", "home_path", "~alice");
    }

    #[test]
    fn a_suppressed_candidate_does_not_swallow_a_nested_home_path() {
        // The outer "/home/.C" candidate is suppressed by its ASCII glue, but a
        // real "C:\Users\alice" starts INSIDE that rejected span. A naive
        // find_iter + post-filter would skip past it and un-detect the leak;
        // stepping one char on rejection keeps it. Confirmed against Python.
        assert_match("x/home/.C:\\Users\\alice", "home_path", "C:\\Users\\alice");
        assert_match("x/home/C:\\Users\\alice", "home_path", "C:\\Users\\alice");
        // When the outer candidate is itself a real finding it is kept, and the
        // nested one is not double-counted (matches Python's finditer).
        let findings = scanner().scan_text("/home/C:\\Users\\alice");
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].match_sha256, sha256_hex(b"/home/C"));
    }

    #[test]
    fn kern_state_refuses_a_blocked_tail_while_other_rules_still_fire() {
        // "~a.kern.kernX": the greedy run fails the trailing boundary and every
        // shorter decomposition fails too, so the live-state rule stays silent.
        // There is no nested kern candidate to preserve here — the point is that
        // silence is total for this rule, not partial.
        assert_no_rule("~a.kern.kernX", "kern_state_path");
        // The home_path rule still fires on "~a.kern.kernX", which is a separate
        // concrete home leak — only kern_state_path must be silent here.
        assert_match("~a.kern.kernX", "home_path", "~a.kern.kernX");
        // The same shape WITHOUT the trailing name byte is a real leak.
        assert_match("~a.kern.kern", "kern_state_path", "~a.kern.kern");
    }

    // ---- KEPIK_STATE: no lookbehind, embedded leaks count -------------------

    #[test]
    fn embedded_live_state_references_are_still_leaks() {
        // KEPIK_STATE deliberately has NO lookbehind.
        assert_match("a~/.kern", "kern_state_path", "~/.kern");
        assert_match("x~/.kern", "kern_state_path", "~/.kern");
        assert_match("cd/home/x/.kern", "kern_state_path", "/home/x/.kern");
    }

    #[test]
    fn bare_tilde_and_staged_native_roots_are_live_state() {
        assert_match("~/.kern", "kern_state_path", "~/.kern");
        assert_match("~/.kepik", "kern_state_path", "~/.kepik");
        assert_match(
            "/home/alice/.kepik/journal",
            "kern_state_path",
            "/home/alice/.kepik",
        );
        assert_match("~~/.kern", "kern_state_path", "~/.kern");
    }

    #[test]
    fn generic_home_names_are_exempt_in_live_state_paths() {
        assert_clean("~/user/.kern");
        assert_clean("~user/.kern");
        assert_clean("/home/user/.kern");
        assert_clean("/home/USER/.kern");
        assert_clean("~user/.kepik");
        assert_clean("/home/user/.kepik/journal");
    }

    #[test]
    fn a_synthetic_workspace_kepik_root_is_not_live_state() {
        assert_clean("/workspace/.kern");
        assert_clean("/tmp/fixture/.kern");
    }

    #[test]
    fn kern_state_name_boundary_rejects_longer_tokens() {
        assert_clean("~/.kernx");
        assert_clean("~/.kernel");
        assert_clean("~/.kepikX");
        assert_clean("~/.kepik-extra");
        assert_no_rule("/home/alice/.kern.", "kern_state_path");
        assert_no_rule("/home/alice/.kern_", "kern_state_path");
        assert_no_rule("/home/alice/.kern-", "kern_state_path");
        // Those strings still carry a concrete home path, which is its own
        // finding; only the live-state rule must stay silent.
        assert_match("/home/alice/.kern.", "home_path", "/home/alice");
        // A following separator is a valid boundary.
        assert_match("/home/alice/.kern/", "kern_state_path", "/home/alice/.kern");
    }

    #[test]
    fn kern_state_backtracks_to_an_earlier_dot_kern() {
        assert_match("~foo.kern", "kern_state_path", "~foo.kern");
        assert_match("~x.kern.kern", "kern_state_path", "~x.kern.kern");
        assert_match("~x.kepik.kern", "kern_state_path", "~x.kepik.kern");
    }

    #[test]
    fn kern_state_retries_the_shorter_name_run_at_the_same_start() {
        // The proven leak-loss: the greedy name run swallows a separator and a
        // SECOND ".kern", so the trailing boundary rejects the whole greedy
        // match. Python's lookahead backtracks to tname="alice" with no
        // separator, which passes on "/". A post-filter on the one greedy match
        // cannot retry, so these read as a CLEAN scan — findings=0, passed=true.
        assert_match("x~alice.kern/.kernx", "kern_state_path", "~alice.kern");
        assert_match(
            "cd/home/alice.kern/.kern9",
            "kern_state_path",
            "/home/alice.kern",
        );
        // The separator-backtracking shape family: "~a.kern/.kernX".
        assert_match("~a.kern/.kernX", "kern_state_path", "~a.kern");
        assert_match("~alice.kern/.kernx", "kern_state_path", "~alice.kern");
        assert_match(
            "/home/alice.kern/.kern9",
            "kern_state_path",
            "/home/alice.kern",
        );
        assert_match("~a.kepik/.kernx", "kern_state_path", "~a.kepik");
        // The staged-native suffix followed by a name byte must also backtrack.
        assert_match(
            "/home/alice.kern/.kepik9",
            "kern_state_path",
            "/home/alice.kern",
        );
    }

    #[test]
    fn the_kepik_state_boundary_character_still_starts_the_next_leak() {
        // The boundary is consumed to force backtracking but Python's lookahead
        // is zero-width, so resuming at the boundary END would swallow a second
        // leak that begins on the boundary character itself.
        let findings = scanner().scan_text("~a.kern/home/bob/.kern");
        let kern: Vec<_> = findings
            .iter()
            .filter(|f| f.rule == "kern_state_path")
            .collect();
        assert_eq!(kern.len(), 2, "{findings:?}");
        let digests: Vec<_> = kern.iter().map(|f| f.match_sha256.clone()).collect();
        assert!(digests.contains(&sha256_hex(b"~a.kern")), "{digests:?}");
        assert!(
            digests.contains(&sha256_hex(b"/home/bob/.kern")),
            "{digests:?}"
        );
    }

    #[test]
    fn a_leaky_fixture_file_is_never_a_clean_scan() {
        // End-to-end form of the proven defect: the ONLY line in the file is the
        // hostile text, so a lost detection reads as coverage=true, passed=true.
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        write(&root.join("only.txt"), b"x~alice.kern/.kernx\n");
        let report = scan_one(&scanner(), &root).expect("scan");
        assert!(report.coverage);
        assert!(
            !report.passed,
            "a leaky fixture must never read as a clean scan"
        );
        assert_eq!(report.findings.len(), 1, "{:?}", report.findings);
        assert_eq!(report.findings[0].rule, "kern_state_path");
        assert_eq!(
            report.findings[0].match_sha256,
            sha256_hex(b"~alice.kern"),
            "the shorter decomposition must be the reported match"
        );
        assert_eq!(report.findings[0].path.as_deref(), Some("only.txt"));
        assert_eq!(report.findings[0].line, 1);
    }

    #[test]
    fn backslash_separator_counts_as_live_state() {
        assert_match("~alice\\.kern", "kern_state_path", "~alice\\.kern");
        assert_match("~alice/.kern\\sessions", "kern_state_path", "~alice/.kern");
    }

    // ---- dedup, ordering, line numbering -----------------------------------

    #[test]
    fn identical_matches_on_one_line_are_reported_once() {
        let findings = scanner().scan_text("/home/alice /home/alice");
        assert_eq!(findings.len(), 1, "{findings:?}");
        let findings = scanner().scan_text("sk-abcdefghijklmnopqrst sk-abcdefghijklmnopqrst");
        assert_eq!(findings.len(), 1, "{findings:?}");
        // Different matched text on the same line is NOT deduped.
        let findings = scanner().scan_text("/home/alice\t/home/bob");
        assert_eq!(findings.len(), 2, "{findings:?}");
    }

    #[test]
    fn findings_are_sorted_by_line_then_rule() {
        let text = "/home/alice/.kern\nsk-abcdefghijklmnopqrst";
        let findings = scanner().scan_text(text);
        let keys: Vec<_> = findings.iter().map(|f| (f.line, f.rule.clone())).collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);
        // Line 1 carries both home_path and kern_state_path, home_path first.
        assert_eq!(keys[0], (1, "home_path".to_string()));
        assert_eq!(keys[1], (1, "kern_state_path".to_string()));
        assert_eq!(keys[2], (2, "openai_key".to_string()));
    }

    #[test]
    fn line_numbers_follow_python_splitlines_not_just_newline() {
        assert_eq!(
            rules("a\rb sk-abcdefghijklmnopqrst"),
            vec![(2, "openai_key".to_string())]
        );
        assert_eq!(
            rules("a\r\nb sk-abcdefghijklmnopqrst"),
            vec![(2, "openai_key".to_string())]
        );
        assert_eq!(
            rules("a\u{2028}b sk-abcdefghijklmnopqrst"),
            vec![(2, "openai_key".to_string())]
        );
        assert_eq!(
            rules("a\x0cb sk-abcdefghijklmnopqrst"),
            vec![(2, "openai_key".to_string())]
        );
        assert_eq!(
            rules("a\u{85}b sk-abcdefghijklmnopqrst"),
            vec![(2, "openai_key".to_string())]
        );
    }

    #[test]
    fn a_trailing_newline_does_not_add_a_phantom_line() {
        assert_eq!(split_lines("a\n"), vec!["a"]);
        assert_eq!(split_lines("a\nb\n"), vec!["a", "b"]);
        assert_eq!(split_lines(""), Vec::<&str>::new());
        assert_eq!(split_lines("\n"), vec![""]);
        assert_eq!(
            rules("sk-abcdefghijklmnopqrst\n"),
            vec![(1, "openai_key".to_string())]
        );
    }

    // ---- root refusals ------------------------------------------------------

    #[test]
    fn an_empty_root_list_is_refused() {
        let error = scanner()
            .scan(&[])
            .expect_err("empty roots must be refused");
        assert!(error.contains("--root"), "{error}");
    }

    #[test]
    fn a_missing_root_is_refused_and_names_the_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        let missing = dir.path().join("does-not-exist");
        let error = scan_one(&scanner(), &missing).expect_err("missing root must be refused");
        assert!(error.contains("does-not-exist"), "{error}");
        assert!(error.contains("not a real directory"), "{error}");
    }

    #[test]
    fn a_file_root_is_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("file.txt");
        write(&file, b"hello");
        let error = scan_one(&scanner(), &file).expect_err("file root must be refused");
        assert!(error.contains("not a real directory"), "{error}");
    }

    #[test]
    fn a_symlinked_root_is_refused_even_when_it_points_at_a_real_directory() {
        let dir = tempfile::tempdir().expect("temp dir");
        let real = dir.path().join("real");
        write(&real.join("a.txt"), b"clean text");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        let error = scan_one(&scanner(), &link).expect_err("symlinked root must be refused");
        assert!(error.contains("not a real directory"), "{error}");
    }

    #[test]
    fn a_symlinked_root_with_a_trailing_slash_or_dot_component_is_refused() {
        // POSIX trailing-slash semantics make symlink_metadata("link/") follow
        // the link and report a real directory, so the raw operator string let a
        // symlinked root through and scanned the target. Python normalizes via
        // Path first and refuses every one of these forms.
        let dir = tempfile::tempdir().expect("temp dir");
        let real = dir.path().join("real");
        write(&real.join("a.txt"), b"clean text");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        for suffix in ["", "/", "/.", "//", "/./", "/.//", "/./."] {
            let raw = PathBuf::from(format!("{}{suffix}", link.display()));
            let error = match scan_one(&scanner(), &raw) {
                Err(error) => error,
                Ok(_) => panic!("symlinked root {raw:?} must be refused"),
            };
            assert!(error.contains("not a real directory"), "{raw:?}: {error}");
            // The refusal names the normalized link, never the resolved target:
            // scanning through it must not have happened.
            assert!(
                error.contains(&link.display().to_string()),
                "{raw:?}: {error}"
            );
            assert!(
                !error.contains(&real.display().to_string()),
                "{raw:?} resolved through the link: {error}"
            );
        }
    }

    #[test]
    fn a_real_root_with_a_trailing_slash_or_dot_component_is_still_scanned() {
        // The normalization must not turn a legitimate real directory into a
        // refusal: only the symlink case is refused.
        let dir = tempfile::tempdir().expect("temp dir");
        let real = dir.path().join("real");
        write(&real.join("a.txt"), b"clean fixture text\n");
        for suffix in ["", "/", "/.", "//", "/./"] {
            let raw = PathBuf::from(format!("{}{suffix}", real.display()));
            let report = scan_one(&scanner(), &raw).expect("real root must scan");
            assert!(report.passed, "{raw:?}");
            assert_eq!(report.root_reports[0].text_files_scanned, 1, "{raw:?}");
        }
    }

    #[test]
    fn reported_roots_are_normalized_like_python_str_path() {
        // Byte-comparability with the oracle's report: Python reports str(Path),
        // which drops a trailing separator and '.' components and collapses
        // redundant separators, while keeping '..' lexical.
        let dir = tempfile::tempdir().expect("temp dir");
        let real = dir.path().join("real");
        write(&real.join("a.txt"), b"clean");
        // ".." is kept LEXICALLY by pathlib, but the kernel still needs the
        // intermediate directory to exist to resolve it.
        fs::create_dir_all(real.join("a")).expect("mkdir");
        let cases: Vec<(String, String)> = vec![
            (format!("{}/", real.display()), real.display().to_string()),
            (format!("{}/.", real.display()), real.display().to_string()),
            (format!("{}//", real.display()), real.display().to_string()),
            (format!("{}/./", real.display()), real.display().to_string()),
            (
                format!("{}/a/../", real.display()),
                format!("{}/a/..", real.display()),
            ),
        ];
        for (raw, expected) in cases {
            let report = scan_one(&scanner(), &PathBuf::from(&raw)).expect("scan");
            assert_eq!(report.roots, vec![expected.clone()], "{raw:?}");
            assert_eq!(report.root_reports[0].root, expected, "{raw:?}");
            assert_eq!(
                report.document["roots"][0],
                expected.as_str(),
                "{raw:?}: document must carry the normalized root"
            );
        }
        // Relative and degenerate forms follow pathlib too.
        assert_eq!(normalize_root(Path::new("./clean")), PathBuf::from("clean"));
        assert_eq!(normalize_root(Path::new("")), PathBuf::from("."));
        assert_eq!(normalize_root(Path::new(".")), PathBuf::from("."));
        assert_eq!(normalize_root(Path::new("./")), PathBuf::from("."));
        assert_eq!(normalize_root(Path::new("a//b/./")), PathBuf::from("a/b"));
        assert_eq!(normalize_root(Path::new("/")), PathBuf::from("/"));
        assert_eq!(normalize_root(Path::new("///a//b")), PathBuf::from("/a/b"));
        // POSIX leaves exactly two leading slashes implementation-defined and
        // pathlib keeps them; three or more collapse.
        assert_eq!(normalize_root(Path::new("//a")), PathBuf::from("//a"));
        assert_eq!(normalize_root(Path::new("//")), PathBuf::from("//"));
        assert_eq!(normalize_root(Path::new("////a")), PathBuf::from("/a"));
        // Backslash is an ordinary character on POSIX, not a separator.
        assert_eq!(normalize_root(Path::new("a\\b")), PathBuf::from("a\\b"));
    }

    // ---- inventory: symlinks, non-regular, unreadable, NUL, non-UTF8 --------

    #[test]
    fn symlinked_directories_are_listed_but_never_descended() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        let outside = dir.path().join("outside");
        write(&root.join("clean.txt"), b"nothing to see");
        write(&outside.join("secret.txt"), b"sk-abcdefghijklmnopqrst");
        std::os::unix::fs::symlink(&outside, root.join("link")).expect("symlink");
        let report = scan_one(&scanner(), &root).expect("scan");
        assert!(report.passed, "symlinked dir contents must not be scanned");
        let link_entry = report
            .files
            .iter()
            .find(|e| e.path == "link")
            .expect("link entry");
        assert_eq!(link_entry.skipped, Some(SkipReason::Symlink));
        assert!(link_entry.sha256.is_none());
        assert!(
            !report.files.iter().any(|e| e.path.contains("secret")),
            "must never descend into the symlinked directory: {:?}",
            report.files
        );
    }

    #[test]
    fn symlinked_files_are_listed_but_never_read() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        let target = dir.path().join("target.txt");
        write(&target, b"sk-abcdefghijklmnopqrst");
        fs::create_dir_all(&root).expect("mkdir");
        std::os::unix::fs::symlink(&target, root.join("link.txt")).expect("symlink");
        let report = scan_one(&scanner(), &root).expect("scan");
        // The only entry is the symlink; the target's secret is never read, but
        // there is no inspectable text so coverage fails (never a clean scan).
        assert!(!report.coverage);
        assert!(!report.passed);
        assert!(report.findings.is_empty());
        let entry = report
            .files
            .iter()
            .find(|e| e.path == "link.txt")
            .expect("entry");
        assert_eq!(entry.skipped, Some(SkipReason::Symlink));
    }

    #[test]
    fn non_regular_files_are_inventoried_not_read() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        fs::create_dir_all(&root).expect("mkdir");
        write(&root.join("clean.txt"), b"clean");
        let socket = root.join("sock");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).expect("bind socket");
        let report = scan_one(&scanner(), &root).expect("scan");
        let entry = report
            .files
            .iter()
            .find(|e| e.path == "sock")
            .expect("socket entry");
        assert_eq!(entry.skipped, Some(SkipReason::NotRegular));
        assert!(entry.sha256.is_none());
        assert_eq!(report.root_reports[0].skipped_non_regular, 1);
        assert!(
            report.passed,
            "a clean text file plus a socket still passes"
        );
    }

    #[test]
    fn unreadable_files_are_recorded_and_fail_coverage() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        let secret = root.join("secret.txt");
        write(&secret, b"sk-abcdefghijklmnopqrst");
        write(&root.join("clean.txt"), b"clean");
        let mut perms = fs::metadata(&secret).expect("meta").permissions();
        perms.set_mode(0o000);
        fs::set_permissions(&secret, perms).expect("chmod");
        // If the restriction does not bite (e.g. running as root), skip.
        if fs::read(&secret).is_ok() {
            let mut restore = fs::metadata(&secret).expect("meta").permissions();
            restore.set_mode(0o644);
            let _ = fs::set_permissions(&secret, restore);
            return;
        }
        let report = scan_one(&scanner(), &root).expect("scan");
        let entry = report
            .files
            .iter()
            .find(|e| e.path == "secret.txt")
            .expect("entry");
        assert_eq!(entry.skipped, Some(SkipReason::UnreadableFile));
        assert!(entry.sha256.is_none());
        assert_eq!(report.root_reports[0].unreadable_paths, 1);
        assert!(!report.coverage, "an unreadable file must fail coverage");
        assert!(!report.passed);
        assert!(
            report.findings.is_empty(),
            "unreadable content is never scanned"
        );
        let mut restore = fs::metadata(&secret).expect("meta").permissions();
        restore.set_mode(0o644);
        fs::set_permissions(&secret, restore).expect("restore");
    }

    #[test]
    fn unreadable_directories_are_recorded_and_fail_coverage() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        let locked = root.join("locked");
        write(&locked.join("hidden.txt"), b"sk-abcdefghijklmnopqrst");
        write(&root.join("clean.txt"), b"clean");
        let mut perms = fs::metadata(&locked).expect("meta").permissions();
        perms.set_mode(0o000);
        fs::set_permissions(&locked, perms).expect("chmod");
        if fs::read_dir(&locked).is_ok() {
            let mut restore = fs::metadata(&locked).expect("meta").permissions();
            restore.set_mode(0o755);
            let _ = fs::set_permissions(&locked, restore);
            return;
        }
        let report = scan_one(&scanner(), &root).expect("scan");
        let entry = report
            .files
            .iter()
            .find(|e| e.path == "locked")
            .expect("entry");
        assert_eq!(entry.skipped, Some(SkipReason::UnreadableDirectory));
        assert_eq!(report.root_reports[0].unreadable_paths, 1);
        assert!(
            !report.coverage,
            "an unreadable directory must fail coverage"
        );
        assert!(!report.passed);
        assert!(
            !report.files.iter().any(|e| e.path.contains("hidden")),
            "must not descend into the unreadable directory"
        );
        let mut restore = fs::metadata(&locked).expect("meta").permissions();
        restore.set_mode(0o755);
        fs::set_permissions(&locked, restore).expect("restore");
    }

    #[test]
    fn an_unreadable_root_is_recorded_as_dot_and_fails_coverage() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        write(&root.join("sub/x.txt"), b"sk-abcdefghijklmnopqrst");
        let mut perms = fs::metadata(&root).expect("meta").permissions();
        perms.set_mode(0o000);
        fs::set_permissions(&root, perms).expect("chmod");
        if fs::read_dir(&root).is_ok() {
            let mut restore = fs::metadata(&root).expect("meta").permissions();
            restore.set_mode(0o755);
            let _ = fs::set_permissions(&root, restore);
            return;
        }
        // The root still stats as a real directory, so it is scanned and its
        // unreadable listing is inventoried as "." rather than refused.
        let report = scan_one(&scanner(), &root).expect("scan");
        assert_eq!(report.files.len(), 1);
        assert_eq!(report.files[0].path, ".");
        assert_eq!(
            report.files[0].skipped,
            Some(SkipReason::UnreadableDirectory)
        );
        assert!(!report.coverage);
        assert!(!report.passed);
        assert!(report.findings.is_empty());
        let mut restore = fs::metadata(&root).expect("meta").permissions();
        restore.set_mode(0o755);
        fs::set_permissions(&root, restore).expect("restore");
    }

    #[test]
    fn a_broken_symlink_is_inventoried_not_followed() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        write(&root.join("clean.txt"), b"clean");
        std::os::unix::fs::symlink(dir.path().join("no-such-target"), root.join("broken"))
            .expect("symlink");
        let report = scan_one(&scanner(), &root).expect("scan");
        let entry = report
            .files
            .iter()
            .find(|e| e.path == "broken")
            .expect("broken link entry");
        assert_eq!(entry.skipped, Some(SkipReason::Symlink));
        assert!(
            report.passed,
            "a dangling link is honest inventory, not a leak"
        );
    }

    #[test]
    fn nul_byte_files_are_inventoried_but_not_inspectable_text() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        // Valid UTF-8 with a NUL and a secret that must NOT be scanned.
        write(&root.join("nul.bin"), b"sk-abcdefghijklmnopqrst\x00tail");
        let report = scan_one(&scanner(), &root).expect("scan");
        let entry = report
            .files
            .iter()
            .find(|e| e.path == "nul.bin")
            .expect("entry");
        assert_eq!(entry.skipped, Some(SkipReason::NulBytes));
        assert!(
            entry.sha256.is_some(),
            "bytes were read, so the digest is recorded"
        );
        assert!(!entry.is_inspectable_text());
        assert!(
            report.findings.is_empty(),
            "NUL file content is never scanned"
        );
        assert!(!report.coverage, "a NUL-only root has no inspectable text");
        assert!(!report.passed);
    }

    #[test]
    fn non_utf8_files_are_inventoried_but_not_inspectable_text() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        write(
            &root.join("bad.bin"),
            b"\xff\xfe\x00sk-abcdefghijklmnopqrst",
        );
        let report = scan_one(&scanner(), &root).expect("scan");
        let entry = report
            .files
            .iter()
            .find(|e| e.path == "bad.bin")
            .expect("entry");
        assert_eq!(entry.skipped, Some(SkipReason::NotUtf8Text));
        assert!(entry.sha256.is_some());
        assert!(!entry.is_inspectable_text());
        assert!(report.findings.is_empty());
        assert!(!report.coverage);
    }

    #[test]
    fn a_zero_collected_run_is_not_evidence() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        fs::create_dir_all(&root).expect("mkdir");
        let report = scan_one(&scanner(), &root).expect("scan");
        assert_eq!(report.root_reports[0].text_files_scanned, 0);
        assert!(
            !report.coverage,
            "an empty root can never read as a clean scan"
        );
        assert!(!report.passed);
        assert!(report.findings.is_empty());
    }

    #[test]
    fn an_all_skipped_root_is_not_a_clean_scan() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        fs::create_dir_all(&root).expect("mkdir");
        let target = dir.path().join("target.txt");
        write(&target, b"clean");
        std::os::unix::fs::symlink(&target, root.join("only-link")).expect("symlink");
        let report = scan_one(&scanner(), &root).expect("scan");
        assert_eq!(report.root_reports[0].text_files_scanned, 0);
        assert!(!report.coverage);
        assert!(!report.passed);
    }

    #[test]
    fn a_clean_tree_passes_and_reports_coverage() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        write(&root.join("a.txt"), b"just some fixture text\n");
        write(
            &root.join("nested/b.txt"),
            b"/home/user is a generic placeholder\n",
        );
        let report = scan_one(&scanner(), &root).expect("scan");
        assert!(report.coverage);
        assert!(report.passed);
        assert!(report.findings.is_empty());
        assert_eq!(report.root_reports[0].text_files_scanned, 2);
        assert_eq!(report.root_reports[0].files_scanned, 2);
    }

    #[test]
    fn findings_carry_the_root_relative_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        write(&root.join("nested/leak.txt"), b"/home/alice\n");
        let report = scan_one(&scanner(), &root).expect("scan");
        assert!(!report.passed);
        let finding = report
            .findings
            .iter()
            .find(|f| f.rule == "home_path")
            .expect("finding");
        assert_eq!(finding.path.as_deref(), Some("nested/leak.txt"));
        assert_eq!(finding.line, 1);
    }

    #[test]
    fn multiple_roots_each_need_coverage() {
        let dir = tempfile::tempdir().expect("temp dir");
        let good = dir.path().join("good");
        let empty = dir.path().join("empty");
        write(&good.join("a.txt"), b"clean");
        fs::create_dir_all(&empty).expect("mkdir");
        let report = scanner()
            .scan(&[good.clone(), empty.clone()])
            .expect("scan");
        assert!(report.root_reports[0].coverage);
        assert!(!report.root_reports[1].coverage);
        assert!(
            !report.coverage,
            "overall coverage requires every root to cover"
        );
        assert!(!report.passed);
    }

    // ---- document schema ----------------------------------------------------

    #[test]
    fn output_schema_string_is_pinned() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        write(&root.join("a.txt"), b"clean");
        let report = scan_one(&scanner(), &root).expect("scan");
        assert_eq!(report.document["schema"], "kepik.fixture-scan/2");
        assert_eq!(SCHEMA, "kepik.fixture-scan/2");
        assert_eq!(report.document["signed"], false);
        assert_eq!(report.document["formal_gate_pass"], false);
        assert_eq!(
            report.document["limitations"]
                .as_array()
                .expect("array")
                .len(),
            7
        );
    }

    #[test]
    fn document_entry_and_finding_shapes_match_the_contract() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        write(&root.join("leak.txt"), b"/home/alice\n");
        write(&root.join("nul.bin"), b"\x00");
        let report = scan_one(&scanner(), &root).expect("scan");
        let files = report.document["files"].as_array().expect("array");
        let leak = files
            .iter()
            .find(|e| e["path"] == "leak.txt")
            .expect("leak entry");
        assert!(leak.get("sha256").is_some());
        assert!(leak.get("skipped").is_none());
        let nul = files
            .iter()
            .find(|e| e["path"] == "nul.bin")
            .expect("nul entry");
        assert_eq!(nul["skipped"], "nul_bytes");
        assert!(nul.get("sha256").is_some());
        let findings = report.document["findings"].as_array().expect("array");
        assert_eq!(findings[0]["path"], "leak.txt");
        assert_eq!(findings[0]["rule"], "home_path");
        assert_eq!(findings[0]["line"], 1);
        assert!(findings[0].get("match_sha256").is_some());
        // The matched text must never appear anywhere in the document.
        let serialized = serde_json::to_string(&report.document).expect("json");
        assert!(
            !serialized.contains("/home/alice"),
            "document echoed the leak"
        );
    }

    // ---- CLI refusals and report writing -----------------------------------

    #[test]
    fn missing_root_argument_is_a_usage_error() {
        let error = run(&[]).expect_err("no --root must be a usage error");
        assert!(error.0.contains("--root"), "{error}");
    }

    #[test]
    fn a_root_flag_without_a_value_is_a_usage_error() {
        let error = run(&["--root".to_string()]).expect_err("dangling --root");
        assert!(error.0.contains("--root"), "{error}");
    }

    #[test]
    fn an_unknown_argument_is_a_usage_error_naming_it() {
        let error = run(&["--bogus".to_string()]).expect_err("unknown flag");
        assert!(error.0.contains("--bogus"), "{error}");
    }

    #[test]
    fn an_empty_root_argument_is_not_the_current_directory() {
        // Python's Path("") silently meant the cwd; we refuse it outright.
        let error = run(&["--root".to_string(), String::new()]).expect_err("empty root");
        assert!(error.0.contains("empty"), "{error}");
    }

    #[test]
    fn a_report_inside_the_repository_is_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        write(&root.join("a.txt"), b"clean");
        let inside = repo_root().join("fixture-scan-report-must-not-exist.json");
        let error = run(&[
            "--root".to_string(),
            root.display().to_string(),
            "--report".to_string(),
            inside.display().to_string(),
        ])
        .expect_err("report inside repo must be refused");
        assert!(error.0.contains("outside the repository"), "{error}");
        assert!(!inside.exists(), "no report may be written inside the repo");
    }

    #[test]
    fn a_report_through_a_symlink_into_the_repo_with_an_absent_tail_is_refused() {
        // Module-level control for the shared guard: the report's parent does not
        // exist yet, so containment must be decided by resolving the NEAREST
        // EXISTING ANCESTOR (the symlink) and re-appending the absent tail. An
        // un-canonicalized fallback let this through and the tool would then
        // create the directory inside the repository.
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        write(&root.join("a.txt"), b"clean");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside).expect("mkdir");
        let link = outside.join("into-repo");
        std::os::unix::fs::symlink(repo_root(), &link).expect("symlink");
        let absent = link.join("absent-dir");
        let report_path = absent.join("report.json");
        let error = run(&[
            "--root".to_string(),
            root.display().to_string(),
            "--report".to_string(),
            report_path.display().to_string(),
        ])
        .expect_err("a symlink into the repo with an absent tail must be refused");
        assert!(error.0.contains("outside the repository"), "{error}");
        assert!(
            error.0.contains(&report_path.display().to_string()),
            "the refusal must name the offending report path: {error}"
        );
        assert!(
            !absent.exists(),
            "no directory may be created inside the repository"
        );
        assert!(!report_path.exists(), "no report may be written");
    }

    #[test]
    fn an_option_shaped_value_is_not_consumed_as_a_path() {
        // argparse refuses "--root --report" rather than taking "--report" as the
        // root. Consuming it silently contradicted the claim that argument
        // acceptance is unchanged.
        for flag in ["--root", "--report"] {
            let error = run(&[flag.to_string(), "--report".to_string()])
                .expect_err("an option-shaped value must be refused");
            assert!(error.0.contains(flag), "{error}");
            assert!(error.0.contains("option-shaped"), "{error}");
            assert!(error.0.contains("--report"), "{error}");
        }
        // A single dash and a leading-dash path written inline are still values.
        let error = run(&["--root".to_string(), "-".to_string()])
            .expect_err("a bare dash is a path, and this one does not exist");
        assert!(error.0.contains("not a real directory"), "{error}");
        let error = run(&["--root=-no-such-dir".to_string()])
            .expect_err("an inline leading-dash path is accepted as a path");
        assert!(error.0.contains("not a real directory"), "{error}");
        assert!(error.0.contains("-no-such-dir"), "{error}");
    }

    #[test]
    fn a_clean_scan_returns_ok_and_writes_an_exclusive_report() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        write(&root.join("a.txt"), b"clean fixture text\n");
        let report_path = dir.path().join("report.json");
        let code = run(&[
            "--root".to_string(),
            root.display().to_string(),
            "--report".to_string(),
            report_path.display().to_string(),
        ])
        .expect("clean run");
        assert_eq!(code, ExitCode::Ok);
        let written = fs::read(&report_path).expect("report written");
        let value: Value = serde_json::from_slice(&written).expect("valid json");
        assert_eq!(value["schema"], "kepik.fixture-scan/2");
        assert_eq!(value["passed"], true);
        assert!(written.ends_with(b"\n"));
    }

    #[test]
    fn a_leak_returns_findings_exit_code() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        write(&root.join("leak.txt"), b"/home/alice\n");
        let code = run(&["--root".to_string(), root.display().to_string()]).expect("run");
        assert_eq!(code, ExitCode::Findings);
    }

    #[test]
    fn a_second_report_write_is_refused_and_the_first_bytes_survive() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        write(&root.join("a.txt"), b"clean");
        let report_path = dir.path().join("report.json");
        let argv = vec![
            "--root".to_string(),
            root.display().to_string(),
            "--report".to_string(),
            report_path.display().to_string(),
        ];
        run(&argv).expect("first run");
        let first = fs::read(&report_path).expect("first report");
        let error = run(&argv).expect_err("second write must be refused");
        assert!(error.0.contains("already exists"), "{error}");
        assert_eq!(
            fs::read(&report_path).expect("read"),
            first,
            "first report must survive"
        );
    }

    #[test]
    fn a_failed_report_write_leaves_no_partial_report() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        write(&root.join("a.txt"), b"clean");
        // The report's parent is a regular file, so create_dir_all fails before
        // any report file is created: no partial report may remain.
        let blocker = dir.path().join("blocker");
        write(&blocker, b"not a directory");
        let report_path = blocker.join("report.json");
        let error = run(&[
            "--root".to_string(),
            root.display().to_string(),
            "--report".to_string(),
            report_path.display().to_string(),
        ])
        .expect_err("write must fail");
        assert!(error.0.contains("fixture scan report"), "{error}");
        assert!(!report_path.exists(), "no partial report may remain");
        assert_eq!(fs::read(&blocker).expect("read"), b"not a directory");
    }

    #[test]
    fn a_partial_report_is_only_removed_when_this_run_wrote_its_bytes() {
        let payload = b"{\n  \"schema\": \"kepik.fixture-scan/2\"\n}\n";
        // A truncated prefix of our own payload, newly created: safe to remove.
        assert!(owns_partial_report(
            false,
            Some(b"{\n  \"schema\""),
            payload
        ));
        // Nothing on disk: nothing to remove.
        assert!(!owns_partial_report(false, None, payload));
        // A pre-existing report is never removed, even if it looks partial.
        assert!(!owns_partial_report(
            true,
            Some(b"{\n  \"schema\""),
            payload
        ));
        // A complete file is not a partial write.
        assert!(!owns_partial_report(false, Some(payload), payload));
        // Bytes from a CONCURRENT writer must never be deleted: they are not a
        // prefix of our payload, so they are someone else's evidence.
        assert!(!owns_partial_report(
            false,
            Some(b"{\n  \"schema\": \"other-run\"\n}\n"),
            payload
        ));
    }

    /// End-to-end counterpart of the predicate test above: drive `write_report`
    /// through a REAL truncated write and assert the partial file is gone.
    ///
    /// `RLIMIT_FSIZE` is process-wide, so setting it here would truncate a
    /// concurrently-running sibling test's file. The failing write therefore runs
    /// in a CHILD process with its own limit: `ulimit -f 0` makes `write_all` fail
    /// with `EFBIG` after the exclusive create, and `trap '' XFSZ` ignores
    /// `SIGXFSZ` (an ignored disposition survives `exec`) so the child reports the
    /// error instead of dying by signal.
    #[test]
    fn a_truncated_report_write_is_removed_end_to_end() {
        const MARKER: &str = "fixture_scan_truncated_write_child_assertions_passed";
        if std::env::var_os("KEPIK_FIXTURE_SCAN_TRUNCATED_CHILD").is_some() {
            let dir = tempfile::tempdir().expect("temp dir");
            let path = dir.path().join("report.json");
            let document = json!({"schema": SCHEMA, "passed": true});
            let error = write_report(&path, &document)
                .expect_err("a zero file-size limit must fail the write");
            assert!(error.0.contains("fixture scan report"), "{error}");
            assert!(
                error.0.contains("cannot write"),
                "the failure must be the write, not the create: {error}"
            );
            assert!(
                !path.exists(),
                "the truncated report this run created must be removed"
            );
            // Printed only after every assertion above passed, so the parent can
            // tell a real run from a child that executed zero tests.
            eprintln!("{MARKER}");
            return;
        }
        let exe = std::env::current_exe().expect("test executable");
        // libtest names omit the crate prefix that module_path!() includes; using
        // the prefixed name with --exact silently runs ZERO tests and exits 0.
        let module = module_path!();
        let without_crate = module
            .split_once("::")
            .map(|(_, rest)| rest)
            .unwrap_or(module);
        let name = format!("{without_crate}::a_truncated_report_write_is_removed_end_to_end");
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg("ulimit -f 0; trap '' XFSZ; exec \"$0\" --exact \"$1\" --nocapture")
            .arg(&exe)
            .arg(&name)
            .env("KEPIK_FIXTURE_SCAN_TRUNCATED_CHILD", "1")
            .output()
            .expect("spawn the isolated child");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "child failed: {stderr}");
        assert!(
            stderr.contains(MARKER),
            "the child did not run the truncated-write assertions: {stderr}"
        );
    }

    #[test]
    fn a_preexisting_report_is_never_deleted_by_a_failed_write() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("root");
        write(&root.join("a.txt"), b"clean");
        let report_path = dir.path().join("report.json");
        write(&report_path, b"{\"earlier\": \"stronger evidence\"}\n");
        let error = run(&[
            "--root".to_string(),
            root.display().to_string(),
            "--report".to_string(),
            report_path.display().to_string(),
        ])
        .expect_err("replacement must be refused");
        assert!(error.0.contains("already exists"), "{error}");
        assert_eq!(
            fs::read(&report_path).expect("read"),
            b"{\"earlier\": \"stronger evidence\"}\n",
            "an earlier report must survive a refused replacement"
        );
    }

    #[test]
    fn help_is_available_without_a_root() {
        let code = run(&["--help".to_string()]).expect("help");
        assert_eq!(code, ExitCode::Ok);
    }

    #[test]
    fn subcommands_exposes_fixture_scan() {
        let commands = subcommands();
        assert!(commands.iter().any(|(name, _)| *name == "fixture-scan"));
    }
}

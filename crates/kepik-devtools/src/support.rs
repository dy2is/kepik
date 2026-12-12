//! Shared primitives for the evidence tools.
//!
//! Each helper exists because at least four tools needed it and a per-tool copy
//! would have drifted. Nothing here is a policy decision: policy lives in the
//! tool that owns it.
//!
//! Ported tools reach for these before writing their own helper. If a helper you
//! need is missing, add it here with a test rather than inlining a private copy:
//! a second sha256, a second exclusive-create writer or a second glob translator
//! is the additive sprawl this port exists to remove.

use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

/// A fail-closed tool error. The message is the whole diagnosis the operator
/// gets, so it must name the offending path or field, never just "invalid".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolError(pub String);

impl ToolError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    /// `context: detail` — the shape every tool's messages use, so a failure
    /// can be grepped by its stable leading context.
    pub fn at(context: &str, detail: impl std::fmt::Display) -> Self {
        Self(format!("{context}: {detail}"))
    }
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ToolError {}

impl From<io::Error> for ToolError {
    fn from(error: io::Error) -> Self {
        Self(error.to_string())
    }
}

pub type ToolResult<T> = Result<T, ToolError>;

/// One entry in a module's `subcommands()` list.
///
/// The alias exists so the contract signature does not trip
/// `clippy::type_complexity` in every module that declares it. It is the SAME
/// type, not a weakened or erased one: the registry still stores a plain
/// function pointer per subcommand.
pub type Subcommand = (&'static str, fn(&[String]) -> ToolResult<ExitCode>);

/// Trim the way Python's `str.strip()` does.
///
/// Rust's `str::trim` uses Unicode `White_Space`, which excludes the C0
/// separators U+001C..U+001F. Python's `str.isspace()` includes them, so a field
/// consisting only of `\x1c` is blank to Python and non-blank to `trim`. A
/// validator that used `trim` would accept a control-character-only `reason` or
/// `category` that the Python tool refused — a real bypass, proven by a reviewer
/// against the release-policy classifier.
pub fn py_strip(text: &str) -> &str {
    text.trim_matches(is_py_space)
}

/// Python `str.isspace()` semantics for a single character.
pub fn is_py_space(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '\u{1c}'..='\u{1f}')
}

/// Regex spelling of Python's `\s`.
///
/// The `regex` crate's `\s` is Unicode `White_Space` and EXCLUDES U+001C..U+001F,
/// which Python's `re` includes. A pattern that matches Python's `\s` and is
/// used on a trust boundary must be built from this class, or a separator-padded
/// claim evades it — proven end-to-end: `decision:\x1cPASS` passed a scan whose
/// pattern used `\s`.
pub const PY_SPACE_CLASS: &str = r"\s\x1c-\x1f";

/// Process exit codes shared by every tool. `Findings` is distinct from
/// `Usage` on purpose: a scanner that found a leak and a scanner invoked wrong
/// are different incidents with different responses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitCode {
    Ok = 0,
    Findings = 1,
    Usage = 2,
}

impl ExitCode {
    pub fn code(self) -> i32 {
        self as i32
    }
}

/// The repository root, resolved from this crate's manifest directory.
///
/// Compile-time resolution keeps tools worktree-safe: a tool run from a linked
/// worktree inspects that worktree, never a sibling checkout.
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/<name> always has a grandparent")
        .to_path_buf()
}

/// Lowercase hex sha256 of exact bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex(&hasher.finalize())
}

/// Lowercase hex sha256 of a file's exact bytes, streamed so large artifacts do
/// not need to fit in memory.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[usize::from(byte >> 4)] as char);
        out.push(DIGITS[usize::from(byte & 0x0f)] as char);
    }
    out
}

/// Write a file that must not already exist.
///
/// `create_new` is the whole point: evidence files are immutable once written,
/// so a re-run either produces a new path or fails loudly. Silently replacing a
/// summary would let a later, weaker run overwrite an earlier, stronger one.
pub fn write_new_file(path: &Path, contents: &[u8]) -> ToolResult<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|error| {
                ToolError::at(&format!("cannot create {}", parent.display()), error)
            })?;
        }
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                ToolError::at(
                    &path.display().to_string(),
                    "already exists; evidence is written once and never replaced",
                )
            } else {
                ToolError::at(&format!("cannot create {}", path.display()), error)
            }
        })?;
    // Partial writes are the failure that matters here: a truncated evidence
    // file that still parses as JSON would be read as a weaker real result.
    file.write_all(contents)
        .map_err(|error| ToolError::at(&format!("cannot write {}", path.display()), error))?;
    file.sync_all()
        .map_err(|error| ToolError::at(&format!("cannot flush {}", path.display()), error))
}

/// Pretty JSON with a trailing newline — the byte shape the Python tools wrote,
/// kept so existing reviewers' diffs and digests stay comparable.
pub fn pretty_json(value: &serde_json::Value) -> Vec<u8> {
    let mut text = serde_json::to_string_pretty(value).unwrap_or_else(|_| "null".into());
    text.push('\n');
    text.into_bytes()
}

pub fn read_json(path: &Path) -> ToolResult<serde_json::Value> {
    let text = fs::read_to_string(path)
        .map_err(|error| ToolError::at(&format!("cannot read {}", path.display()), error))?;
    serde_json::from_str(&text)
        .map_err(|error| ToolError::at(&format!("invalid JSON in {}", path.display()), error))
}

/// `{"file": name, "sha256": hex}` — the identity block every evidence summary
/// embeds for an input it only hashes and never copies.
pub fn file_evidence(path: &Path) -> ToolResult<serde_json::Value> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| ToolError::at(&path.display().to_string(), "has no file name"))?;
    let digest = sha256_file(path)
        .map_err(|error| ToolError::at(&format!("cannot hash {}", path.display()), error))?;
    Ok(serde_json::json!({"file": name, "sha256": digest}))
}

/// Refuse an output path inside the repository.
///
/// Evidence that lands in the worktree is evidence the next commit can rewrite;
/// it also means a tool run mutates the tree it is measuring.
///
/// The output's parent usually does not exist yet — that is the normal case for
/// a fresh evidence run — so containment cannot be decided by canonicalizing the
/// parent alone. This resolves the NEAREST EXISTING ANCESTOR and re-appends the
/// missing tail, which keeps a symlink in the existing part resolved. An earlier
/// version fell back to an un-canonicalized grandparent when the parent was
/// absent; a reviewer proved that let `<link-into-repo>/absent/report.json`
/// through, and the tool would then create the directory inside the repository.
pub fn refuse_output_inside_repo(root: &Path, output: &Path) -> ToolResult<()> {
    let resolved_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let absolute_output = if output.is_absolute() {
        output.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| ToolError::at("cannot resolve working directory", error))?
            .join(output)
    };
    let resolved_output = resolve_with_absent_tail(&absolute_output);
    if resolved_output.starts_with(&resolved_root) {
        return Err(ToolError::at(
            &output.display().to_string(),
            "evidence output must stay outside the repository",
        ));
    }
    Ok(())
}

/// Canonicalize `path` the way the OS resolves it: one component at a time,
/// following symlinks as they are encountered, and applying `..` to the
/// ALREADY-RESOLVED prefix.
///
/// This ordering is the whole point. Two wrong designs were tried and each left
/// a hole a reviewer reproduced end-to-end:
///
/// * Canonicalizing only the nearest existing ancestor leaves a symlink in an
///   absent tail unresolved, so `<link-into-repo>/absent/report.json` was
///   allowed and the tool created that directory inside the repository.
/// * Popping `..` LEXICALLY first is worse: `link/../pwned.json` erases the
///   `link` component before it is ever resolved, while `write_new_file` follows
///   `link/..` PHYSICALLY into the repo. The guard then allowed a write it was
///   supposed to refuse.
///
/// `link/..` must mean "the parent of link's TARGET", which is what the kernel
/// does. Resolving each component before applying `..` reproduces that.
fn resolve_with_absent_tail(path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::RootDir => resolved.push("/"),
            std::path::Component::Prefix(prefix) => resolved.push(prefix.as_os_str()),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                // The prefix is already physical: every Normal component below
                // is resolved as it is pushed, so popping here pops the
                // TARGET's parent, exactly as the kernel does. Resolving again
                // before the pop was tried and is redundant — a mutation
                // removing it changed no test outcome.
                resolved.pop();
            }
            std::path::Component::Normal(name) => {
                resolved.push(name);
                // Follow the link now, so a later `..` pops the TARGET's parent.
                if let Ok(real) = resolved.canonicalize() {
                    resolved = real;
                }
            }
        }
    }
    resolved
}

/// Read all of stdin as UTF-8. Tools that consume a stream never fall back to a
/// file or to discovery: the operator chose the bytes.
pub fn read_stdin_utf8() -> io::Result<String> {
    let mut buffer = String::new();
    io::stdin().read_to_string(&mut buffer)?;
    Ok(buffer)
}

/// Run `git` with an argument list and return its stdout as text.
///
/// Arguments are passed as a vector, never through a shell: no tool in this
/// crate interpolates an operator string into a command line. A nonzero exit
/// is an error carrying git's own stderr, so the operator sees the real cause
/// rather than a generic "git failed".
pub fn git_output(root: &Path, args: &[&str]) -> ToolResult<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .map_err(|error| ToolError::at("cannot run git", error))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(ToolError::at(
            &format!("git {}", args.join(" ")),
            if stderr.is_empty() {
                format!("exit {}", output.status.code().unwrap_or(-1))
            } else {
                stderr
            },
        ));
    }
    String::from_utf8(output.stdout)
        .map_err(|error| ToolError::at("git output is not UTF-8", error))
}

/// Paths git tracks under `root`, as repo-relative slash-separated strings.
///
/// `-z` is mandatory: a newline-separated listing silently mangles any path
/// containing a newline or a quoted escape, which is exactly the shape a
/// hostile fixture would use to escape classification.
pub fn git_tracked_files(root: &Path) -> ToolResult<Vec<String>> {
    let raw = git_output(root, &["ls-files", "-z"])?;
    Ok(raw
        .split('\0')
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect())
}

/// One entry in a directory traversal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkEntry {
    /// `root`-relative, slash-separated. The root itself is `""`.
    pub path: String,
    pub kind: WalkKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkKind {
    File,
    Directory,
    Symlink,
    /// FIFO, socket, device — inventoried, never read.
    Other,
}

/// Every entry under `root`, INCLUDING directories, sorted by path.
///
/// Directories matter: a state-isolation fingerprint built only from files is
/// blind to a `chmod` on a directory, or to the creation/removal of an empty
/// one. A reviewer proved that a rehearsal could report "metadata unchanged"
/// after a sibling directory's mode changed.
///
/// Symlinks are returned as entries and never followed, so a checked-in link
/// cannot pull an unrelated tree (or a live home) into a scan that claims to
/// cover only the fixture corpus.
pub fn walk_entries(root: &Path) -> ToolResult<Vec<WalkEntry>> {
    fn descend(directory: &Path, prefix: &str, out: &mut Vec<WalkEntry>) -> ToolResult<()> {
        let entries = fs::read_dir(directory).map_err(|error| {
            ToolError::at(&format!("cannot read {}", directory.display()), error)
        })?;
        for entry in entries {
            let entry = entry.map_err(|error| {
                ToolError::at(&format!("cannot read {}", directory.display()), error)
            })?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let file_type = entry.file_type().map_err(|error| {
                ToolError::at(&format!("cannot stat {}", entry.path().display()), error)
            })?;
            let kind = if file_type.is_symlink() {
                WalkKind::Symlink
            } else if file_type.is_dir() {
                WalkKind::Directory
            } else if file_type.is_file() {
                WalkKind::File
            } else {
                WalkKind::Other
            };
            out.push(WalkEntry {
                path: relative.clone(),
                kind,
            });
            if kind == WalkKind::Directory {
                descend(&entry.path(), &relative, out)?;
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    descend(root, "", &mut out)?;
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// Every non-directory entry under `root`, as `root`-relative slash paths,
/// sorted. A thin view over [`walk_entries`], so there is ONE traversal.
pub fn walk_files(root: &Path) -> ToolResult<Vec<String>> {
    Ok(walk_entries(root)?
        .into_iter()
        .filter(|entry| entry.kind != WalkKind::Directory)
        .map(|entry| entry.path)
        .collect())
}

/// Translate a path glob into an anchored regex.
///
/// `*` matches within one path segment, `**` matches any characters including
/// separators, and a `**/` prefix also matches zero directories so `**/x`
/// covers a root-level `x`. The translation is explicit rather than delegated
/// to a globbing crate whose `**` and leading-dot behaviour differs, so release
/// classification stays byte-stable across tool versions.
pub fn glob_regex(pattern: &str) -> ToolResult<regex::Regex> {
    let mut pattern = pattern.trim();
    if let Some(stripped) = pattern.strip_prefix("./") {
        pattern = stripped;
    }
    if pattern.is_empty() {
        return Err(ToolError::new("empty glob pattern"));
    }
    // Iterate characters, not bytes: a non-ASCII path segment must survive the
    // translation intact instead of being split into invalid UTF-8 fragments.
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::from("^");
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '*' => {
                if chars.get(index + 1) == Some(&'*') {
                    if chars.get(index + 2) == Some(&'/') {
                        out.push_str("(?:.*/)?");
                        index += 3;
                    } else {
                        out.push_str(".*");
                        index += 2;
                    }
                } else {
                    out.push_str("[^/]*");
                    index += 1;
                }
            }
            '?' => {
                out.push_str("[^/]");
                index += 1;
            }
            ch => {
                if "\\.^$|()[]{}+".contains(ch) {
                    out.push('\\');
                }
                out.push(ch);
                index += 1;
            }
        }
    }
    out.push('$');
    regex::Regex::new(&out)
        .map_err(|error| ToolError::at(&format!("invalid glob {pattern:?}"), error))
}

/// Nonnegative decimal integer, ASCII digits only.
///
/// `str::parse::<u64>` accepts a leading `+` and Rust's `char::is_numeric`
/// accepts non-ASCII digits; an evidence counter written as `٣` or `+3` must be
/// refused, not silently read as 3.
pub fn ascii_decimal(raw: &str) -> Option<u64> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn file_digest_equals_byte_digest() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("payload.bin");
        let payload = vec![0u8; 700 * 1024];
        fs::write(&path, &payload).expect("write");
        // 700 KiB straddles the 256 KiB streaming buffer on purpose: a digest
        // that dropped a tail chunk would still pass a one-shot comparison.
        assert_eq!(sha256_file(&path).expect("digest"), sha256_hex(&payload));
    }

    #[test]
    fn second_write_is_refused_and_first_bytes_survive() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("summary.json");
        write_new_file(&path, b"first\n").expect("first write");
        let error = write_new_file(&path, b"second\n").expect_err("replacement must be refused");
        assert!(error.0.contains("already exists"), "{error}");
        assert_eq!(fs::read(&path).expect("read"), b"first\n");
    }

    #[test]
    fn output_inside_repo_is_refused_and_outside_is_allowed() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("repo");
        let inside = root.join("evidence");
        let outside = dir.path().join("evidence");
        fs::create_dir_all(&inside).expect("mkdir");
        fs::create_dir_all(&outside).expect("mkdir");
        assert!(refuse_output_inside_repo(&root, &inside.join("report.json")).is_err());
        assert!(refuse_output_inside_repo(&root, &outside.join("report.json")).is_ok());
    }

    #[test]
    fn sibling_prefix_is_not_inside_the_repo() {
        // A plain string prefix test would call `/tmp/repo-earlier` a child of
        // `/tmp/repo`. Component-wise containment must reject that.
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("repo");
        let sibling = dir.path().join("repo-earlier");
        fs::create_dir_all(&root).expect("mkdir");
        fs::create_dir_all(&sibling).expect("mkdir");
        assert!(refuse_output_inside_repo(&root, &sibling.join("report.json")).is_ok());
    }

    #[test]
    fn a_symlink_into_the_repo_is_refused_even_with_an_absent_tail() {
        // The bypass a reviewer proved: when the output's parent does not exist,
        // falling back to an UN-canonicalized ancestor leaves the symlink
        // unresolved, so `<link-into-repo>/absent/report.json` was allowed and
        // the tool would then create the directory inside the repository.
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("repo");
        fs::create_dir_all(&root).expect("mkdir");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside).expect("mkdir");
        let link = outside.join("into-repo");
        std::os::unix::fs::symlink(&root, &link).expect("symlink");
        let error = refuse_output_inside_repo(&root, &link.join("absent").join("report.json"))
            .expect_err("a symlink into the repo must be refused even with an absent tail");
        assert!(error.0.contains("outside the repository"), "{error}");
    }

    #[test]
    fn a_deeply_absent_tail_under_a_symlink_is_still_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("repo");
        fs::create_dir_all(&root).expect("mkdir");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside).expect("mkdir");
        let link = outside.join("into-repo");
        std::os::unix::fs::symlink(&root, &link).expect("symlink");
        let deep = link.join("a").join("b").join("c").join("report.json");
        let error = refuse_output_inside_repo(&root, &deep)
            .expect_err("a deep absent tail under a symlink into the repo must be refused");
        assert!(error.0.contains("outside the repository"), "{error}");
    }

    #[test]
    fn an_absent_tail_outside_the_repo_is_still_allowed() {
        // The fix must not turn every not-yet-created output directory into a
        // refusal: that is the normal case for a fresh evidence run.
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("repo");
        fs::create_dir_all(&root).expect("mkdir");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside).expect("mkdir");
        let fresh = outside.join("new-run").join("deeper").join("report.json");
        assert!(refuse_output_inside_repo(&root, &fresh).is_ok());
    }

    #[test]
    fn py_strip_treats_c0_separators_as_blank_where_trim_does_not() {
        // The proven bypass: a policy field of only U+001C is blank to Python's
        // str.strip() and non-blank to Rust's str::trim(), so a validator using
        // trim accepted a control-character-only reason the Python tool refused.
        for raw in ["\u{1c}", "\u{1d}", "\u{1e}", "\u{1f}", " \u{1c}\t "] {
            assert_eq!(py_strip(raw), "", "{raw:?} must strip to empty");
            assert!(
                !raw.trim().is_empty(),
                "{raw:?}: trim disagrees, as expected"
            );
        }
        assert_eq!(py_strip("  reason  "), "reason");
        assert_eq!(py_strip("reason"), "reason");
        assert_eq!(py_strip(""), "");
        // A non-breaking space is Unicode whitespace in both languages.
        assert_eq!(py_strip("\u{a0}x\u{a0}"), "x");
        // U+0085 (NEL) is space in Python; U+200B (zero-width) is not, in either.
        assert_eq!(py_strip("\u{85}"), "");
        assert_eq!(py_strip("\u{200b}"), "\u{200b}");
    }

    #[test]
    fn pretty_json_ends_with_exactly_one_newline() {
        let bytes = pretty_json(&serde_json::json!({"a": 1}));
        let text = String::from_utf8(bytes).expect("utf8");
        assert!(text.ends_with("}\n"), "{text:?}");
        assert!(!text.ends_with("\n\n"), "{text:?}");
    }

    #[test]
    fn glob_star_stays_inside_one_segment_and_double_star_crosses() {
        let single = glob_regex("scripts/*.py").expect("glob");
        assert!(single.is_match("scripts/a.py"));
        assert!(!single.is_match("scripts/nested/a.py"));
        let double = glob_regex("crates/**").expect("glob");
        assert!(double.is_match("crates/kepik-core/src/lib.rs"));
        assert!(!double.is_match("crates-extra/lib.rs"));
    }

    #[test]
    fn glob_double_star_slash_also_matches_zero_directories() {
        let pattern = glob_regex("**/manifest.json").expect("glob");
        assert!(pattern.is_match("manifest.json"));
        assert!(pattern.is_match("a/b/manifest.json"));
        assert!(!pattern.is_match("a/manifest.json.bak"));
    }

    #[test]
    fn glob_metacharacters_are_literal_and_empty_is_refused() {
        let pattern = glob_regex("a.b+c").expect("glob");
        assert!(pattern.is_match("a.b+c"));
        assert!(!pattern.is_match("axbbc"));
        let error = glob_regex("   ").expect_err("a blank glob must be refused");
        assert!(error.0.contains("empty glob pattern"), "{error}");
    }

    #[test]
    fn parent_dir_after_a_symlink_resolves_the_targets_parent_not_the_links() {
        // The bypass a reviewer proved against the LEXICAL-pop design:
        // `link/../pwned.json` popped `link` before it was resolved, while
        // write_new_file followed `link/..` physically into the repo. The guard
        // allowed a write inside the repository. `..` must mean the parent of
        // the link's TARGET.
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("repo");
        let sub = root.join("sub");
        fs::create_dir_all(&sub).expect("mkdir");
        let area = dir.path().join("area");
        fs::create_dir_all(&area).expect("mkdir");
        let link = area.join("link");
        std::os::unix::fs::symlink(&sub, &link).expect("symlink");

        // link -> repo/sub, so `link/..` is repo and `link/./..` is repo too.
        for tail in [vec!["..", "pwned.json"], vec![".", "..", "pwned.json"]] {
            let mut candidate = link.clone();
            for part in &tail {
                candidate = candidate.join(part);
            }
            let error = refuse_output_inside_repo(&root, &candidate)
                .expect_err("`..` after a symlink must resolve the target's parent");
            assert!(
                error.0.contains("outside the repository"),
                "{candidate:?}: {error}"
            );
        }

        // Two levels up escapes ABOVE the repo, so it must be ALLOWED. A guard
        // that refused every `..` after a symlink would be wrong in the other
        // direction, and would break legitimate output paths.
        let above = link.join("..").join("..").join("report.json");
        assert!(
            refuse_output_inside_repo(&root, &above).is_ok(),
            "link/../.. resolves above the repo and must stay allowed"
        );
    }

    #[test]
    fn parent_dir_through_an_absent_component_still_lands_where_the_os_would() {
        // The case the lexical normalization was ADDED for, and which the
        // earlier test did not actually cover: its intermediate directory
        // existed, so physical canonicalization refused it either way and the
        // normalization could be deleted without any test failing.
        //
        // Here the intermediate does NOT exist. `nonexistent/..` resolves to
        // `area` for the OS, so `area/nonexistent/../repo/x` is NOT inside the
        // repo and must be allowed — while `area/nonexistent/../area/repo/x`
        // style paths that do land inside must be refused.
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("repo");
        fs::create_dir_all(&root).expect("mkdir");
        let area = dir.path().join("area");
        fs::create_dir_all(&area).expect("mkdir");

        // Lands in `area`, outside the repo: allowed.
        let outside = area.join("nonexistent").join("..").join("report.json");
        assert!(refuse_output_inside_repo(&root, &outside).is_ok());

        // Lands INSIDE the repo through an absent intermediate: refused. A
        // guard that gave up when a component was missing would allow this.
        let inside = area
            .join("nonexistent")
            .join("..")
            .join("..")
            .join(root.file_name().expect("name"))
            .join("report.json");
        let error = refuse_output_inside_repo(&root, &inside)
            .expect_err("an absent intermediate must not hide a destination inside the repo");
        assert!(error.0.contains("outside the repository"), "{error}");
    }

    #[test]
    fn counters_accept_ascii_digits_only() {
        assert_eq!(ascii_decimal("0"), Some(0));
        assert_eq!(ascii_decimal("12"), Some(12));
        // A leading plus, a sign, whitespace, a non-ASCII digit and an empty
        // string are all refused: an evidence counter is not a Rust integer.
        for raw in ["+3", "-1", " 3", "3 ", "٣", "", "3.0", "1e3"] {
            assert_eq!(ascii_decimal(raw), None, "{raw:?} must be refused");
        }
    }

    #[test]
    fn walk_entries_includes_directories_so_a_mode_change_is_visible() {
        // A fingerprint built only from files is blind to a chmod on a
        // directory and to the creation of an empty one. A reviewer proved a
        // rehearsal reported "metadata unchanged" after exactly that.
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("tree");
        fs::create_dir_all(root.join("nested")).expect("mkdir");
        fs::create_dir_all(root.join("empty")).expect("mkdir");
        fs::write(root.join("nested/a.txt"), b"a").expect("write");
        let entries = walk_entries(&root).expect("walk");
        let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, vec!["empty", "nested", "nested/a.txt"]);
        let nested = entries.iter().find(|e| e.path == "nested").expect("nested");
        assert_eq!(nested.kind, WalkKind::Directory);
        // walk_files is the same traversal with directories filtered out.
        assert_eq!(walk_files(&root).expect("files"), vec!["nested/a.txt"]);
    }

    #[test]
    fn walk_lists_symlinks_without_following_them() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("tree");
        let outside = dir.path().join("outside");
        fs::create_dir_all(root.join("nested")).expect("mkdir");
        fs::create_dir_all(&outside).expect("mkdir");
        fs::write(root.join("nested/a.txt"), b"a").expect("write");
        fs::write(outside.join("secret.txt"), b"s").expect("write");
        std::os::unix::fs::symlink(&outside, root.join("link")).expect("symlink");
        let files = walk_files(&root).expect("walk");
        assert_eq!(files, vec!["link".to_owned(), "nested/a.txt".to_owned()]);
        assert!(
            !files.iter().any(|path| path.contains("secret")),
            "a symlinked directory must never be descended: {files:?}"
        );
    }
}

//! Root-confined, bounded workspace discovery: `glob`, `grep`, and `list_dir`.
//!
//! All three tools ride the same containment authority as `read`: a pinned
//! canonical workspace root ([`RootedDir`]), component-wise `openat` with
//! `O_NOFOLLOW`, and directory listings served through the held descriptor
//! (the `/proc/self/fd` precedent from `fs.rs`). The walk never opens a
//! directory symlink (`O_NOFOLLOW | O_DIRECTORY` refuses the open and the
//! entry is skipped), never reads a non-regular file (the shared NOFOLLOW
//! regular-file handle refuses it without blocking), and never resolves a
//! path outside the pinned root. Every tool is bounded: walk depth, scanned
//! entries, result counts, and per-file bytes are capped, and every cap
//! reports an honest `truncated` marker instead of a silent cut.
//!
//! On non-Linux, non-Windows hosts every operation refuses with the same
//! `Unsupported` containment behavior as the other descriptor-based filesystem
//! tools.

#[cfg(any(target_os = "linux", windows))]
use crate::tools::capability::{validate_relative, RootedDir};
#[cfg(any(target_os = "linux", windows))]
use std::collections::HashMap;
use std::fs;
#[cfg(any(target_os = "linux", windows))]
use std::io::Read;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "linux", windows))]
use std::sync::Arc;

/// One directory level listed by `list_dir`.
const MAX_LIST_ENTRIES: usize = 500;
/// Entries examined by one discovery call before it stops with an honest
/// `truncated` marker.
const MAX_SCAN_ENTRIES: usize = 50_000;
/// Maximum directory depth the walker descends below the search root.
const MAX_WALK_DEPTH: usize = 12;
/// Files larger than this are skipped by `grep` and counted in meta.
const MAX_GREP_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// Maximum rendered characters of one `grep` output line.
const MAX_GREP_LINE_CHARS: usize = 512;
const MAX_RESULT_LIMIT: usize = 200;
/// Maximum characters of any discovery pattern (glob pattern, include
/// filter, or grep regex), mirroring the registry schema bound at the
/// owning layer so the guarantee does not depend on host wiring.
const MAX_PATTERN_CHARS: usize = 1024;
/// Maximum `/`-separated components of any discovery pattern; this also
/// bounds `**`-heavy patterns.
const MAX_PATTERN_COMPONENTS: usize = 64;

pub const DISCOVERY_CONTAINMENT_UNAVAILABLE: &str =
    "workspace discovery containment is unavailable on this platform";

/// The three read-only discovery tools, as one canonical name set shared by
/// the registry, the policy engine, and the runtime gates.
pub const DISCOVERY_TOOL_NAMES: [&str; 3] = ["glob", "grep", "list_dir"];

/// A clone shares the pinned root descriptor; it never re-resolves the path.
#[derive(Clone, Debug)]
pub struct DiscoveryTool {
    root_display: PathBuf,
    #[cfg(any(target_os = "linux", windows))]
    rooted: Option<Arc<RootedDir>>,
    #[cfg(any(target_os = "linux", windows))]
    exclusions: Option<Arc<super::machine::MachineAccess>>,
}

/// One `list_dir` observation: text lines plus honest counters.
#[derive(Debug, Clone, PartialEq)]
pub struct DirListing {
    pub root: PathBuf,
    pub text: String,
    pub count: usize,
    pub truncated: bool,
}

/// One `glob` observation: matching relative paths, one per line.
#[derive(Debug, Clone, PartialEq)]
pub struct GlobOutcome {
    pub root: PathBuf,
    pub text: String,
    pub count: usize,
    pub truncated: bool,
}

/// One `grep` observation: `relpath:line:text` lines plus honest counters.
#[derive(Debug, Clone, PartialEq)]
pub struct GrepOutcome {
    pub root: PathBuf,
    pub text: String,
    pub matches: usize,
    pub files_scanned: usize,
    pub files_skipped_binary: usize,
    pub files_skipped_size: usize,
    pub truncated: bool,
}

impl DiscoveryTool {
    /// Pin the canonical workspace root. Like [`crate::tools::FsTool`], the
    /// pin is established once; when it cannot be established the operations
    /// refuse honestly instead of falling back to path-based access.
    pub fn new(workspace_root: impl AsRef<Path>) -> Self {
        let displayed = workspace_root.as_ref().to_path_buf();
        let canonical = fs::canonicalize(&displayed).unwrap_or_else(|_| displayed.clone());
        #[cfg(any(target_os = "linux", windows))]
        let rooted = RootedDir::new(canonical.clone()).ok().map(Arc::new);
        Self {
            root_display: canonical,
            #[cfg(any(target_os = "linux", windows))]
            exclusions: None,
            #[cfg(any(target_os = "linux", windows))]
            rooted,
        }
    }

    /// Build a discovery host that observes the SAME pinned root descriptor
    /// as an existing session [`crate::tools::FsTool`], so a discovery call
    /// cannot observe a re-opened (swapped) root between tool calls.
    ///
    /// When the FsTool root cannot be duplicated the constructor still
    /// succeeds: operations then refuse honestly instead of falling back to
    /// path-based access (the same contract as [`Self::new`]).
    pub fn from_fstool(fs: &crate::tools::FsTool) -> Self {
        #[cfg(any(target_os = "linux", windows))]
        let rooted = fs.dup_rooted_dir().ok().map(Arc::new);
        Self {
            root_display: fs.workspace_root().to_path_buf(),
            #[cfg(any(target_os = "linux", windows))]
            exclusions: fs.exclusions.clone(),
            #[cfg(any(target_os = "linux", windows))]
            rooted,
        }
    }

    /// The canonical root every reported path is relative to.
    pub fn workspace_root(&self) -> &Path {
        &self.root_display
    }

    #[cfg(any(target_os = "linux", windows))]
    fn display_path(&self, relative: &str) -> PathBuf {
        if relative == "." || relative.is_empty() {
            self.root_display.clone()
        } else {
            self.root_display.join(relative)
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    fn directory(&self, relative: &str) -> io::Result<WalkDir> {
        let check_path = self.display_path(relative);
        if self
            .exclusions
            .as_ref()
            .is_some_and(|grant| !grant.allows(&check_path))
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let dir = open_relative_dir(self.pinned()?, relative)?;
        #[cfg(windows)]
        if self
            .exclusions
            .as_ref()
            .is_some_and(|grant| !grant.allows(&dir))
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(dir)
    }

    #[cfg(any(target_os = "linux", windows))]
    fn visible(&self, prefix: &str, name: &std::ffi::OsStr) -> bool {
        let dir = self.display_path(prefix);
        self.exclusions
            .as_ref()
            .is_none_or(|policy| policy.allows(&dir.join(name)))
    }

    #[cfg(any(target_os = "linux", windows))]
    fn pinned(&self) -> io::Result<&Arc<RootedDir>> {
        self.rooted.as_ref().ok_or_else(|| {
            io::Error::new(ErrorKind::Unsupported, DISCOVERY_CONTAINMENT_UNAVAILABLE)
        })
    }

    /// List one level of `path` (rooted-relative, `.` is the root): entries
    /// sorted directories-first then by name, directories suffixed `/`, file
    /// entries annotated with their byte size, capped at
    /// [`MAX_LIST_ENTRIES`] with an honest truncation marker.
    #[cfg(any(target_os = "linux", windows))]
    pub fn list_dir(&self, path: &str) -> io::Result<DirListing> {
        let trimmed = normalize_relative(path)?;
        let dir = self.directory(&trimmed)?;
        let mut budget = ScanBudget::default();
        let mut entries = read_dir_entries(&dir, &mut budget, self, &trimmed)?;
        let mut truncated = budget.truncated;
        entries.sort_by(|left, right| {
            entry_rank(left.1)
                .cmp(&entry_rank(right.1))
                .then_with(|| left.0.cmp(&right.0))
        });
        if entries.len() > MAX_LIST_ENTRIES {
            truncated = true;
        }
        let shown = entries
            .into_iter()
            .take(MAX_LIST_ENTRIES)
            .map(|(name, kind)| (name.to_string_lossy().into_owned(), kind))
            .collect::<Vec<_>>();
        let count = shown.len();
        let mut text = String::new();
        for (index, (name, kind)) in shown.iter().enumerate() {
            if index > 0 {
                text.push('\n');
            }
            match kind {
                EntryKind::Dir => text.push_str(&format!("{name}/")),
                EntryKind::File(size) => text.push_str(&format!("{name} ({size} bytes)")),
                EntryKind::Symlink => text.push_str(&format!("{name} (symlink)")),
                EntryKind::Special => text.push_str(&format!("{name} (special)")),
            }
        }
        let root = if trimmed == "." {
            self.root_display.clone()
        } else {
            self.root_display.join(&trimmed)
        };
        Ok(DirListing {
            root,
            text,
            count,
            truncated,
        })
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    pub fn list_dir(&self, _path: &str) -> io::Result<DirListing> {
        Err(io::Error::new(
            ErrorKind::Unsupported,
            DISCOVERY_CONTAINMENT_UNAVAILABLE,
        ))
    }

    /// Match workspace files against a rooted glob pattern (`*`, `**`, `?`)
    /// below `path` (rooted-relative, `.` is the root). Only non-directory
    /// entries are candidates; directories are traversed, never returned,
    /// and directory symlinks are never followed. Reported paths are
    /// workspace-relative (the search `path` prefix included), sorted, and
    /// capped at `limit` with an honest truncation marker.
    ///
    /// Matching is against the path RELATIVE TO the search `path`; a
    /// slash-free pattern (ripgrep-style) also matches the basename at any
    /// depth, so `*.rs` under `src` finds `src/main.rs` and `src/deep/util.rs`.
    #[cfg(any(target_os = "linux", windows))]
    pub fn glob(&self, pattern: &str, path: &str, limit: usize) -> io::Result<GlobOutcome> {
        let parts = validate_pattern(pattern)?;
        let trimmed = normalize_relative(path)?;
        let dir = self.directory(&trimmed)?;
        let limit = limit.clamp(1, MAX_RESULT_LIMIT);
        let prefix = if trimmed == "." {
            String::new()
        } else {
            trimmed.clone()
        };
        let mut stored: Vec<String> = Vec::new();
        let mut total_matches = 0usize;
        let mut budget = ScanBudget::default();
        let slash_free = !pattern.contains('/');
        walk(
            self,
            &dir,
            &prefix,
            0,
            &mut budget,
            &mut |rel: &str, _parent: &WalkDir, _name: &std::ffi::OsStr| {
                let pattern_refs: Vec<&str> = parts.iter().map(String::as_str).collect();
                // Match against the path relative to the search prefix, so
                // `*.rs` under `src` sees `main.rs`, not `src/main.rs`.
                let tail = if prefix.is_empty() {
                    rel
                } else {
                    rel.strip_prefix(&prefix)
                        .map(|rest| rest.trim_start_matches('/'))
                        .unwrap_or(rel)
                };
                let tail_parts: Vec<&str> = tail.split('/').collect();
                let basename = tail_parts[tail_parts.len() - 1];
                let matched = path_matches(&pattern_refs, &tail_parts)
                    || (slash_free && segment_matches(pattern_refs[0], basename));
                if matched {
                    total_matches += 1;
                    if stored.len() < limit {
                        stored.push(rel.to_owned());
                    }
                }
                true
            },
        );
        stored.sort();
        let truncated = budget.truncated || total_matches > stored.len();
        let root = if trimmed == "." {
            self.root_display.clone()
        } else {
            self.root_display.join(&trimmed)
        };
        Ok(GlobOutcome {
            root,
            text: stored.join("\n"),
            count: stored.len(),
            truncated,
        })
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    pub fn glob(&self, _pattern: &str, _path: &str, _limit: usize) -> io::Result<GlobOutcome> {
        Err(io::Error::new(
            ErrorKind::Unsupported,
            DISCOVERY_CONTAINMENT_UNAVAILABLE,
        ))
    }

    /// Search a regular-expression pattern across regular text files below
    /// `path` (rooted-relative, `.` is the root). Binary files (a NUL byte
    /// in the first 8 KiB) and files over 8 MiB are skipped and counted.
    /// Output lines are `relpath:line:text`, clipped at 512 characters,
    /// capped at `max_matches` total with an honest truncation marker.
    #[cfg(any(target_os = "linux", windows))]
    pub fn grep(
        &self,
        pattern: &str,
        path: &str,
        include: Option<&str>,
        case_insensitive: bool,
        max_matches: usize,
    ) -> io::Result<GrepOutcome> {
        validate_regex_pattern(pattern)?;
        let regex = regex::RegexBuilder::new(pattern)
            .case_insensitive(case_insensitive)
            .build()
            .map_err(|error| invalid_pattern(&format!("invalid grep pattern: {error}")))?;
        let include_parts = match include {
            Some(filter) => Some(validate_pattern(filter)?),
            None => None,
        };
        let trimmed = normalize_relative(path)?;
        let max_matches = max_matches.clamp(1, MAX_RESULT_LIMIT);
        let include_slash_free = include.is_some_and(|filter| !filter.contains('/'));
        let mut state = GrepState {
            exclude_hard_links: self.exclusions.is_some(),
            regex: &regex,
            include: include_parts.as_deref(),
            include_slash_free,
            prefix_len: 0,
            max_matches,
            lines: Vec::new(),
            matches: 0,
            files_scanned: 0,
            files_skipped_binary: 0,
            files_skipped_size: 0,
            saturated: false,
        };
        let mut budget = ScanBudget::default();
        match self.directory(&trimmed) {
            Ok(dir) => {
                let prefix = if trimmed == "." {
                    String::new()
                } else {
                    trimmed.clone()
                };
                state.prefix_len = prefix.len();
                walk(
                    self,
                    &dir,
                    &prefix,
                    0,
                    &mut budget,
                    &mut |rel: &str, parent: &WalkDir, name: &std::ffi::OsStr| {
                        // FIX: stop the walk as soon as the stored-match cap is
                        // reached; walking on would only inflate files_scanned.
                        if state.matches >= state.max_matches {
                            state.saturated = state.matches == state.max_matches
                                && state.lines.len() == state.max_matches;
                            return false;
                        }
                        state.scan_file(rel, parent, name)
                    },
                );
            }
            Err(dir_err) if trimmed != "." => {
                if self
                    .exclusions
                    .as_ref()
                    .is_some_and(|grant| !grant.allows(&self.root_display.join(&trimmed)))
                {
                    return Err(ErrorKind::PermissionDenied.into());
                }
                let (parent_rel, file_name) =
                    trimmed.rsplit_once('/').unwrap_or((".", trimmed.as_str()));
                let parent_dir = match self.directory(parent_rel) {
                    Ok(dir) => dir,
                    Err(_) => return Err(dir_err),
                };
                let name_os = std::ffi::OsStr::new(file_name);
                #[cfg(target_os = "linux")]
                let kind = entry_kind(std::os::fd::AsRawFd::as_raw_fd(&parent_dir), name_os);
                #[cfg(windows)]
                let kind = entry_kind_windows(&parent_dir.join(name_os));
                match kind {
                    Some(EntryKind::File(_)) => {
                        #[cfg(windows)]
                        if self
                            .exclusions
                            .as_ref()
                            .is_some_and(|grant| !grant.allows(&parent_dir.join(name_os)))
                        {
                            return Err(ErrorKind::PermissionDenied.into());
                        }
                        state.prefix_len = if parent_rel == "." {
                            0
                        } else {
                            parent_rel.len()
                        };
                        state.scan_file(&trimmed, &parent_dir, name_os);
                    }
                    Some(EntryKind::Symlink) => {
                        return Err(io::Error::new(
                            ErrorKind::PermissionDenied,
                            "refusing to grep symlink",
                        ));
                    }
                    _ => return Err(dir_err),
                }
            }
            Err(dir_err) => return Err(dir_err),
        }
        let truncated = budget.truncated || state.saturated;
        let root = if trimmed == "." {
            self.root_display.clone()
        } else {
            self.root_display.join(&trimmed)
        };
        Ok(GrepOutcome {
            root,
            text: state.lines.join("\n"),
            matches: state.matches,
            files_scanned: state.files_scanned,
            files_skipped_binary: state.files_skipped_binary,
            files_skipped_size: state.files_skipped_size,
            truncated,
        })
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    pub fn grep(
        &self,
        _pattern: &str,
        _path: &str,
        _include: Option<&str>,
        _case_insensitive: bool,
        _max_matches: usize,
    ) -> io::Result<GrepOutcome> {
        Err(io::Error::new(
            ErrorKind::Unsupported,
            DISCOVERY_CONTAINMENT_UNAVAILABLE,
        ))
    }
}

#[cfg(target_os = "linux")]
type WalkDir = fs::File;

#[cfg(windows)]
type WalkDir = PathBuf;

#[cfg(any(target_os = "linux", windows))]
#[derive(Debug, Clone, Copy, PartialEq)]
enum EntryKind {
    Dir,
    File(u64),
    Symlink,
    Special,
}

#[cfg(any(target_os = "linux", windows))]
fn entry_rank(kind: EntryKind) -> u8 {
    match kind {
        EntryKind::Dir => 0,
        _ => 1,
    }
}

/// Classify one entry of `dir_fd` without following symlinks
/// (`fstatat` + `AT_SYMLINK_NOFOLLOW`). `None` means the entry vanished.
#[cfg(target_os = "linux")]
fn entry_kind(dir_fd: std::os::fd::RawFd, name: &std::ffi::OsStr) -> Option<EntryKind> {
    use std::os::unix::ffi::OsStrExt;

    let name_c = std::ffi::CString::new(name.as_bytes()).ok()?;
    // SAFETY: `libc::stat` is a plain C struct of integer fields (including
    // `timespec`), so the all-zero bit pattern is a valid value; `fstatat`
    // overwrites it before any field is read.
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `dir_fd` is borrowed from a live `fs::File` in the caller,
    // `name_c` is NUL-terminated and outlives the call, and `&mut stat` points
    // to a properly aligned, writable `libc::stat`; `fstatat` writes only into
    // that struct and its result is checked.
    let rc = unsafe {
        libc::fstatat(
            dir_fd,
            name_c.as_ptr(),
            &mut stat,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc != 0 {
        return None;
    }
    match stat.st_mode & libc::S_IFMT {
        libc::S_IFDIR => Some(EntryKind::Dir),
        libc::S_IFREG => Some(EntryKind::File(stat.st_size as u64)),
        libc::S_IFLNK => Some(EntryKind::Symlink),
        _ => Some(EntryKind::Special),
    }
}

#[cfg(windows)]
fn entry_kind_windows(path: &Path) -> Option<EntryKind> {
    use crate::tools::fs::windows_containment;
    use std::os::windows::fs::MetadataExt;

    let metadata = fs::symlink_metadata(path).ok()?;
    if metadata.file_type().is_symlink()
        || windows_containment::is_reparse_point(metadata.file_attributes())
    {
        return Some(EntryKind::Symlink);
    }
    if windows_containment::is_device_attribute(metadata.file_attributes()) {
        return Some(EntryKind::Special);
    }
    if metadata.is_dir() {
        Some(EntryKind::Dir)
    } else if metadata.is_file() {
        Some(EntryKind::File(metadata.len()))
    } else {
        Some(EntryKind::Special)
    }
}

/// Reject empty, absolute, and parent-traversing inputs up front and return
/// the canonical rooted-relative spelling used for display and resolution.
/// An absolute input is refused as-is; leading slashes are never stripped
/// into a silently narrower relative path.
#[cfg(any(target_os = "linux", windows))]
fn normalize_relative(path: &str) -> io::Result<String> {
    let candidate = std::path::Path::new(path);
    if candidate.is_absolute() || path.starts_with('/') || path.starts_with('\\') {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "absolute paths require explicit absolute-in-root mode",
        ));
    }
    let trimmed = path.trim_matches(['/', '\\']);
    if trimmed.is_empty() || trimmed == "." {
        return Ok(String::from("."));
    }
    validate_relative(trimmed)?;
    #[cfg(windows)]
    {
        let components =
            crate::tools::fs::windows_containment::validate_windows_relative_path(trimmed)?;
        Ok(components.join("/"))
    }
    #[cfg(not(windows))]
    Ok(trimmed.to_owned())
}

#[cfg(any(target_os = "linux", windows))]
fn invalid_pattern(message: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message.to_owned())
}

/// Validate a path-shaped pattern (glob pattern or grep include filter)
/// BEFORE any filesystem access: no NUL, bounded length, bounded component
/// count, refused absolute spelling (a leading `/` is never silently
/// rebased onto the root), no `..` traversal, and at least one component.
/// `**` is a regular component with multi-component semantics.
#[cfg(any(target_os = "linux", windows))]
fn validate_pattern(pattern: &str) -> io::Result<Vec<String>> {
    if pattern.contains('\0') {
        return Err(invalid_pattern("pattern contains NUL"));
    }
    if pattern.chars().count() > MAX_PATTERN_CHARS {
        return Err(invalid_pattern(&format!(
            "pattern exceeds {MAX_PATTERN_CHARS} characters"
        )));
    }
    if pattern.starts_with('/') || pattern.starts_with('\\') {
        return Err(invalid_pattern(
            "absolute patterns are refused; use a rooted-relative pattern",
        ));
    }
    let mut parts = Vec::new();
    for part in pattern.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(invalid_pattern("pattern must not traverse with '..'"));
        }
        parts.push(part.to_owned());
    }
    if parts.is_empty() {
        return Err(invalid_pattern(
            "pattern must be rooted-relative and name something",
        ));
    }
    if parts.len() > MAX_PATTERN_COMPONENTS {
        return Err(invalid_pattern(&format!(
            "pattern exceeds {MAX_PATTERN_COMPONENTS} components"
        )));
    }
    Ok(parts)
}

/// Bounds for the grep regex: the same length and component ceilings, and
/// no NUL. A regex has no absolute-path semantics, so a leading `/` stays a
/// literal character match.
#[cfg(any(target_os = "linux", windows))]
fn validate_regex_pattern(pattern: &str) -> io::Result<()> {
    if pattern.contains('\0') {
        return Err(invalid_pattern("pattern contains NUL"));
    }
    if pattern.chars().count() > MAX_PATTERN_CHARS {
        return Err(invalid_pattern(&format!(
            "pattern exceeds {MAX_PATTERN_CHARS} characters"
        )));
    }
    if pattern.split('/').count() > MAX_PATTERN_COMPONENTS {
        return Err(invalid_pattern(&format!(
            "pattern exceeds {MAX_PATTERN_COMPONENTS} components"
        )));
    }
    Ok(())
}

/// Wildcard match for one path component: `*` spans characters within the
/// component (never `/`) and `?` spans exactly one character. Iterative DP,
/// so a pathological pattern cannot recurse unboundedly.
#[cfg(any(target_os = "linux", windows))]
fn segment_matches(pattern: &str, name: &str) -> bool {
    let pattern_chars: Vec<char> = pattern.chars().collect();
    let name_chars: Vec<char> = name.chars().collect();
    let mut current = vec![false; name_chars.len() + 1];
    current[0] = true;
    for &pattern_char in &pattern_chars {
        let mut next = vec![false; name_chars.len() + 1];
        for index in 0..=name_chars.len() {
            next[index] = match pattern_char {
                '*' => current[index] || (index > 0 && next[index - 1]),
                '?' => index > 0 && current[index - 1],
                literal => index > 0 && current[index - 1] && name_chars[index - 1] == literal,
            };
        }
        current = next;
    }
    current[name_chars.len()]
}

/// Match a relative path against glob pattern components. `**` matches zero
/// or more components. Memoized over suffix lengths, so a pathological
/// `**`-heavy pattern cannot blow up.
#[cfg(any(target_os = "linux", windows))]
fn path_matches(pattern: &[&str], path: &[&str]) -> bool {
    fn inner(pattern: &[&str], path: &[&str], memo: &mut HashMap<(usize, usize), bool>) -> bool {
        let key = (pattern.len(), path.len());
        if let Some(cached) = memo.get(&key) {
            return *cached;
        }
        let matched = match pattern.split_first() {
            None => path.is_empty(),
            Some((head, rest)) => {
                if *head == "**" {
                    (0..=path.len()).any(|skip| inner(rest, &path[skip..], memo))
                } else {
                    !path.is_empty()
                        && segment_matches(head, path[0])
                        && inner(rest, &path[1..], memo)
                }
            }
        };
        memo.insert(key, matched);
        matched
    }
    let mut memo = HashMap::new();
    inner(pattern, path, &mut memo)
}

#[cfg(any(target_os = "linux", windows))]
#[derive(Default)]
struct ScanBudget {
    scanned: usize,
    truncated: bool,
}

/// Open a rooted-relative directory through the pinned root: the root itself
/// is served from a duplicate of the pinned descriptor (the path is never
/// re-resolved); every other directory is opened component-wise with
/// `O_NOFOLLOW | O_DIRECTORY`, so a symlinked component refuses the open
/// instead of redirecting the walk.
#[cfg(target_os = "linux")]
fn open_relative_dir(rooted: &RootedDir, relative: &str) -> io::Result<WalkDir> {
    if relative == "." {
        use std::os::fd::{AsRawFd, FromRawFd};

        // SAFETY: `rooted` owns the pinned root descriptor for the borrow, so
        // `as_raw_fd` is valid; `fcntl` duplicates it without touching Rust
        // memory and the result is checked below.
        let duplicated =
            unsafe { libc::fcntl(rooted.root_fd().as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
        if duplicated < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `duplicated` is the fresh descriptor from the checked `fcntl`
        // above and has no other owner.
        return Ok(unsafe { fs::File::from_raw_fd(duplicated) });
    }
    let resolved = rooted.resolve_parent(relative)?;
    open_child_dir(&resolved.directory, &resolved.name)
}

#[cfg(windows)]
fn open_relative_dir(rooted: &RootedDir, relative: &str) -> io::Result<WalkDir> {
    rooted.resolve_relative_dir(relative)
}

/// Open one child directory through its already-held parent descriptor.
/// `O_NOFOLLOW | O_DIRECTORY` means a symlink or a regular file never opens
/// as a directory: the walk skips it instead of following it.
#[cfg(target_os = "linux")]
fn open_child_dir(parent: &WalkDir, name: &std::ffi::OsStr) -> io::Result<WalkDir> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;

    let name_c = std::ffi::CString::new(name.as_bytes())
        .map_err(|_| io::Error::new(ErrorKind::InvalidInput, "path component contains NUL"))?;
    // SAFETY: `parent` owns a live dirfd for the borrow and `name_c` is a
    // NUL-terminated `CString` that outlives the call; `openat` only reads the
    // path and its fd is checked below.
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name_c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is the non-negative result of the `openat` above and has no
    // other owner.
    Ok(unsafe { fs::File::from_raw_fd(fd) })
}

#[cfg(windows)]
fn open_child_dir(parent: &WalkDir, name: &std::ffi::OsStr) -> io::Result<WalkDir> {
    use crate::tools::fs::windows_containment;
    use std::os::windows::fs::MetadataExt;

    let child = parent.join(name);
    let metadata = fs::symlink_metadata(&child)?;
    if metadata.file_type().is_symlink()
        || windows_containment::is_reparse_point(metadata.file_attributes())
        || !metadata.is_dir()
    {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "refusing to traverse non-directory or reparse point",
        ));
    }
    let canonical = fs::canonicalize(&child)?;
    if !windows_containment::is_contained_in_windows_root(
        &parent.to_string_lossy(),
        &canonical.to_string_lossy(),
    ) {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "child directory escapes parent directory",
        ));
    }
    Ok(canonical)
}

#[cfg(target_os = "linux")]
fn read_dir_entries(
    dir: &WalkDir,
    budget: &mut ScanBudget,
    tool: &DiscoveryTool,
    prefix: &str,
) -> io::Result<Vec<(std::ffi::OsString, EntryKind)>> {
    use std::os::fd::AsRawFd;

    let dir_fd = dir.as_raw_fd();
    let listing = fs::read_dir(format!("/proc/self/fd/{dir_fd}"))?;
    let mut entries = Vec::new();
    for entry in listing.flatten() {
        budget.scanned += 1;
        if budget.scanned > MAX_SCAN_ENTRIES {
            budget.truncated = true;
            break;
        }
        let name = entry.file_name();
        if !tool.visible(prefix, &name) {
            continue;
        }
        let Some(kind) = entry_kind(dir_fd, &name) else {
            continue;
        };
        entries.push((name, kind));
    }
    Ok(entries)
}

#[cfg(windows)]
fn read_dir_entries(
    dir: &WalkDir,
    budget: &mut ScanBudget,
    tool: &DiscoveryTool,
    prefix: &str,
) -> io::Result<Vec<(std::ffi::OsString, EntryKind)>> {
    let listing = fs::read_dir(dir)?;
    let mut entries = Vec::new();
    for entry in listing.flatten() {
        budget.scanned += 1;
        if budget.scanned > MAX_SCAN_ENTRIES {
            budget.truncated = true;
            break;
        }
        let name = entry.file_name();
        if !tool.visible(prefix, &name) {
            continue;
        }
        let Some(kind) = entry_kind_windows(&dir.join(&name)) else {
            continue;
        };
        entries.push((name, kind));
    }
    Ok(entries)
}

#[cfg(any(target_os = "linux", windows))]
fn open_regular_file_in_dir(
    parent: &WalkDir,
    name: &std::ffi::OsStr,
    rel: &str,
) -> io::Result<fs::File> {
    use crate::tools::capability::ResolvedParent;

    #[cfg(target_os = "linux")]
    {
        use crate::tools::fs::open_regular_read_handle;

        let resolved = ResolvedParent {
            directory: parent.try_clone()?,
            name: name.to_os_string(),
            display_path: PathBuf::from(rel),
        };
        open_regular_read_handle(&resolved)
    }
    #[cfg(windows)]
    {
        let resolved = ResolvedParent {
            parent_dir: parent.clone(),
            name: name.to_os_string(),
            display_path: PathBuf::from(rel),
        };
        resolved.open_existing()
    }
}

/// Depth-first, name-sorted, bounded walk below `dir`. The visitor receives
/// every non-directory entry as `(relative path, parent handle, name)`;
/// returning `false` stops the whole walk. Directory symlinks are never
/// followed, and unreadable or vanished entries are skipped: a discovery
/// walk observes, it does not turn one bad entry into a failed observation.
#[cfg(any(target_os = "linux", windows))]
fn walk(
    tool: &DiscoveryTool,
    dir: &WalkDir,
    prefix: &str,
    depth: usize,
    budget: &mut ScanBudget,
    visit: &mut dyn FnMut(&str, &WalkDir, &std::ffi::OsStr) -> bool,
) {
    let Ok(raw_entries) = read_dir_entries(dir, budget, tool, prefix) else {
        return;
    };
    let mut entries: Vec<(std::ffi::OsString, bool)> = raw_entries
        .into_iter()
        .map(|(name, kind)| (name, matches!(kind, EntryKind::Dir)))
        .collect();
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    for (name, is_dir) in entries {
        let rel = if prefix.is_empty() {
            name.to_string_lossy().into_owned()
        } else {
            format!("{prefix}/{}", name.to_string_lossy())
        };
        if is_dir {
            // MAX_WALK_DEPTH is the exact number of traversed directory
            // levels: level 12 is visited, level 13 is refused with an
            // honest truncation marker.
            if depth + 1 > MAX_WALK_DEPTH {
                budget.truncated = true;
                continue;
            }
            if let Ok(child) = open_child_dir(dir, &name) {
                walk(tool, &child, &rel, depth + 1, budget, visit);
            }
        } else if !visit(&rel, dir, &name) {
            return;
        }
    }
}

#[cfg(any(target_os = "linux", windows))]
struct GrepState<'a> {
    exclude_hard_links: bool,
    regex: &'a regex::Regex,
    include: Option<&'a [String]>,
    /// Slash-free include filters also match the basename (ripgrep-style).
    include_slash_free: bool,
    /// Character offset of the search prefix in reported paths, so include
    /// matching can see the prefix-relative tail.
    prefix_len: usize,
    max_matches: usize,
    lines: Vec<String>,
    matches: usize,
    files_scanned: usize,
    files_skipped_binary: usize,
    files_skipped_size: usize,
    saturated: bool,
}

#[cfg(any(target_os = "linux", windows))]
impl<'a> GrepState<'a> {
    /// Scan one candidate entry. Only regular files opened through the
    /// shared NOFOLLOW handle are read; FIFOs, sockets, and symlinks are
    /// refused by that handle (never opened, never blocking) and skipped.
    fn scan_file(&mut self, rel: &str, parent: &WalkDir, name: &std::ffi::OsStr) -> bool {
        if let Some(include) = self.include {
            let include_refs: Vec<&str> = include.iter().map(String::as_str).collect();
            // The include filter matches the path RELATIVE TO the search
            // prefix; a slash-free filter also matches the basename at any
            // depth (ripgrep-style), so `*.rs` under `src` sees `lib.rs`.
            let byte_tail = rel
                .get(self.prefix_len..)
                .unwrap_or(rel)
                .trim_start_matches('/')
                .to_owned();
            let tail_parts: Vec<&str> = byte_tail.split('/').collect();
            let basename = tail_parts[tail_parts.len() - 1];
            let matched = path_matches(&include_refs, &tail_parts)
                || (self.include_slash_free && segment_matches(include_refs[0], basename));
            if !matched {
                return true;
            }
        }
        let file = match open_regular_file_in_dir(parent, name, rel) {
            Ok(file) => file,
            // Not-a-regular-file (FIFO, socket, symlink) and vanished
            // entries are skips, never failures.
            Err(_) => return true,
        };
        if self.exclude_hard_links && super::machine::check_file(&file).is_err() {
            return true;
        }
        let size = match file.metadata() {
            Ok(metadata) => metadata.len(),
            Err(_) => return true,
        };
        if size > MAX_GREP_FILE_BYTES {
            self.files_skipped_size += 1;
            return true;
        }
        let mut bytes = Vec::new();
        if file
            .take(MAX_GREP_FILE_BYTES)
            .read_to_end(&mut bytes)
            .is_err()
        {
            return true;
        }
        let Ok(text) = super::text::decode(&bytes, false) else {
            self.files_skipped_binary += 1;
            return true;
        };
        self.files_scanned += 1;
        for (index, line) in text.body.lines().enumerate() {
            if !self.regex.is_match(line) {
                continue;
            }
            if self.matches == self.max_matches {
                self.saturated = true;
                return false;
            }
            self.matches += 1;
            let mut rendered = format!("{rel}:{}:{line}", index + 1);
            if rendered.chars().count() > MAX_GREP_LINE_CHARS {
                rendered = rendered.chars().take(MAX_GREP_LINE_CHARS).collect();
            }
            self.lines.push(rendered);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn fixture() -> (tempfile::TempDir, DiscoveryTool) {
        let root = tempdir().unwrap();
        let tool = DiscoveryTool::new(root.path());
        (root, tool)
    }

    #[test]
    fn list_dir_lists_one_sorted_level_with_sizes_and_dir_suffix() {
        let (root, tool) = fixture();
        fs::create_dir(root.path().join("zeta-dir")).unwrap();
        fs::write(root.path().join("alpha.txt"), "abc").unwrap();
        fs::write(root.path().join("mid.txt"), "").unwrap();
        let listing = tool.list_dir(".").unwrap();
        let lines: Vec<&str> = listing.text.lines().collect();
        assert_eq!(
            lines,
            vec!["zeta-dir/", "alpha.txt (3 bytes)", "mid.txt (0 bytes)"],
            "{}",
            listing.text
        );
        assert_eq!(listing.count, 3);
        assert!(!listing.truncated);
    }

    #[test]
    fn list_dir_default_path_is_the_root() {
        let (root, tool) = fixture();
        fs::write(root.path().join("only.txt"), "x").unwrap();
        let listing = tool.list_dir(".").unwrap();
        assert_eq!(listing.count, 1);
        assert!(listing.text.contains("only.txt"));
        assert_eq!(listing.root, root.path().canonicalize().unwrap());
    }

    #[test]
    fn list_dir_refuses_absolute_and_parent_traversal() {
        let (_root, tool) = fixture();
        for bad in ["/etc", "..", "../outside", "a/../../outside"] {
            let error = tool.list_dir(bad).unwrap_err();
            assert!(
                matches!(
                    error.kind(),
                    ErrorKind::PermissionDenied | ErrorKind::InvalidInput
                ),
                "{bad}: {error}"
            );
            assert!(!error.to_string().contains("passwd"), "{bad}: {error}");
        }
    }

    #[test]
    fn list_dir_reports_honest_truncation_past_500_entries() {
        let (root, tool) = fixture();
        for n in 0..505 {
            fs::write(root.path().join(format!("f{n:04}.txt")), "").unwrap();
        }
        let listing = tool.list_dir(".").unwrap();
        assert_eq!(listing.count, 500);
        assert!(
            listing.truncated,
            "a 505-entry directory must mark truncated"
        );
        assert!(!listing.text.contains("f0504.txt"));
    }

    #[test]
    fn glob_matches_star_doublestar_and_question() {
        let (root, tool) = fixture();
        fs::create_dir_all(root.path().join("src/deep")).unwrap();
        fs::write(root.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        fs::write(root.path().join("src/deep/util.rs"), "x\n").unwrap();
        fs::write(root.path().join("README.md"), "y\n").unwrap();

        let flat = tool.glob("src/*.rs", ".", 100).unwrap();
        assert_eq!(flat.text, "src/main.rs");
        let deep = tool.glob("**/*.rs", ".", 100).unwrap();
        assert_eq!(
            deep.text.lines().collect::<Vec<_>>(),
            vec!["src/deep/util.rs", "src/main.rs"],
        );
        let question = tool.glob("README.m?", ".", 100).unwrap();
        assert_eq!(question.text, "README.md");
        let not_recursive = tool.glob("*.md", ".", 100).unwrap();
        assert_eq!(not_recursive.text, "README.md");
    }

    #[test]
    fn glob_zero_components_and_traversal_are_refused() {
        let (_root, tool) = fixture();
        assert!(tool.glob("", ".", 100).is_err());
        assert!(tool.glob("/", ".", 100).is_err());
        assert!(tool.glob("../outside/*.rs", ".", 100).is_err());
        assert!(tool.glob("src/../../etc/*.passwd", ".", 100).is_err());
    }

    #[test]
    fn glob_limit_is_bounded_and_truncation_is_honest() {
        let (root, tool) = fixture();
        for n in 0..150 {
            fs::write(root.path().join(format!("m{n:04}.txt")), "").unwrap();
        }
        let limited = tool.glob("*.txt", ".", 5).unwrap();
        assert_eq!(limited.count, 5);
        assert!(
            limited.truncated,
            "150 matches over a limit of 5 must mark truncated"
        );
        let exactly = tool.glob("*.txt", ".", 150).unwrap();
        assert_eq!(exactly.count, 150);
        assert!(!exactly.truncated);
    }

    #[test]
    fn glob_walk_depth_is_bounded_with_honest_truncation() {
        let (root, tool) = fixture();
        let mut deep = root.path().to_path_buf();
        for level in 0..14 {
            deep = deep.join(format!("l{level}"));
        }
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("target.txt"), "deep\n").unwrap();
        let outcome = tool.glob("**/target.txt", ".", 100).unwrap();
        assert!(!outcome.text.contains("target.txt"), "{}", outcome.text);
        assert!(outcome.truncated, "depth-capped walk must mark truncated");
    }

    #[test]
    fn grep_finds_matches_with_line_numbers_and_respects_case_flag() {
        let (root, tool) = fixture();
        fs::write(root.path().join("code.rs"), "fn alpha() {}\nfn beta() {}\n").unwrap();
        fs::create_dir(root.path().join("sub")).unwrap();
        fs::write(root.path().join("sub/other.rs"), "call_alpha();\n").unwrap();
        let hits = tool.grep("alpha", ".", None, false, 100).unwrap();
        assert_eq!(
            hits.text.lines().collect::<Vec<_>>(),
            vec!["code.rs:1:fn alpha() {}", "sub/other.rs:1:call_alpha();"],
        );
        assert_eq!(hits.matches, 2);
        assert!(!hits.truncated);
        let ci = tool.grep("ALPHA", ".", None, true, 100).unwrap();
        assert_eq!(ci.matches, 2, "case_insensitive must match alpha");
        let cs = tool.grep("ALPHA", ".", None, false, 100).unwrap();
        assert_eq!(cs.matches, 0);
    }

    #[test]
    fn grep_include_filter_limits_the_file_set() {
        let (root, tool) = fixture();
        fs::write(root.path().join("keep.rs"), "needle\n").unwrap();
        fs::write(root.path().join("skip.txt"), "needle\n").unwrap();
        let hits = tool.grep("needle", ".", Some("*.rs"), false, 100).unwrap();
        assert_eq!(
            hits.text.lines().collect::<Vec<_>>(),
            vec!["keep.rs:1:needle"]
        );
        assert_eq!(hits.matches, 1);
    }

    #[test]
    fn read_and_grep_agree_on_encoded_files() {
        let (root, tool) = fixture();
        let reader = crate::tools::FsTool::new(root.path()).unwrap();
        for (width, le) in [(2, true), (2, false), (4, true), (4, false)] {
            let source = "\u{feff}début\r\nété 🦔\rfin";
            let bytes: Vec<u8> = if width == 2 {
                source
                    .encode_utf16()
                    .flat_map(|u| if le { u.to_le_bytes() } else { u.to_be_bytes() })
                    .collect()
            } else {
                source
                    .chars()
                    .flat_map(|c| {
                        if le {
                            (c as u32).to_le_bytes()
                        } else {
                            (c as u32).to_be_bytes()
                        }
                    })
                    .collect()
            };
            let path = root.path().join("log");
            fs::write(&path, &bytes).unwrap();
            let page = reader.read_page("log", 2, 1).unwrap();
            assert_eq!(crate::tools::fs::read_range(&page), Some((2, 2, 3)));
            assert!(page.contains("    2\tété 🦔"));
            assert!(page.contains("Next offset: 3"));
            let hits = tool.grep("été", ".", None, false, 5).unwrap();
            assert_eq!(hits.text, "log:2:été 🦔");
            assert!(reader.edit_file("log", "été", "other").is_err());
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
    }

    #[test]
    fn grep_skips_binary_files_and_counts_them() {
        let (root, tool) = fixture();
        let mut binary = vec![b'\n'];
        binary.extend_from_slice(&[0u8, 1, 2, 3]);
        binary.extend_from_slice(b"needle");
        fs::write(root.path().join("blob.bin"), &binary).unwrap();
        fs::write(root.path().join("text.txt"), "needle\n").unwrap();
        let hits = tool.grep("needle", ".", None, false, 100).unwrap();
        assert!(!hits.text.contains("blob.bin"), "{}", hits.text);
        assert_eq!(hits.files_skipped_binary, 1);
        assert_eq!(hits.matches, 1);
    }

    #[test]
    fn grep_max_matches_caps_total_and_marks_truncation() {
        let (root, tool) = fixture();
        fs::write(root.path().join("many.txt"), "hit\nhit\nhit\n").unwrap();
        let capped = tool.grep("hit", ".", None, false, 2).unwrap();
        assert_eq!(capped.matches, 2);
        assert!(capped.truncated, "a capped grep must mark truncated");
    }

    #[test]
    fn grep_line_output_is_clipped_at_512_characters() {
        let (root, tool) = fixture();
        let long = "x".repeat(2000);
        fs::write(root.path().join("long.txt"), format!("{long}\n")).unwrap();
        let hits = tool.grep("x{2000}", ".", None, false, 100).unwrap();
        assert_eq!(hits.matches, 1);
        let line = hits.text.lines().next().unwrap();
        assert_eq!(line.chars().count(), 512);
    }

    #[test]
    fn grep_refuses_invalid_regex_and_traversal_filters() {
        let (_root, tool) = fixture();
        assert!(tool.grep("(", ".", None, false, 100).is_err());
        assert!(tool
            .grep("ok", ".", Some("../out/*.rs"), false, 100)
            .is_err());
        assert!(tool.grep("ok", "..", None, false, 100).is_err());
    }

    #[test]
    fn grep_skips_oversized_files_and_counts_them() {
        let (root, tool) = fixture();
        let big = vec![b'a'; 8 * 1024 * 1024 + 1];
        fs::write(root.path().join("big.txt"), &big).unwrap();
        fs::write(root.path().join("small.txt"), "hit\n").unwrap();
        let hits = tool.grep("hit", ".", None, false, 100).unwrap();
        assert_eq!(hits.files_skipped_size, 1);
        assert_eq!(hits.files_scanned, 1);
        assert_eq!(hits.matches, 1);
    }

    #[cfg(unix)]
    #[test]
    fn glob_and_grep_never_follow_a_directory_symlink() {
        use std::os::unix::fs::symlink;
        let (root, tool) = fixture();
        let outside = tempdir().unwrap();
        fs::create_dir(outside.path().join("escape")).unwrap();
        fs::write(outside.path().join("escape/secret.txt"), "needle\n").unwrap();
        symlink(outside.path().join("escape"), root.path().join("link")).unwrap();
        fs::write(root.path().join("inside.txt"), "needle\n").unwrap();

        let globbed = tool.glob("**/*.txt", ".", 100).unwrap();
        assert!(!globbed.text.contains("secret.txt"), "{}", globbed.text);
        assert!(!globbed.text.contains("link"), "{}", globbed.text);
        assert_eq!(globbed.text.lines().collect::<Vec<_>>(), vec!["inside.txt"]);

        let grepped = tool.grep("needle", ".", None, false, 100).unwrap();
        assert!(!grepped.text.contains("secret.txt"), "{}", grepped.text);
        assert_eq!(grepped.matches, 1, "{}", grepped.text);
        assert_eq!(grepped.files_scanned, 1);
    }

    #[cfg(unix)]
    #[test]
    fn grep_refuses_a_symlinked_file_pointing_outside_the_root() {
        use std::os::unix::fs::symlink;
        let (root, tool) = fixture();
        let outside = tempdir().unwrap();
        fs::write(outside.path().join("secret.txt"), "needle\n").unwrap();
        symlink(
            outside.path().join("secret.txt"),
            root.path().join("link.txt"),
        )
        .unwrap();
        fs::write(root.path().join("inside.txt"), "needle\n").unwrap();

        // The symlinked file is never opened (the NOFOLLOW regular-file
        // handle refuses it), so no outside content reaches the result.
        let hits = tool.grep("needle", ".", None, false, 100).unwrap();
        assert_eq!(hits.matches, 1, "{}", hits.text);
        assert_eq!(hits.files_scanned, 1);
        assert_eq!(
            hits.text.lines().collect::<Vec<_>>(),
            vec!["inside.txt:1:needle"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn grep_skips_a_fifo_without_blocking() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let (root, tool) = fixture();
        let fifo = root.path().join("pipe");
        let fifo_c = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: `fifo_c` is a NUL-terminated `CString` that outlives the
        // call; `mkfifo` only creates the named FIFO.
        assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);
        fs::write(root.path().join("text.txt"), "needle\n").unwrap();
        // If the walker ever opened the FIFO this would hang; a bounded
        // observer skips it and reports the regular file only.
        let hits = tool.grep("needle", ".", None, false, 100).unwrap();
        assert_eq!(hits.matches, 1);
        assert!(hits.text.contains("text.txt"));
    }

    #[cfg(unix)]
    #[test]
    fn list_dir_reports_symlinks_without_following_them() {
        use std::os::unix::fs::symlink;
        let (root, tool) = fixture();
        let outside = tempdir().unwrap();
        fs::write(outside.path().join("secret"), "needle\n").unwrap();
        symlink(outside.path().join("secret"), root.path().join("link")).unwrap();
        let listing = tool.list_dir(".").unwrap();
        assert_eq!(
            listing.text.lines().collect::<Vec<_>>(),
            vec!["link (symlink)"],
        );
        assert!(!listing.text.contains("needle"));
    }

    // ---- slice 1.1 follow-up: pattern bounds and matching semantics ----

    #[cfg(target_os = "linux")]
    #[test]
    fn pattern_length_and_component_bounds_are_refused_before_any_fs_access() {
        let (_root, tool) = fixture();
        // One char over the bound: refused.
        let over = "a".repeat(MAX_PATTERN_CHARS + 1);
        let error = tool.glob(&over, ".", 10).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
        assert!(error.to_string().contains("1024"), "{error}");
        // grep regex bound.
        let regex_over = "a".repeat(MAX_PATTERN_CHARS + 1);
        let error = tool.grep(&regex_over, ".", None, false, 10).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
        // Include-filter bound.
        let error = tool.grep("ok", ".", Some(&over), false, 10).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
        // 65 components: refused (the 64-component ceiling).
        let wide = (0..65)
            .map(|n| format!("d{n}"))
            .collect::<Vec<_>>()
            .join("/");
        let error = tool.glob(&format!("{wide}/*.txt"), ".", 10).unwrap_err();
        assert!(error.to_string().contains("components"), "{error}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn absolute_patterns_are_refused_not_rebased_onto_the_root() {
        let (root, tool) = fixture();
        fs::create_dir(root.path().join("src")).unwrap();
        fs::write(root.path().join("src/main.rs"), "x\n").unwrap();
        // The leading-slash spelling names nothing above the root; it must
        // be refused, never silently rebased onto the root.
        let error = tool.glob("/src/*.rs", ".", 100).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
        assert!(error.to_string().contains("absolute"), "{error}");
        // The include filter carries the same refusal.
        let error = tool
            .grep("x", ".", Some("/src/*.rs"), false, 100)
            .unwrap_err();
        assert!(error.to_string().contains("absolute"), "{error}");
        // A NUL-bearing pattern is refused too.
        assert!(tool.glob("src\0main.rs", ".", 100).is_err());
    }

    #[test]
    fn glob_matches_prefix_relative_and_basename_for_slash_free_patterns() {
        let (root, tool) = fixture();
        fs::create_dir_all(root.path().join("src/deep")).unwrap();
        fs::write(root.path().join("src/main.rs"), "x\n").unwrap();
        fs::write(root.path().join("src/deep/util.rs"), "y\n").unwrap();

        // Slash-free pattern under a search prefix: basename match at any
        // depth (ripgrep-style), reported with the workspace-relative path.
        let found = tool.glob("*.rs", "src", 100).unwrap();
        assert_eq!(
            found.text.lines().collect::<Vec<_>>(),
            vec!["src/deep/util.rs", "src/main.rs"],
            "{}",
            found.text
        );
        // Prefixed pattern under the root still works.
        let prefixed = tool.glob("src/*.rs", ".", 100).unwrap();
        assert_eq!(prefixed.text, "src/main.rs");
        // Recursive pattern under the root still works.
        let recursive = tool.glob("**/*.rs", ".", 100).unwrap();
        assert_eq!(
            recursive.text.lines().collect::<Vec<_>>(),
            vec!["src/deep/util.rs", "src/main.rs"],
        );
    }

    #[test]
    fn grep_include_matches_prefix_relative_and_basename_for_slash_free_filters() {
        let (root, tool) = fixture();
        fs::create_dir(root.path().join("src")).unwrap();
        fs::write(root.path().join("src/lib.rs"), "needle\n").unwrap();

        let hits = tool
            .grep("needle", "src", Some("*.rs"), false, 100)
            .unwrap();
        assert_eq!(hits.matches, 1, "{}", hits.text);
        assert_eq!(
            hits.text.lines().collect::<Vec<_>>(),
            vec!["src/lib.rs:1:needle"]
        );
        // The prefixed filter under the root still matches.
        let prefixed = tool
            .grep("needle", ".", Some("src/*.rs"), false, 100)
            .unwrap();
        assert_eq!(prefixed.matches, 1, "{}", prefixed.text);
    }

    #[test]
    fn walk_descends_exactly_twelve_levels_and_marks_thirteen_truncated() {
        let (root, tool) = fixture();
        let mut at12 = root.path().to_path_buf();
        for level in 0..12 {
            at12 = at12.join(format!("d{level}"));
        }
        fs::create_dir_all(&at12).unwrap();
        fs::write(at12.join("found12.txt"), "x\n").unwrap();

        // A tree whose deepest content sits at level 12: found, and the
        // walk is not truncated.
        let outcome = tool.glob("**/found12.txt", ".", 100).unwrap();
        assert_eq!(
            outcome.text.lines().collect::<Vec<_>>(),
            vec!["d0/d1/d2/d3/d4/d5/d6/d7/d8/d9/d10/d11/found12.txt"],
            "{}",
            outcome.text
        );
        assert!(!outcome.truncated, "{}", outcome.text);

        // A separate tree reaching level 13: level 13 is refused, and the
        // refusal is reported honestly as truncated.
        let (root13, tool13) = fixture();
        let mut deep13 = root13.path().to_path_buf();
        for level in 0..13 {
            deep13 = deep13.join(format!("e{level}"));
        }
        fs::create_dir_all(&deep13).unwrap();
        fs::write(deep13.join("found13.txt"), "x\n").unwrap();
        let deeper = tool13.glob("**/found13.txt", ".", 100).unwrap();
        assert!(!deeper.text.contains("found13.txt"), "{}", deeper.text);
        assert!(deeper.truncated, "the level-13 refusal must mark truncated");
    }

    #[test]
    fn grep_stops_walking_once_the_match_cap_is_reached() {
        let (root, tool) = fixture();
        for n in 0..20 {
            fs::write(root.path().join(format!("hit{n:02}.txt")), "needle\n").unwrap();
        }
        let capped = tool.grep("needle", ".", None, false, 3).unwrap();
        assert_eq!(capped.matches, 3);
        assert_eq!(capped.files_scanned, 3, "{} hits", capped.files_scanned);
        assert!(capped.truncated);
    }

    #[test]
    fn from_fstool_shares_the_session_pinned_root_descriptor() {
        let (root, _tool) = fixture();
        fs::write(root.path().join("a.txt"), "x\n").unwrap();
        let fs = crate::tools::FsTool::new(root.path()).unwrap();
        let shared = DiscoveryTool::from_fstool(&fs);
        let listing = shared.list_dir(".").unwrap();
        assert_eq!(
            listing.text.lines().collect::<Vec<_>>(),
            vec!["a.txt (2 bytes)"],
        );
        assert_eq!(shared.workspace_root(), fs.workspace_root());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unpinnable_root_refuses_every_operation_without_path_fallback() {
        // DiscoveryTool::new never panics and never falls back to path-based
        // access: a root that cannot be pinned refuses every operation.
        let tool = DiscoveryTool::new("/proc/definitely-not-here");
        assert!(tool.list_dir(".").is_err());
        assert!(tool.glob("*.rs", ".", 10).is_err());
        assert!(tool.grep("x", ".", None, false, 10).is_err());
    }

    #[test]
    fn grep_single_file_matches_and_no_match() {
        let (root, tool) = fixture();
        fs::create_dir_all(root.path().join("src")).unwrap();
        fs::write(
            root.path().join("src/app.rs"),
            "fn alpha() {}
fn beta() {}
fn alpha_two() {}
",
        )
        .unwrap();
        fs::write(
            root.path().join("root.txt"),
            "hello world
",
        )
        .unwrap();

        let hit = tool.grep("alpha", "src/app.rs", None, false, 10).unwrap();
        assert_eq!(hit.files_scanned, 1);
        assert_eq!(hit.matches, 2);
        assert_eq!(
            hit.text.lines().collect::<Vec<_>>(),
            vec![
                "src/app.rs:1:fn alpha() {}",
                "src/app.rs:3:fn alpha_two() {}"
            ]
        );

        let root_hit = tool.grep("hello", "root.txt", None, false, 10).unwrap();
        assert_eq!(root_hit.files_scanned, 1);
        assert_eq!(root_hit.matches, 1);
        assert_eq!(root_hit.text, "root.txt:1:hello world");

        let miss = tool.grep("gamma", "src/app.rs", None, false, 10).unwrap();
        assert_eq!(miss.files_scanned, 1);
        assert_eq!(miss.matches, 0);
        assert!(miss.text.is_empty());

        let filtered_out = tool
            .grep("alpha", "src/app.rs", Some("*.md"), false, 10)
            .unwrap();
        assert_eq!(filtered_out.files_scanned, 0);
        assert_eq!(filtered_out.matches, 0);
    }

    #[cfg(unix)]
    #[test]
    fn grep_single_file_refuses_symlink_and_escape() {
        let (root, tool) = fixture();
        let outside = tempdir().unwrap();
        let secret = outside.path().join("secret.txt");
        fs::write(
            &secret,
            "top_secret_token
",
        )
        .unwrap();
        std::os::unix::fs::symlink(&secret, root.path().join("link.txt")).unwrap();

        let err = tool
            .grep("top_secret", "link.txt", None, false, 10)
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::PermissionDenied);

        let escape = tool
            .grep("top_secret", "../secret.txt", None, false, 10)
            .unwrap_err();
        assert!(matches!(
            escape.kind(),
            ErrorKind::PermissionDenied | ErrorKind::InvalidInput
        ));
    }

    #[test]
    fn windows_containment_and_dot_directory_avoid_trailing_curdir() {
        use crate::tools::fs::windows_containment::is_contained_in_windows_root;

        // Trailing `.` fails Windows containment, whereas clean root passes.
        assert!(is_contained_in_windows_root(
            r"C:\",
            r"\\?\C:\Users\Dev\project"
        ));
        assert!(!is_contained_in_windows_root(
            r"C:\",
            r"\\?\C:\Users\Dev\project\."
        ));

        let (root, _tool) = fixture();
        fs::write(root.path().join("visible.txt"), "hello\n").unwrap();
        fs::create_dir(root.path().join(".kepik")).unwrap();
        fs::write(root.path().join(".kepik/hidden.txt"), "secret\n").unwrap();

        let mut fs_tool = crate::tools::FsTool::new(root.path()).unwrap();
        let grant = crate::tools::machine::MachineAccess {
            roots: vec![fs_tool.workspace_root().to_owned()],
            denied: Vec::new(),
        };
        fs_tool.exclusions = Some(Arc::new(grant));
        let discovery = DiscoveryTool::from_fstool(&fs_tool);

        let dir = discovery
            .directory(".")
            .expect("directory('.') must succeed");
        drop(dir);
        let listing = discovery.list_dir(".").expect("list_dir('.') must succeed");
        assert!(listing.text.contains("visible.txt"), "{}", listing.text);
        assert!(!listing.text.contains(".kepik"), "{}", listing.text);
    }
}

#[cfg(not(windows))]
use crate::tools::capability::ResolvedParent;
use crate::tools::capability::RootedDir;
use fs2::FileExt;
use similar::TextDiff;
use std::fs;
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use unicode_width::UnicodeWidthStr;

/// Platform-independent Windows path and lexical containment helpers.
///
/// Always compiled on every target so Windows escape vectors, verbatim prefix
/// normalization, case-insensitive root containment, and NTFS reparse-point
/// attribute checks can be tested directly on Linux CI as well as enforced at
/// runtime on Windows.
pub mod windows_containment {
    use std::io::{self, ErrorKind};

    /// Win32 `FILE_ATTRIBUTE_REPARSE_POINT` (0x0400): set on NTFS symlinks,
    /// directory junctions, mount points, and AppExecLinks.
    pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

    /// Win32 `FILE_ATTRIBUTE_DEVICE` (0x0040): reserved for system devices.
    pub const FILE_ATTRIBUTE_DEVICE: u32 = 0x0000_0040;

    /// Win32 `FILE_FLAG_OPEN_REPARSE_POINT` (0x0020_0000): instruct
    /// `CreateFileW` not to follow a reparse point on open, closing the TOCTOU
    /// window between `symlink_metadata` and `OpenOptions::open`.
    pub const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

    const RESERVED_DOS_DEVICES: [&str; 24] = [
        "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM1", "COM2", "COM3", "COM4", "COM5",
        "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7",
        "LPT8", "LPT9",
    ];

    /// Return `true` if a Win32 file-attributes bitmask marks a reparse point
    /// (NTFS symlink, directory junction, volume mount point, etc.).
    pub const fn is_reparse_point(file_attributes: u32) -> bool {
        (file_attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }

    /// Return `true` if a Win32 file-attributes bitmask marks a system device.
    pub const fn is_device_attribute(file_attributes: u32) -> bool {
        (file_attributes & FILE_ATTRIBUTE_DEVICE) != 0
    }

    /// Return `true` if a single path component names a reserved DOS device
    /// (`CON`, `PRN`, `AUX`, `NUL`, `COM1`-`COM9`, `LPT1`-`LPT9`, `CONIN$`,
    /// `CONOUT$`, or superscript COM/LPT variants), with or without extensions
    /// or trailing spaces.
    pub fn is_reserved_dos_device_name(component: &str) -> bool {
        let stem = component
            .split('.')
            .next()
            .unwrap_or(component)
            .trim_end_matches(' ');
        if RESERVED_DOS_DEVICES
            .iter()
            .any(|device| stem.eq_ignore_ascii_case(device))
        {
            return true;
        }
        matches!(
            stem.to_ascii_uppercase().as_str(),
            "COM\u{00B9}"
                | "COM\u{00B2}"
                | "COM\u{00B3}"
                | "LPT\u{00B9}"
                | "LPT\u{00B2}"
                | "LPT\u{00B3}"
        )
    }

    /// Validate a relative path against all Windows path-escape classes and
    /// return its clean, non-empty path components.
    ///
    /// Rejects:
    /// - empty paths, NUL bytes, and ASCII control characters (`< 0x20`)
    /// - absolute / rooted paths (`/foo`, `\foo`)
    /// - UNC paths (`\\server\share`, `//server/share`)
    /// - device and verbatim prefixes (`\\?\`, `\\.\`, `\??\`)
    /// - drive-letter and drive-relative prefixes (`C:\foo`, `C:/foo`, `C:foo`)
    /// - NTFS Alternate Data Streams (`file.txt:stream`, `file.txt::$DATA`)
    /// - parent directory traversal (`..`)
    /// - illegal Windows filename characters (`< > : " | ? *`)
    /// - trailing dots or spaces (which Win32 silently strips)
    /// - reserved DOS device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`-`COM9`,
    ///   `LPT1`-`LPT9`, with or without extensions)
    pub fn validate_windows_relative_path(path: &str) -> io::Result<Vec<String>> {
        if path.is_empty() || path.contains('\0') {
            return Err(denied("empty or NUL path"));
        }
        if path.bytes().any(|byte| byte < 0x20) {
            return Err(denied("path contains control character"));
        }
        if path.starts_with(r"\\?\")
            || path.starts_with(r"\\.\")
            || path.starts_with(r"\??\")
            || path.starts_with("//?/")
            || path.starts_with("//./")
        {
            return Err(denied("Windows device or verbatim prefix is not allowed"));
        }
        if path.starts_with(r"\\") || path.starts_with("//") {
            return Err(denied("UNC path is not allowed"));
        }
        if path.starts_with('/') || path.starts_with('\\') {
            return Err(denied("absolute or rooted path is not allowed"));
        }
        let bytes = path.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return Err(denied("Windows drive prefix is not allowed"));
        }

        let mut components = Vec::new();
        for segment in path.split(['/', '\\']) {
            if segment.is_empty() || segment == "." {
                continue;
            }
            if segment == ".." {
                return Err(denied("parent traversal is not allowed"));
            }
            if segment.contains(':') {
                return Err(denied(
                    "alternate data stream or drive specifier is not allowed",
                ));
            }
            if segment
                .chars()
                .any(|ch| matches!(ch, '<' | '>' | '"' | '|' | '?' | '*'))
            {
                return Err(denied(
                    "path component contains invalid Windows filename character",
                ));
            }
            if segment.ends_with('.') || segment.ends_with(' ') {
                return Err(denied("path component has unsafe trailing dot or space"));
            }
            if is_reserved_dos_device_name(segment) {
                return Err(denied("reserved Windows device name is not allowed"));
            }
            components.push(segment.to_owned());
        }

        if components.is_empty() {
            return Err(denied("path has no filename"));
        }
        Ok(components)
    }

    /// Normalize a Windows path string by stripping `\\?\` (and converting
    /// `\\?\UNC\` to `\\`), unifying separators to `\`, collapsing repeated
    /// internal separators, and trimming trailing separators (except on a
    /// drive root such as `C:\`).
    pub fn normalize_windows_verbatim_path(path: &str) -> String {
        let unified = path.replace('/', "\\");
        let stripped = if let Some(rest) = unified.strip_prefix(r"\\?\") {
            if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case(r"UNC\") {
                format!(r"\\{}", &rest[4..])
            } else {
                rest.to_owned()
            }
        } else {
            unified
        };

        let is_unc = stripped.starts_with(r"\\");
        let body = if is_unc {
            stripped.trim_start_matches('\\')
        } else {
            stripped.as_str()
        };

        let mut collapsed = String::with_capacity(stripped.len());
        if is_unc {
            collapsed.push_str(r"\\");
        }
        let mut prev_slash = false;
        for ch in body.chars() {
            if ch == '\\' {
                if !prev_slash {
                    collapsed.push('\\');
                }
                prev_slash = true;
            } else {
                collapsed.push(ch);
                prev_slash = false;
            }
        }

        let bytes = collapsed.as_bytes();
        let is_drive_root = bytes.len() == 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\';
        if !is_drive_root {
            while collapsed.ends_with('\\') && (!is_unc || collapsed.len() > 2) {
                collapsed.pop();
            }
        }
        collapsed
    }

    /// Return `true` iff `candidate` is lexically equal to or strictly beneath
    /// `root` under Windows case-insensitive path-boundary rules after
    /// normalizing `\\?\` / `\\?\UNC\` verbatim prefixes.
    ///
    /// Rejects prefix confusion (`C:\work` vs `C:\workspace`), cross-drive
    /// paths (`C:` vs `D:`), UNC/drive mismatches, device namespaces (`\\.\`),
    /// NUL bytes, and any unnormalized `.` or `..` components.
    pub fn is_contained_in_windows_root(root: &str, candidate: &str) -> bool {
        if root.is_empty()
            || candidate.is_empty()
            || root.contains('\0')
            || candidate.contains('\0')
        {
            return false;
        }
        if is_device_namespace(root) || is_device_namespace(candidate) {
            return false;
        }

        let norm_root = normalize_windows_verbatim_path(root);
        let norm_candidate = normalize_windows_verbatim_path(candidate);

        let Some((root_unc, root_parts)) = split_normalized_windows_path(&norm_root) else {
            return false;
        };
        let Some((cand_unc, cand_parts)) = split_normalized_windows_path(&norm_candidate) else {
            return false;
        };
        if root_unc != cand_unc || cand_parts.len() < root_parts.len() {
            return false;
        }
        root_parts
            .iter()
            .zip(cand_parts.iter())
            .all(|(r, c)| r.to_lowercase() == c.to_lowercase())
    }

    fn is_device_namespace(path: &str) -> bool {
        path.starts_with(r"\\.\")
            || path.starts_with(r"\??\")
            || path.starts_with("//./")
            || path.starts_with("/??/")
    }

    fn split_normalized_windows_path(path: &str) -> Option<(bool, Vec<&str>)> {
        if let Some(rest) = path.strip_prefix(r"\\") {
            let parts: Vec<&str> = rest.split('\\').filter(|s| !s.is_empty()).collect();
            if parts.len() < 2 || parts.iter().any(|s| *s == "." || *s == "..") {
                return None;
            }
            return Some((true, parts));
        }

        let bytes = path.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            // Require either bare `C:` or `C:\...` (reject drive-relative `C:foo`).
            if bytes.len() > 2 && bytes[2] != b'\\' {
                return None;
            }
            let parts: Vec<&str> = path.split('\\').filter(|s| !s.is_empty()).collect();
            if parts.is_empty() || parts.iter().any(|s| *s == "." || *s == "..") {
                return None;
            }
            return Some((false, parts));
        }

        None
    }

    fn denied(message: &str) -> io::Error {
        io::Error::new(ErrorKind::PermissionDenied, message)
    }
}

const DEFAULT_READ_LIMIT: usize = 400;
const MAX_READ_LIMIT: usize = 20_000;
/// Hard bound on bytes read into memory by a single `read` call.
const MAX_READ_BYTES: u64 = 8 * 1024 * 1024;
const TEMP_ATTEMPTS: u32 = 128;

/// A clone shares the open directory handle; it does not resolve the path again.
#[derive(Clone, Debug)]
pub struct FsTool {
    workspace_root: PathBuf,
    rooted: Arc<RootedDir>,
    pub(super) exclusions: Option<Arc<super::machine::MachineAccess>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EditResult {
    pub path: PathBuf,
    pub diff: String,
    pub bytes_written: usize,
    pub(super) first_changed_line: usize,
}

// The search span can include arbitrarily long unchanged context for
// uniqueness. Anchor the receipt to the first actual change for both tools.
fn first_changed_line(before: &str, after: &str) -> usize {
    before
        .split_inclusive('\n')
        .zip(after.split_inclusive('\n'))
        .take_while(|(a, b)| a == b)
        .count()
}

/// Publication occurred, but the operation could not confirm its final outcome.
#[derive(Debug)]
struct AfterPublication(io::Error);

impl std::fmt::Display for AfterPublication {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, formatter)
    }
}

impl std::error::Error for AfterPublication {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

pub(super) fn after_publication(error: io::Error) -> io::Error {
    io::Error::new(error.kind(), AfterPublication(error))
}

pub(super) fn publication_occurred(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|cause| cause.is::<AfterPublication>())
}

impl FsTool {
    pub fn new(workspace_root: impl AsRef<Path>) -> io::Result<Self> {
        let root = fs::canonicalize(workspace_root)?;
        if !root.is_dir() {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                "workspace is not a directory",
            ));
        }
        #[cfg(windows)]
        verify_windows_no_reparse_dir(&root)?;
        let rooted = Arc::new(RootedDir::new(root.clone())?);
        Ok(Self {
            workspace_root: root,
            rooted,
            exclusions: None,
        })
    }

    fn check_path(&self, path: &Path) -> io::Result<()> {
        if self
            .exclusions
            .as_ref()
            .is_some_and(|grant| !grant.allows(path))
        {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "Protected state is unavailable to file tools",
            ));
        }
        Ok(())
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    /// Return (device, inode) from the pinned root descriptor, not its pathname.
    pub fn bound_root_identity(&self) -> io::Result<(u64, u64)> {
        self.rooted.root_identity()
    }

    /// Duplicate the session-pinned root descriptor so a companion tool (the
    /// read-only discovery family) observes the SAME open directory as this
    /// capability instead of re-pinning the root by path per call. The
    /// duplicate is a fresh owned descriptor over the same directory entry.
    pub(crate) fn dup_rooted_dir(&self) -> io::Result<crate::tools::capability::RootedDir> {
        #[cfg(any(target_os = "linux", windows))]
        {
            self.rooted.dup()
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            RootedDir::new(self.workspace_root.clone())
        }
    }

    /// Check that the configured path still names the directory opened for
    /// this capability. Effects continue to use the held handle, not the path.
    pub fn verify_root_path(&self) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt;

            let metadata = fs::symlink_metadata(&self.workspace_root)?;
            if metadata.is_dir()
                && self.bound_root_identity()? == (metadata.dev(), metadata.ino())
                && self.workspace_root.canonicalize()? == self.workspace_root
            {
                return Ok(());
            }
            Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "open workspace no longer matches its configured path",
            ))
        }
        #[cfg(windows)]
        {
            verify_windows_root_path(&self.workspace_root)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            Err(io::Error::new(
                ErrorKind::Unsupported,
                "pinned workspace containment is only available on Linux and Windows",
            ))
        }
    }

    /// Resolve an existing relative path beneath the workspace root.
    ///
    /// This method is retained for diagnostics. The returned pathname is not
    /// effect authority; reads and edits retain the component-wise directory
    /// handles produced by `RootedDir` instead.
    pub fn resolve(&self, path: &str) -> io::Result<PathBuf> {
        #[cfg(windows)]
        {
            let resolved = resolve_windows_parent(&self.workspace_root, path)?;
            let _file = open_windows_regular_read(&resolved)?;
            Ok(resolved.display_path)
        }
        #[cfg(not(windows))]
        {
            let resolved = self.rooted.resolve_parent(path)?;
            let file = open_regular_read_handle(&resolved)?;
            reject_hard_link_for_mutation(&file, HardLinkUse::Read)?;
            Ok(resolved.display_path)
        }
    }

    /// Resolve a relative create destination's parent.
    ///
    /// The returned pathname is diagnostic only. Effectful operations use the
    /// retained directory descriptor so a symlink swap cannot redirect them.
    pub fn resolve_for_create(&self, path: &str) -> io::Result<PathBuf> {
        #[cfg(windows)]
        {
            let resolved = resolve_windows_parent(&self.workspace_root, path)?;
            Ok(resolved.display_path)
        }
        #[cfg(not(windows))]
        {
            let resolved = self.rooted.resolve_parent(path)?;
            Ok(resolved.display_path)
        }
    }

    /// Ensure a relative subdirectory chain exists beneath the workspace root
    /// without traversing or following symlinks or NTFS reparse points.
    pub fn ensure_dir_all(&self, relative_dir: &str) -> io::Result<PathBuf> {
        if self.exclusions.is_some() {
            self.check_path(&self.workspace_root.join(relative_dir))?;
        }
        #[cfg(target_os = "linux")]
        {
            let components = crate::tools::capability::validate_relative(relative_dir)?;
            let _dir = self.rooted.ensure_dir_all(relative_dir)?;
            let mut display_path = self.workspace_root.clone();
            for component in components {
                display_path.push(component);
            }
            Ok(display_path)
        }
        #[cfg(windows)]
        {
            windows_ensure_dir_all(
                &self.workspace_root,
                relative_dir,
                self.exclusions.as_deref(),
            )
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = relative_dir;
            Err(io::Error::new(
                ErrorKind::Unsupported,
                "race-resistant filesystem containment is unavailable on this platform",
            ))
        }
    }

    pub fn edit_file(
        &self,
        path: &str,
        expected: &str,
        replacement: &str,
    ) -> io::Result<EditResult> {
        if self.exclusions.is_some() {
            self.check_path(&self.workspace_root.join(path))?;
        }
        #[cfg(windows)]
        {
            self.edit_file_windows(path, expected, replacement)
        }
        #[cfg(not(windows))]
        {
            let resolved = self.rooted.resolve_parent(path)?;
            let lock = open_lock(&resolved)?;
            lock.lock_exclusive()?;

            // The hard-link policy is deliberately asymmetric: reads are pinned to
            // an already-open inode and are safe, while mutation refuses nlink > 1.
            // Replacing one name of a multiply-linked inode would silently split the
            // names and make rollback/publish semantics ambiguous.
            let mut target = match open_regular_read_handle(&resolved) {
                Ok(file) => {
                    reject_hard_link_for_mutation(&file, HardLinkUse::Mutation)?;
                    Some(TargetSnapshot::from_file(file)?)
                }
                Err(error) if error.kind() == ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            };
            let old = match target.as_mut() {
                Some(snapshot) => read_utf8(&mut snapshot.file)?,
                None => String::new(),
            };
            if old != expected {
                return Err(io::Error::new(
                    ErrorKind::AlreadyExists,
                    "edit precondition failed; file was not changed",
                ));
            }
            let diff = TextDiff::from_lines(old.as_str(), replacement)
                .unified_diff()
                .header(path, path)
                .to_string();

            // Refuse if the resolved parent was moved out of the root after the
            // component-wise walk. All subsequent operations use this held fd.
            self.rooted
                .ensure_parent_is_beneath_root(&resolved.directory)?;
            atomic_replace(
                &resolved,
                replacement.as_bytes(),
                target.as_ref(),
                fs::File::sync_all,
            )?;
            FileExt::unlock(&lock).map_err(after_publication)?;
            Ok(EditResult {
                path: resolved.display_path,
                diff,
                bytes_written: replacement.len(),
                first_changed_line: first_changed_line(expected, replacement),
            })
        }
    }

    #[cfg(windows)]
    fn edit_file_windows(
        &self,
        path: &str,
        expected: &str,
        replacement: &str,
    ) -> io::Result<EditResult> {
        let resolved = resolve_windows_parent(&self.workspace_root, path)?;
        self.check_path(&resolved.parent_dir.join(&resolved.name))?;
        let lock = windows_publication_lock(&self.workspace_root, &resolved)?;

        let (old, existed) = match open_windows_regular_read(&resolved) {
            Ok(mut file) => {
                if self.exclusions.is_some() {
                    super::machine::check_file(&file)?;
                }
                let content = read_utf8(&mut file)?;
                // Close the target handle before atomic replacement on Windows.
                drop(file);
                (content, true)
            }
            Err(error) if error.kind() == ErrorKind::NotFound => (String::new(), false),
            Err(error) => return Err(error),
        };
        if old != expected {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                "edit precondition failed; file was not changed",
            ));
        }
        let diff = TextDiff::from_lines(old.as_str(), replacement)
            .unified_diff()
            .header(path, path)
            .to_string();

        windows_atomic_replace(
            &self.workspace_root,
            &resolved,
            replacement.as_bytes(),
            existed,
        )?;
        FileExt::unlock(&lock).map_err(after_publication)?;
        Ok(EditResult {
            path: resolved.display_path,
            diff,
            bytes_written: replacement.len(),
            first_changed_line: first_changed_line(expected, replacement),
        })
    }

    /// Locate a single exact span on a capability-bound snapshot. Re-read and
    /// compare the entire snapshot under the normal publication lock so an
    /// intervening change outside the matched span also refuses the edit.
    pub(super) fn edit_span(
        &self,
        path: &str,
        needle: &str,
        replacement: &str,
        label: Option<&str>,
    ) -> io::Result<(EditResult, String)> {
        if needle.is_empty() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "old_str cannot be empty",
            ));
        }
        let (mut file, _) = self.open_read_target(path, label.unwrap_or(path))?;
        let original = read_utf8(&mut file)?;
        drop(file);
        let not_found = || {
            let mut message =
                "edit precondition failed: old_str not found. Read the current lines and match them exactly."
                    .to_owned();
            if let Some(hint) = closest_match_hint(&original, needle) {
                message.push('\n');
                message.push_str(&hint);
            }
            io::Error::new(ErrorKind::AlreadyExists, message)
        };
        let multiple_matches = || {
            io::Error::new(
                ErrorKind::AlreadyExists,
                "edit precondition failed: old_str matches multiple locations. Include more surrounding text.",
            )
        };
        let (start, matched_len, effective_replacement): (usize, usize, std::borrow::Cow<'_, str>) =
            if let Some(start) = original.find(needle) {
                // A second occurrence may overlap the first ("aaa" contains "aa" twice).
                if original.rfind(needle) != Some(start) {
                    return Err(multiple_matches());
                }
                (start, needle.len(), std::borrow::Cow::Borrowed(replacement))
            } else if original.contains("\r\n") && !needle.contains('\r') && needle.contains('\n') {
                let crlf_needle = needle.replace('\n', "\r\n");
                let start = original.find(&crlf_needle).ok_or_else(not_found)?;
                if original.rfind(&crlf_needle) != Some(start) {
                    return Err(multiple_matches());
                }
                let effective_replacement = if replacement.contains('\r') {
                    std::borrow::Cow::Borrowed(replacement)
                } else {
                    std::borrow::Cow::Owned(replacement.replace('\n', "\r\n"))
                };
                (start, crlf_needle.len(), effective_replacement)
            } else {
                return Err(not_found());
            };
        let end = start + matched_len;
        let size = (original.len() - matched_len).saturating_add(effective_replacement.len());
        if size > MAX_READ_BYTES as usize {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "edited file would exceed the maximum file size",
            ));
        }
        let mut updated = String::with_capacity(size);
        updated.push_str(&original[..start]);
        updated.push_str(&effective_replacement);
        updated.push_str(&original[end..]);
        let edit = self.edit_file(path, &original, &updated)?;
        // Return exactly the bytes committed under the lock, without reopening the path.
        Ok((edit, updated))
    }

    pub fn read_file(&self, path: &str, max_lines: usize) -> io::Result<String> {
        self.read_page(path, 1, max_lines)
    }

    pub(super) fn read_page(
        &self,
        path: &str,
        offset: usize,
        max_lines: usize,
    ) -> io::Result<String> {
        self.read_page_as(path, offset, max_lines, None)
    }

    pub(super) fn read_page_as(
        &self,
        path: &str,
        offset: usize,
        max_lines: usize,
        label: Option<&str>,
    ) -> io::Result<String> {
        if offset == 0 {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "read offset starts at 1",
            ));
        }
        let (file, display_path) = self.open_read_target(path, label.unwrap_or(path))?;
        format_read_output(
            file,
            label.map(Path::new).unwrap_or(&display_path),
            offset,
            max_lines,
        )
    }

    fn open_read_target(&self, path: &str, display: &str) -> io::Result<(fs::File, PathBuf)> {
        if self.exclusions.is_some() {
            self.check_path(&self.workspace_root.join(path))?;
        }
        // A display label may be absolute or an alias. Only the relative
        // path can participate in capability resolution.
        #[cfg(windows)]
        let resolved = resolve_windows_parent(&self.workspace_root, path);
        #[cfg(not(windows))]
        let resolved = self.rooted.resolve_parent(path);
        let resolved = resolved.map_err(|error| read_error(display, error))?;

        #[cfg(windows)]
        let opened = {
            self.check_path(&resolved.parent_dir.join(&resolved.name))?;
            open_windows_regular_read(&resolved)
        };
        #[cfg(not(windows))]
        let opened = open_regular_read_handle(&resolved);

        let file = match opened {
            Ok(file) => file,
            #[cfg(any(target_os = "linux", windows))]
            Err(error) if error.kind() == ErrorKind::NotFound => {
                // Inspect only the resolved parent, never a guessed ancestor.
                #[cfg(target_os = "linux")]
                let listing = {
                    use std::os::fd::AsRawFd;
                    self.rooted
                        .ensure_resolved_parent_beneath_root(&resolved)
                        .and_then(|_| {
                            fs::read_dir(format!(
                                "/proc/self/fd/{}",
                                resolved.directory.as_raw_fd()
                            ))
                        })
                };
                #[cfg(windows)]
                let listing =
                    ensure_windows_parent_contained(&self.workspace_root, &resolved.parent_dir)
                        .and_then(|_| fs::read_dir(&resolved.parent_dir));
                let suggestions = listing
                    .map(|entries| {
                        self.rank_suggestions(entries, Path::new(path), Path::new(display))
                    })
                    .unwrap_or_default();
                if suggestions.is_empty() {
                    return Err(read_error(display, error));
                }
                return Err(io::Error::new(
                    ErrorKind::NotFound,
                    format!(
                        "error: no such file: {display}\ndid you mean: {}",
                        suggestions.join(", ")
                    ),
                ));
            }
            Err(error) => return Err(read_error(display, error)),
        };
        if self.exclusions.is_some() {
            super::machine::check_file(&file)?;
        }
        #[cfg(not(windows))]
        reject_hard_link_for_mutation(&file, HardLinkUse::Read)?;
        Ok((file, resolved.display_path))
    }

    /// Siblings share their entire directory prefix, so it is never evidence
    /// of similarity. Keep both the scan and the number of handle probes small.
    #[cfg(any(target_os = "linux", windows))]
    fn rank_suggestions(
        &self,
        listing: fs::ReadDir,
        requested: &Path,
        display: &Path,
    ) -> Vec<String> {
        const MAX_ENTRIES: usize = 512;
        const MAX_PROBES: usize = 12;
        const MAX_RESULTS: usize = 3;
        let Some(name) = requested.file_name().and_then(|name| name.to_str()) else {
            return Vec::new();
        };
        // A common extension alone is also a poor reason to suggest a file.
        let stem = requested
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(name);
        let limit = (stem.chars().count() * 2 / 5).min(3);
        if limit == 0 || name.chars().count() > 255 {
            return Vec::new();
        }
        let mut near = listing
            .take(MAX_ENTRIES)
            .flatten()
            .filter_map(|entry| {
                let candidate = entry.file_name().into_string().ok()?;
                if candidate == name
                    || candidate.chars().any(char::is_control)
                    || candidate.starts_with('.') != name.starts_with('.')
                {
                    return None;
                }
                let distance = edit_distance(name, &candidate, limit)?;
                let relative = requested.with_file_name(&candidate);
                self.check_path(&self.workspace_root.join(&relative)).ok()?;
                if !entry.file_type().ok()?.is_file() {
                    return None;
                }
                Some((distance, candidate))
            })
            .collect::<Vec<_>>();
        near.sort_unstable();
        near.into_iter()
            .take(MAX_PROBES)
            .filter_map(|(_, candidate)| {
                let relative = requested.with_file_name(&candidate);
                let label = display.with_file_name(&candidate);
                // Recheck the entry with the same rooted walker. No file
                // contents are read and a vanished sibling cannot recurse.
                if let Some(grant) = &self.exclusions {
                    if label.is_absolute() {
                        grant.target(label.to_str()?).ok()?;
                    }
                }
                let file = self.rooted.open_evidence_file(relative.to_str()?).ok()??;
                if self.exclusions.is_some() {
                    super::machine::check_file(&file).ok()?;
                }
                label.into_os_string().into_string().ok()
            })
            .take(MAX_RESULTS)
            .collect()
    }

    pub fn default_read_limit() -> usize {
        DEFAULT_READ_LIMIT
    }

    pub fn max_read_limit() -> usize {
        MAX_READ_LIMIT
    }
}

/// Find the closest contiguous line window in `content` when `old_str` fails to
/// match exactly, returning a bounded 1-based snippet so callers can see
/// indentation or minor token drift without a wasted read round-trip.
pub(super) fn closest_match_hint(content: &str, old_str: &str) -> Option<String> {
    const MAX_FILE_BYTES: usize = 200_000;
    const MAX_NEEDLE_LINES: usize = 40;
    const MAX_DISPLAY_LINES: usize = 12;
    const MAX_HINT_CHARS: usize = 800;
    const ANCHOR_MIN_CHARS: usize = 12;

    if content.len() > MAX_FILE_BYTES {
        return None;
    }
    let needle_lines: Vec<&str> = old_str.lines().collect();
    let n = needle_lines.len();
    if n == 0 || n > MAX_NEEDLE_LINES {
        return None;
    }
    let non_empty_needle: Vec<&str> = needle_lines
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect();
    if non_empty_needle.is_empty() {
        return None;
    }
    let file_lines: Vec<&str> = content.lines().collect();
    if file_lines.is_empty() {
        return None;
    }
    let file_trimmed: Vec<&str> = file_lines.iter().map(|line| line.trim()).collect();

    let mut needle_masks: std::collections::HashMap<&str, u64> =
        std::collections::HashMap::with_capacity(non_empty_needle.len());
    let mut anchor_mask = 0u64;
    for (idx, line) in non_empty_needle.iter().enumerate() {
        let bit = 1u64 << idx;
        *needle_masks.entry(*line).or_insert(0) |= bit;
        if line.chars().count() >= ANCHOR_MIN_CHARS {
            anchor_mask |= bit;
        }
    }

    let line_masks: Vec<u64> = file_trimmed
        .iter()
        .map(|line| needle_masks.get(line).copied().unwrap_or(0))
        .collect();

    let mut window_sizes = Vec::with_capacity(3);
    for candidate in [n, n.saturating_sub(1), n + 1] {
        let clamped = candidate.clamp(1, file_lines.len());
        if !window_sizes.contains(&clamped) {
            window_sizes.push(clamped);
        }
    }

    #[derive(Clone, Copy)]
    struct BestWindow {
        start: usize,
        end: usize,
        matched: usize,
        has_anchor: bool,
        exact_len: bool,
        aligned: usize,
    }

    let mut best: Option<BestWindow> = None;
    for win_len in window_sizes {
        let mut nonzero = line_masks[..win_len]
            .iter()
            .filter(|&&mask| mask != 0)
            .count();
        for start in 0..=file_lines.len() - win_len {
            if start > 0 {
                if line_masks[start - 1] != 0 {
                    nonzero -= 1;
                }
                if line_masks[start + win_len - 1] != 0 {
                    nonzero += 1;
                }
            }
            if nonzero == 0 {
                continue;
            }
            let end = start + win_len;
            let mut used = 0u64;
            for &mask in &line_masks[start..end] {
                let available = mask & !used;
                if available != 0 {
                    used |= available & available.wrapping_neg();
                }
            }
            let matched = used.count_ones() as usize;
            let has_anchor = (used & anchor_mask) != 0;
            let exact_len = win_len == n;
            let aligned = usize::from(file_trimmed[start] == non_empty_needle[0])
                + usize::from(
                    file_trimmed[end - 1] == non_empty_needle[non_empty_needle.len() - 1],
                )
                + if win_len == non_empty_needle.len() {
                    file_trimmed[start..end]
                        .iter()
                        .zip(non_empty_needle.iter())
                        .filter(|(a, b)| a == b)
                        .count()
                } else {
                    0
                };
            let candidate = BestWindow {
                start,
                end,
                matched,
                has_anchor,
                exact_len,
                aligned,
            };
            let replaces = match best {
                None => true,
                Some(cur) => {
                    (
                        candidate.matched,
                        candidate.has_anchor,
                        candidate.exact_len,
                        candidate.aligned,
                    ) > (cur.matched, cur.has_anchor, cur.exact_len, cur.aligned)
                }
            };
            if replaces {
                best = Some(candidate);
            }
        }
    }

    let best = best?;
    if best.matched * 2 < non_empty_needle.len() && !best.has_anchor {
        return None;
    }

    // Scrub multi-line [secret]...[/secret] spans on the full text before slicing
    // so a window boundary never reveals half of a marked secret.
    let redacted_full;
    let display_lines: Vec<&str> = if content
        .as_bytes()
        .windows(8)
        .any(|window| window.eq_ignore_ascii_case(b"[secret]"))
    {
        redacted_full = crate::storage::redaction::redact_secret_spans(content);
        redacted_full.lines().collect()
    } else {
        file_lines
    };
    if best.start >= display_lines.len() {
        return None;
    }
    let display_end = best.end.min(display_lines.len());
    let shown_end = display_end.min(best.start + MAX_DISPLAY_LINES);
    let mut raw = format!("Closest match (lines {}-{}):", best.start + 1, display_end);
    for (offset, line) in display_lines[best.start..shown_end].iter().enumerate() {
        raw.push_str(&format!("\n{:>5}\t{line}", best.start + 1 + offset));
    }
    if display_end > shown_end {
        raw.push_str(&format!("\n... (+{} more lines)", display_end - shown_end));
    }

    let safe = crate::storage::redaction::redact_text_serving(&raw);
    if safe.chars().count() <= MAX_HINT_CHARS {
        return Some(safe);
    }
    let suffix = "\n...";
    let keep = MAX_HINT_CHARS.saturating_sub(suffix.chars().count());
    let mut truncated: String = safe.chars().take(keep).collect();
    truncated.push_str(suffix);
    Some(truncated)
}

/// Parse only the host's numbered page header, never file contents. The
/// total may refer to a capped prefix, so it is not evidence of EOF.
pub(crate) fn read_range(text: &str) -> Option<(usize, usize, usize)> {
    let (_, suffix) = text.lines().next()?.rsplit_once("  (")?;
    let (total, range) = suffix.split_once(" lines, showing ")?;
    let total = total.parse::<usize>().ok()?;
    let (lo, hi) = range.strip_suffix(')')?.split_once('-')?;
    let lo = lo.parse::<usize>().ok()?;
    let hi = hi.parse::<usize>().ok()?;
    (lo > 0 && ((lo <= hi && hi <= total) || (lo, hi, total) == (1, 0, 0)))
        .then_some((lo, hi, total))
}

fn format_read_output(
    file: fs::File,
    display_path: &Path,
    offset: usize,
    max_lines: usize,
) -> io::Result<String> {
    let limit = max_lines.clamp(1, MAX_READ_LIMIT);
    let mut bytes = Vec::new();
    file.take(MAX_READ_BYTES + 1).read_to_end(&mut bytes)?;
    let capped = bytes.len() as u64 > MAX_READ_BYTES;
    if capped {
        bytes.truncate(MAX_READ_BYTES as usize);
    }
    let decoded = super::text::decode(&bytes, capped)?;
    let content = decoded.body;
    let invalid_at = decoded.invalid_at;
    let text_boundary = invalid_at.map(|at| format!(
        "Text preview stopped at invalid UTF-8 at byte {at}. The read tool uses line offsets and cannot page past this point."
    ));
    let total = content.lines().count();
    if total == 0 {
        if let Some(reason) = text_boundary {
            return Err(io::Error::new(ErrorKind::InvalidData, reason));
        }
    }
    if offset > 1 && offset > total {
        let message = if let Some(reason) = text_boundary {
            format!("offset {offset} exceeds the readable prefix of {total} lines. {reason}")
        } else if capped {
            format!("offset {offset} exceeds the readable prefix of {total} lines ({MAX_READ_BYTES} byte cap)")
        } else {
            format!("offset {offset} exceeds the file length of {total} lines")
        };
        return Err(io::Error::new(ErrorKind::InvalidInput, message));
    }
    let skip = offset - 1;
    let shown = (total - skip).min(limit);
    let last = skip + shown;
    let mut output = format!(
        "{}  ({total} lines, showing {offset}-{last})",
        display_path.display()
    );
    if total == 0 {
        output.push_str("\n(empty file)");
    } else {
        output.push('\n');
        for (index, line) in content.lines().skip(skip).take(shown).enumerate() {
            let _width = UnicodeWidthStr::width(line);
            if index > 0 {
                output.push('\n');
            }
            output.push_str(&format!("{:>5}\t{line}", index + offset));
        }
    }
    if let Some(encoding) = decoded.encoding {
        output.push_str(&format!("\n(text preview decoded as {encoding})"));
    }
    if let Some(reason) = text_boundary {
        output.push('\n');
        output.push_str(&reason);
    } else if capped {
        output.push_str(&format!(
            "\n... (truncated: file larger than {MAX_READ_BYTES} bytes)"
        ));
    }
    if total > last {
        output.push_str(&format!(
            "\n... (truncated after {limit} lines) Next offset: {}",
            last + 1
        ));
    }
    Ok(output)
}

fn read_error(path: &str, error: io::Error) -> io::Error {
    if error.kind() == ErrorKind::NotFound {
        io::Error::new(ErrorKind::NotFound, format!("error: no such file: {path}"))
    } else {
        error
    }
}

/// Levenshtein distance over scalar values. Only cells within the allowed
/// edit band can be part of a match, even for long, almost identical names.
#[cfg(any(target_os = "linux", windows))]
fn edit_distance(left: &str, right: &str, limit: usize) -> Option<usize> {
    let len = left.chars().count();
    let right = right.chars().collect::<Vec<_>>();
    if len.abs_diff(right.len()) > limit {
        return None;
    }
    let mut previous = (0..=right.len()).collect::<Vec<_>>();
    let mut current = vec![limit + 1; previous.len()];
    for (row, left_char) in left.chars().enumerate() {
        let start = row.saturating_sub(limit);
        let end = (row + limit + 1).min(right.len());
        current[start] = if start == 0 { row + 1 } else { limit + 1 };
        for column in start..end {
            let cost = usize::from(left_char != right[column]);
            current[column + 1] = (current[column] + 1)
                .min(previous[column + 1] + 1)
                .min(previous[column] + cost);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    (previous[right.len()] <= limit).then_some(previous[right.len()])
}

#[cfg(not(windows))]
#[derive(Clone, Copy)]
enum HardLinkUse {
    Read,
    Mutation,
}

#[cfg(not(windows))]
fn reject_hard_link_for_mutation(file: &fs::File, usage: HardLinkUse) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if matches!(usage, HardLinkUse::Mutation) && file.metadata()?.nlink() > 1 {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "refusing to mutate a target with multiple hard links",
            ));
        }
    }
    let _ = usage;
    Ok(())
}

#[cfg(target_os = "linux")]
fn component_cstring(value: &std::ffi::OsStr) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(value.as_bytes()).map_err(|_| invalid_path())
}

#[cfg(target_os = "linux")]
pub(crate) fn open_regular_read_handle(resolved: &ResolvedParent) -> io::Result<fs::File> {
    use std::os::fd::{AsRawFd, FromRawFd};

    let name = component_cstring(&resolved.name)?;
    // SAFETY: `resolved.directory` owns a live dirfd for the borrow and `name`
    // is a NUL-terminated `CString` that outlives the call; `openat` only reads
    // the path and its fd is checked below.
    let fd = unsafe {
        libc::openat(
            resolved.directory.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is the non-negative result of the `openat` above and has no
    // other owner.
    let file = unsafe { fs::File::from_raw_fd(fd) };
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "filesystem target is not a regular file",
        ));
    }
    Ok(file)
}

#[cfg(not(any(target_os = "linux", windows)))]
fn open_regular_read_handle(_resolved: &ResolvedParent) -> io::Result<fs::File> {
    Err(io::Error::new(
        ErrorKind::Unsupported,
        "race-resistant filesystem containment is unavailable on this platform",
    ))
}

#[cfg(target_os = "linux")]
fn open_lock(resolved: &ResolvedParent) -> io::Result<fs::File> {
    use std::os::fd::{AsRawFd, FromRawFd};

    let lock_name =
        std::ffi::OsString::from(format!(".{}.kepik.lock", resolved.name.to_string_lossy()));
    let lock_name = component_cstring(&lock_name)?;
    // SAFETY: `resolved.directory` owns a live dirfd for the borrow, `lock_name`
    // is NUL-terminated and outlives the call, and `0o600` is only consulted
    // together with O_CREAT; the returned fd is checked below.
    let fd = unsafe {
        libc::openat(
            resolved.directory.as_raw_fd(),
            lock_name.as_ptr(),
            libc::O_RDWR | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
            0o600,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is the non-negative result of the `openat` above and has no
    // other owner.
    Ok(unsafe { fs::File::from_raw_fd(fd) })
}

#[cfg(not(any(target_os = "linux", windows)))]
fn open_lock(_resolved: &ResolvedParent) -> io::Result<fs::File> {
    Err(io::Error::new(
        ErrorKind::Unsupported,
        "race-resistant filesystem containment is unavailable on this platform",
    ))
}

#[cfg(not(windows))]
struct TargetSnapshot {
    file: fs::File,
    #[cfg(target_os = "linux")]
    device: u64,
    #[cfg(target_os = "linux")]
    inode: u64,
    #[cfg(target_os = "linux")]
    mode: libc::mode_t,
    #[cfg(target_os = "linux")]
    uid: libc::uid_t,
    #[cfg(target_os = "linux")]
    gid: libc::gid_t,
}

#[cfg(not(windows))]
impl TargetSnapshot {
    fn from_file(file: fs::File) -> io::Result<Self> {
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = file.metadata()?;
            Ok(Self {
                file,
                device: metadata.dev(),
                inode: metadata.ino(),
                mode: metadata.mode() as libc::mode_t,
                uid: metadata.uid(),
                gid: metadata.gid(),
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            Ok(Self { file })
        }
    }
}

fn read_utf8(file: &mut fs::File) -> io::Result<String> {
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    file.take(MAX_READ_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_READ_BYTES {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "edit target exceeds the maximum file size",
        ));
    }
    String::from_utf8(bytes)
        .map_err(|_| io::Error::new(ErrorKind::InvalidData, "edit target is not UTF-8"))
}

fn invalid_path() -> io::Error {
    io::Error::new(
        ErrorKind::PermissionDenied,
        "path escapes workspace capability",
    )
}

#[cfg(target_os = "linux")]
fn atomic_replace(
    resolved: &ResolvedParent,
    bytes: &[u8],
    target: Option<&TargetSnapshot>,
    sync_directory: fn(&fs::File) -> io::Result<()>,
) -> io::Result<()> {
    use std::os::fd::{AsRawFd, FromRawFd};

    enum Publication {
        Before,
        Published,
        RolledBack,
    }

    let (mut temp, temp_name) = create_temp(resolved)?;
    let temp_name_c = component_cstring(&temp_name)?;
    let target_name_c = component_cstring(&resolved.name)?;
    let mut publication = Publication::Before;
    let result = (|| {
        if let Some(target) = target {
            // SAFETY: `temp` owns a live descriptor to the freshly created temp
            // file and `uid`/`gid` are integers copied from the target's
            // metadata; `fchown` only changes that inode's owner.
            if unsafe { libc::fchown(temp.as_raw_fd(), target.uid, target.gid) } < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `temp` owns a live descriptor and `mode` is masked to the
            // 12 permission bits, so `fchmod` only changes mode bits on the
            // already-open temp inode.
            if unsafe { libc::fchmod(temp.as_raw_fd(), target.mode & 0o7777) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        temp.write_all(bytes)?;
        temp.sync_all()?;

        match target {
            None => {
                // SAFETY: both names are NUL-terminated `CString`s that outlive
                // the call and `resolved.directory` owns a live dirfd;
                // `renameat2` only reads the two path strings.
                let renamed = unsafe {
                    libc::renameat2(
                        resolved.directory.as_raw_fd(),
                        temp_name_c.as_ptr(),
                        resolved.directory.as_raw_fd(),
                        target_name_c.as_ptr(),
                        libc::RENAME_NOREPLACE,
                    )
                };
                if renamed < 0 {
                    return Err(io::Error::last_os_error());
                }
                publication = Publication::Published;
            }
            Some(target) => {
                // SAFETY: both names are NUL-terminated `CString`s that outlive
                // the call and `resolved.directory` owns a live dirfd;
                // `renameat2` only reads the two path strings.
                let exchanged = unsafe {
                    libc::renameat2(
                        resolved.directory.as_raw_fd(),
                        temp_name_c.as_ptr(),
                        resolved.directory.as_raw_fd(),
                        target_name_c.as_ptr(),
                        libc::RENAME_EXCHANGE,
                    )
                };
                if exchanged < 0 {
                    return Err(io::Error::last_os_error());
                }
                publication = Publication::Published;

                // RENAME_EXCHANGE provides an atomic compare-and-swap shape:
                // the name formerly at the target is now at our private temp
                // name. Verify that it is the exact inode opened for the edit.
                // SAFETY: `resolved.directory` owns a live dirfd and
                // `temp_name_c` is NUL-terminated for the call; `openat` only
                // reads the path and its fd is validated below.
                let old_fd = unsafe {
                    libc::openat(
                        resolved.directory.as_raw_fd(),
                        temp_name_c.as_ptr(),
                        libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
                    )
                };
                let old_matches = if old_fd < 0 {
                    false
                } else {
                    // SAFETY: `old_fd` is non-negative on this branch (checked
                    // above) and is not owned by anything else.
                    let old = unsafe { fs::File::from_raw_fd(old_fd) };
                    use std::os::unix::fs::MetadataExt;
                    let metadata = old.metadata()?;
                    metadata.dev() == target.device && metadata.ino() == target.inode
                };
                if !old_matches {
                    // SAFETY: both names are NUL-terminated `CString`s that
                    // outlive the call and the directory fd is live; this
                    // restores the pre-exchange names.
                    let rollback = unsafe {
                        libc::renameat2(
                            resolved.directory.as_raw_fd(),
                            temp_name_c.as_ptr(),
                            resolved.directory.as_raw_fd(),
                            target_name_c.as_ptr(),
                            libc::RENAME_EXCHANGE,
                        )
                    };
                    if rollback < 0 {
                        return Err(io::Error::other(format!(
                            "target identity changed and atomic rollback failed: {}",
                            io::Error::last_os_error()
                        )));
                    }
                    publication = Publication::RolledBack;
                    return Err(io::Error::new(
                        ErrorKind::WouldBlock,
                        "target identity changed during atomic replacement",
                    ));
                }
                // SAFETY: `resolved.directory` owns a live dirfd and
                // `temp_name_c` is a NUL-terminated `CString` live for the
                // call; `unlinkat` only reads the path.
                if unsafe {
                    libc::unlinkat(resolved.directory.as_raw_fd(), temp_name_c.as_ptr(), 0)
                } < 0
                {
                    return Err(io::Error::last_os_error());
                }
            }
        }
        sync_directory(&resolved.directory)
    })();

    result.map_err(|error| {
        // After publication the temp name may hold the displaced inode, not
        // our replacement. Preserve it if verification or rollback failed.
        if matches!(publication, Publication::Before | Publication::RolledBack) {
            // SAFETY: both the directory fd and `temp_name_c` are still live in
            // this scope; `unlinkat` only reads the path.
            let _ =
                unsafe { libc::unlinkat(resolved.directory.as_raw_fd(), temp_name_c.as_ptr(), 0) };
        }
        match publication {
            Publication::Before => error,
            Publication::Published | Publication::RolledBack => after_publication(error),
        }
    })
}

#[cfg(target_os = "linux")]
fn create_temp(resolved: &ResolvedParent) -> io::Result<(fs::File, std::ffi::OsString)> {
    use std::os::fd::{AsRawFd, FromRawFd};

    for attempt in 0..TEMP_ATTEMPTS {
        // Attempt zero is intentionally stable so collision behavior is
        // testable. O_EXCL makes every candidate create_new: existing files or
        // symlinks are never truncated. Later names include process/time data.
        let suffix = if attempt == 0 {
            String::new()
        } else {
            format!(
                ".{}.{}.{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |duration| duration.as_nanos()),
                attempt
            )
        };
        let name = std::ffi::OsString::from(format!(
            ".{}.kepik-tmp{suffix}",
            resolved.name.to_string_lossy()
        ));
        let name_c = component_cstring(&name)?;
        // SAFETY: `resolved.directory` owns a live dirfd for the borrow,
        // `name_c` is NUL-terminated and outlives the call, and `0o600` is only
        // consulted together with O_CREAT; the fd is checked below.
        let fd = unsafe {
            libc::openat(
                resolved.directory.as_raw_fd(),
                name_c.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        if fd >= 0 {
            // SAFETY: `fd` is non-negative on this branch and has no other
            // owner.
            return Ok((unsafe { fs::File::from_raw_fd(fd) }, name));
        }
        let error = io::Error::last_os_error();
        if error.kind() != ErrorKind::AlreadyExists {
            return Err(error);
        }
    }
    Err(io::Error::new(
        ErrorKind::AlreadyExists,
        "could not reserve a unique temporary file",
    ))
}

#[cfg(not(any(target_os = "linux", windows)))]
fn atomic_replace(
    _resolved: &ResolvedParent,
    _bytes: &[u8],
    _target: Option<&TargetSnapshot>,
    _sync_directory: fn(&fs::File) -> io::Result<()>,
) -> io::Result<()> {
    Err(io::Error::new(
        ErrorKind::Unsupported,
        "race-resistant atomic replacement is unavailable on this platform",
    ))
}

#[cfg(windows)]
struct WindowsResolvedParent {
    parent_dir: PathBuf,
    name: String,
    display_path: PathBuf,
}

#[cfg(windows)]
fn verify_windows_no_reparse_dir(dir: &Path) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;

    let metadata = fs::symlink_metadata(dir)?;
    if metadata.file_type().is_symlink()
        || windows_containment::is_reparse_point(metadata.file_attributes())
    {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "refusing to traverse Windows symlink or reparse point",
        ));
    }
    if !metadata.is_dir() {
        return Err(io::Error::new(
            ErrorKind::NotADirectory,
            "filesystem parent component is not a directory",
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn verify_windows_root_path(workspace_root: &Path) -> io::Result<()> {
    verify_windows_no_reparse_dir(workspace_root)?;
    let canonical = fs::canonicalize(workspace_root)?;
    verify_windows_no_reparse_dir(&canonical)?;
    let expected =
        windows_containment::normalize_windows_verbatim_path(&workspace_root.to_string_lossy());
    let actual = windows_containment::normalize_windows_verbatim_path(&canonical.to_string_lossy());
    if expected.to_lowercase() == actual.to_lowercase() {
        Ok(())
    } else {
        Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "open workspace no longer matches its configured path",
        ))
    }
}

#[cfg(windows)]
fn ensure_windows_parent_contained(workspace_root: &Path, parent_dir: &Path) -> io::Result<()> {
    verify_windows_root_path(workspace_root)?;
    verify_windows_no_reparse_dir(parent_dir)?;
    let canonical_root = fs::canonicalize(workspace_root)?;
    let canonical_parent = fs::canonicalize(parent_dir)?;
    verify_windows_no_reparse_dir(&canonical_parent)?;
    if !windows_containment::is_contained_in_windows_root(
        &canonical_root.to_string_lossy(),
        &canonical_parent.to_string_lossy(),
    ) {
        return Err(invalid_path());
    }
    Ok(())
}

#[cfg(windows)]
fn resolve_windows_parent(workspace_root: &Path, path: &str) -> io::Result<WindowsResolvedParent> {
    let mut components = windows_containment::validate_windows_relative_path(path)?;
    let name = components.pop().ok_or_else(invalid_path)?;
    verify_windows_root_path(workspace_root)?;
    let canonical_root = fs::canonicalize(workspace_root)?;

    let mut current = canonical_root.clone();
    let mut display_path = workspace_root.to_path_buf();
    for component in components {
        current.push(&component);
        verify_windows_no_reparse_dir(&current)?;
        display_path.push(&component);
    }

    let canonical_parent = fs::canonicalize(&current)?;
    verify_windows_no_reparse_dir(&canonical_parent)?;
    if !windows_containment::is_contained_in_windows_root(
        &canonical_root.to_string_lossy(),
        &canonical_parent.to_string_lossy(),
    ) {
        return Err(invalid_path());
    }

    display_path.push(&name);
    Ok(WindowsResolvedParent {
        parent_dir: canonical_parent,
        name,
        display_path,
    })
}

#[cfg(windows)]
fn windows_ensure_dir_all(
    workspace_root: &Path,
    relative_dir: &str,
    exclusions: Option<&super::machine::MachineAccess>,
) -> io::Result<PathBuf> {
    let components = windows_containment::validate_windows_relative_path(relative_dir)?;
    verify_windows_root_path(workspace_root)?;
    let canonical_root = fs::canonicalize(workspace_root)?;

    let mut current = canonical_root.clone();
    let mut display_path = workspace_root.to_path_buf();
    for component in components {
        current.push(&component);
        if exclusions.is_some_and(|grant| !grant.allows(&current)) {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "Protected state is unavailable to file tools",
            ));
        }
        match fs::create_dir(&current) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        verify_windows_no_reparse_dir(&current)?;
        let canonical_current = fs::canonicalize(&current)?;
        verify_windows_no_reparse_dir(&canonical_current)?;
        if exclusions.is_some_and(|grant| !grant.allows(&canonical_current)) {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "Protected state is unavailable to file tools",
            ));
        }
        if !windows_containment::is_contained_in_windows_root(
            &canonical_root.to_string_lossy(),
            &canonical_current.to_string_lossy(),
        ) {
            return Err(invalid_path());
        }
        current = canonical_current;
        display_path.push(&component);
    }
    Ok(display_path)
}

#[cfg(windows)]
fn open_windows_regular_read(resolved: &WindowsResolvedParent) -> io::Result<fs::File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    let target = resolved.parent_dir.join(&resolved.name);
    let metadata = fs::symlink_metadata(&target)?;
    if metadata.file_type().is_symlink()
        || windows_containment::is_reparse_point(metadata.file_attributes())
    {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "refusing to open Windows symlink or reparse point",
        ));
    }
    if windows_containment::is_device_attribute(metadata.file_attributes()) || !metadata.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "filesystem target is not a regular file",
        ));
    }

    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(windows_containment::FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&target)?;
    let open_meta = file.metadata()?;
    if open_meta.file_type().is_symlink()
        || windows_containment::is_reparse_point(open_meta.file_attributes())
    {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "refusing to open Windows symlink or reparse point",
        ));
    }
    if windows_containment::is_device_attribute(open_meta.file_attributes()) || !open_meta.is_file()
    {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "filesystem target is not a regular file",
        ));
    }
    Ok(file)
}

#[cfg(windows)]
fn windows_publication_lock(
    workspace_root: &Path,
    resolved: &WindowsResolvedParent,
) -> io::Result<fs::File> {
    use std::time::{Duration, Instant};

    let start = Instant::now();
    let file = windows_open_lock(workspace_root, resolved)?;
    loop {
        match FileExt::try_lock_exclusive(&file) {
            Ok(()) => {
                // Both opening a newly-created file and locking an existing
                // sibling can involve waiting for a different process.
                ensure_windows_parent_contained(workspace_root, &resolved.parent_dir)?;
                super::machine::check_file(&file)?;
                return Ok(file);
            }
            Err(err)
                if err.raw_os_error() == fs2::lock_contended_error().raw_os_error()
                    && start.elapsed() < Duration::from_secs(5) =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => return Err(err),
        }
    }
}

#[cfg(windows)]
fn windows_open_lock(
    workspace_root: &Path,
    resolved: &WindowsResolvedParent,
) -> io::Result<fs::File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::{
        Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION},
        Storage::FileSystem::{FILE_FLAG_DELETE_ON_CLOSE, FILE_SHARE_READ, FILE_SHARE_WRITE},
    };

    let path = resolved
        .parent_dir
        .join(format!(".{}.kepik.lock", resolved.name));
    let flags = windows_containment::FILE_FLAG_OPEN_REPARSE_POINT;
    let open = || {
        let mut options = fs::OpenOptions::new();
        // Pin this name until the handle closes. Other writers using the
        // old, persistent sibling lock still coordinate via lock_exclusive.
        options
            .read(true)
            .write(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
        options
    };
    let start = Instant::now();
    let mut denied = 0;
    loop {
        // Only the creator may request OS cleanup, on that exact handle.
        // Never unlink by name or infer ownership from an empty file.
        let result = open()
            .create_new(true)
            .custom_flags(flags | FILE_FLAG_DELETE_ON_CLOSE)
            .open(&path);
        let result = match result {
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                // OPEN_EXISTING cannot recreate a persistent lock after the
                // other writer closed and Windows removed its temporary one.
                if let Ok(meta) = fs::symlink_metadata(&path) {
                    if !meta.is_file()
                        || meta.file_type().is_symlink()
                        || windows_containment::is_reparse_point(meta.file_attributes())
                    {
                        return Err(io::Error::new(
                            ErrorKind::PermissionDenied,
                            "refusing to open non-regular Windows lock file",
                        ));
                    }
                }
                open().custom_flags(flags).open(&path)
            }
            result => result,
        };
        let file = match result {
            Ok(file) => file,
            Err(err) => {
                // A delete-pending name can briefly return ACCESS_DENIED
                // instead of SHARING_VIOLATION on NTFS. Bound that retry
                // separately so an actual ACL denial still fails promptly.
                let transient = match err.raw_os_error().map(|code| code as u32) {
                    Some(ERROR_ACCESS_DENIED) => {
                        denied += 1;
                        denied <= 12
                    }
                    Some(ERROR_SHARING_VIOLATION) => true,
                    _ => err.kind() == ErrorKind::NotFound,
                };
                if !transient || start.elapsed() >= Duration::from_secs(5) {
                    return Err(err);
                }
                std::thread::sleep(Duration::from_millis(10));
                ensure_windows_parent_contained(workspace_root, &resolved.parent_dir)?;
                continue;
            }
        };
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.file_type().is_symlink()
            || windows_containment::is_reparse_point(meta.file_attributes())
            || windows_containment::is_device_attribute(meta.file_attributes())
        {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "refusing to use non-regular Windows lock file",
            ));
        }
        return Ok(file);
    }
}

#[cfg(windows)]
fn windows_create_temp(resolved: &WindowsResolvedParent) -> io::Result<(fs::File, PathBuf)> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    for attempt in 0..TEMP_ATTEMPTS {
        let suffix = if attempt == 0 {
            String::new()
        } else {
            format!(
                ".{}.{}.{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |duration| duration.as_nanos()),
                attempt
            )
        };
        let temp_path = resolved
            .parent_dir
            .join(format!(".{}.kepik-tmp{suffix}", resolved.name));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(windows_containment::FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&temp_path)
        {
            Ok(file) => {
                let meta = file.metadata()?;
                if meta.file_type().is_symlink()
                    || windows_containment::is_reparse_point(meta.file_attributes())
                {
                    let _ = fs::remove_file(&temp_path);
                    return Err(io::Error::new(
                        ErrorKind::PermissionDenied,
                        "refusing to write to Windows reparse point temporary file",
                    ));
                }
                return Ok((file, temp_path));
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        ErrorKind::AlreadyExists,
        "could not reserve a unique temporary file",
    ))
}

#[cfg(windows)]
fn windows_atomic_replace(
    workspace_root: &Path,
    resolved: &WindowsResolvedParent,
    bytes: &[u8],
    existed: bool,
) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;

    ensure_windows_parent_contained(workspace_root, &resolved.parent_dir)?;
    let (mut temp, temp_path) = windows_create_temp(resolved)?;
    let target_path = resolved.parent_dir.join(&resolved.name);

    let result = (|| {
        temp.write_all(bytes)?;
        temp.sync_all()?;
        // Release the handle before renaming on Windows.
        drop(temp);

        ensure_windows_parent_contained(workspace_root, &resolved.parent_dir)?;
        match fs::symlink_metadata(&target_path) {
            Ok(meta) => {
                if meta.file_type().is_symlink()
                    || windows_containment::is_reparse_point(meta.file_attributes())
                {
                    return Err(io::Error::new(
                        ErrorKind::PermissionDenied,
                        "refusing to replace Windows symlink or reparse point",
                    ));
                }
                if !meta.is_file() {
                    return Err(io::Error::new(
                        ErrorKind::InvalidInput,
                        "filesystem target is not a regular file",
                    ));
                }
                if !existed {
                    return Err(io::Error::new(
                        ErrorKind::AlreadyExists,
                        "target appeared concurrently during atomic creation",
                    ));
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                if existed {
                    return Err(io::Error::new(
                        ErrorKind::WouldBlock,
                        "target disappeared during atomic replacement",
                    ));
                }
            }
            Err(error) => return Err(error),
        }

        fs::rename(&temp_path, &target_path)
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn reads_inside_workspace_with_python_style_numbers() {
        let root = tempdir().unwrap();
        fs::write(root.path().join("main.rs"), "fn main() {}\n").unwrap();
        let tool = FsTool::new(root.path()).unwrap();
        let result = tool.read_file("main.rs", 400).unwrap();
        assert!(result.contains("    1\tfn main() {}"));
    }

    #[test]
    fn rejects_absolute_and_parent_paths() {
        let root = tempdir().unwrap();
        let tool = FsTool::new(root.path()).unwrap();
        assert!(tool.resolve("/etc/passwd").is_err());
        assert!(tool.resolve("../outside").is_err());
        assert!(tool.resolve("a/../../outside").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escape() {
        use std::os::unix::fs::symlink;
        let root = tempdir().unwrap();
        let outside = tempdir().unwrap();
        fs::write(outside.path().join("secret"), "secret").unwrap();
        symlink(outside.path().join("secret"), root.path().join("link")).unwrap();
        let tool = FsTool::new(root.path()).unwrap();
        assert!(tool.read_file("link", 20).is_err());
        symlink(outside.path(), root.path().join("directory")).unwrap();
        let error = tool.read_file("directory/missing", 20).unwrap_err();
        assert!(matches!(
            error.kind(),
            ErrorKind::NotADirectory | ErrorKind::PermissionDenied
        ));
        assert!(!error.to_string().contains("secret"));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_fifo_without_blocking() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let root = tempdir().unwrap();
        let fifo = root.path().join("fifo");
        let fifo_c = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: `fifo_c` is a NUL-terminated `CString` that outlives the
        // call; `mkfifo` only creates the named FIFO.
        assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);
        let tool = FsTool::new(root.path()).unwrap();
        let error = tool.read_file("fifo", 20).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }

    #[test]
    fn clamps_line_limit() {
        let root = tempdir().unwrap();
        fs::write(root.path().join("lines"), "a\nb\nc\n").unwrap();
        let tool = FsTool::new(root.path()).unwrap();
        let result = tool.read_file("lines", 10).unwrap();
        assert!(result.contains("    1\ta"));
        assert!(!result.contains("truncated"));
    }

    #[test]
    fn rejects_invalid_utf8_without_replacement_characters() {
        let root = tempdir().unwrap();
        fs::write(root.path().join("invalid"), [0xff, b'\n']).unwrap();
        let tool = FsTool::new(root.path()).unwrap();
        let error = tool.read_file("invalid", 20).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert!(error.to_string().contains("not UTF-8"));
    }

    #[test]
    fn truncates_reads_at_the_byte_bound() {
        let root = tempdir().unwrap();
        let mut content = vec![b'a'; MAX_READ_BYTES as usize + 1];
        content.push(b'\n');
        fs::write(root.path().join("large"), content).unwrap();
        let tool = FsTool::new(root.path()).unwrap();
        let result = tool.read_file("large", 20_000).unwrap();
        assert!(result.contains("truncated: file larger than 8388608 bytes"));
        assert!(result.len() < MAX_READ_BYTES as usize + 256);
    }

    #[test]
    fn capped_binary_read_explains_the_text_boundary() {
        let root = tempdir().unwrap();
        let mut content = b"HEADER\xff".to_vec();
        content.resize(MAX_READ_BYTES as usize + 1, 0);
        fs::write(root.path().join("large"), &content).unwrap();
        let tool = FsTool::new(root.path()).unwrap();
        let result = tool.read_file("large", 1).unwrap();
        assert!(result.contains("HEADER"));
        assert!(result.contains("invalid UTF-8 at byte 6"), "{result}");
        assert!(result.contains("line offsets"));
        let error = tool.read_page("large", 2, 1).unwrap_err();
        assert!(error.to_string().contains("invalid UTF-8 at byte 6"));
        content[0] = 0xff;
        fs::write(root.path().join("large"), content).unwrap();
        let error = tool.read_file("large", 1).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert!(error.to_string().contains("invalid UTF-8 at byte 0"));
    }

    #[test]
    fn truncation_at_multibyte_utf8_boundary_returns_valid_prefix() {
        let root = tempdir().unwrap();
        let mut content = vec![b'a'; MAX_READ_BYTES as usize - 1];
        content.extend_from_slice("é".as_bytes());
        content.push(b'\n');
        fs::write(root.path().join("utf8-boundary"), content).unwrap();
        let tool = FsTool::new(root.path()).unwrap();
        let result = tool.read_file("utf8-boundary", 20_000).unwrap();
        assert!(result.contains("truncated: file larger than 8388608 bytes"));
        assert!(result.is_char_boundary(result.len()));
        assert!(!result.contains('\u{FFFD}'));
    }

    #[cfg(windows)]
    #[test]
    fn windows_publication_lock_leaves_no_new_files_and_preserves_existing_names() {
        let root = tempdir().unwrap();
        let tool = FsTool::new(root.path()).unwrap();
        let sidecar = root.path().join(".guide.txt.kepik.lock");
        tool.edit_file("guide.txt", "", "first").unwrap();
        assert!(!sidecar.try_exists().unwrap(), "lock survived publication");
        let err = tool.edit_file("guide.txt", "", "wrong").unwrap_err();
        assert_eq!(err.kind(), ErrorKind::AlreadyExists);
        assert!(!sidecar.try_exists().unwrap(), "lock survived refusal");
        tool.edit_file("guide.txt", "first", "second").unwrap();
        assert!(!sidecar.try_exists().unwrap());

        // Older versions and users may already have files at this name.
        // Even a zero-byte file is not ours to unlink.
        for bytes in ["", "not a Kepik file"] {
            fs::write(&sidecar, bytes).unwrap();
            tool.edit_file("guide.txt", "second", "second").unwrap();
            assert_eq!(fs::read_to_string(&sidecar).unwrap(), bytes);
        }
        let other = root.path().join("another-name");
        fs::hard_link(&sidecar, &other).unwrap();
        let err = tool.edit_file("guide.txt", "second", "unsafe").unwrap_err();
        assert_eq!(err.kind(), ErrorKind::PermissionDenied);
        assert_eq!(fs::read_to_string(other).unwrap(), "not a Kepik file");
        assert_eq!(
            fs::read_to_string(root.path().join("guide.txt")).unwrap(),
            "second"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_publication_lock_serializes_both_new_and_legacy_writers() {
        use std::{sync::Barrier, thread};

        let root = tempdir().unwrap();
        let target = root.path().join("guide.txt");
        let sidecar = root.path().join(".guide.txt.kepik.lock");
        for legacy in [false, true] {
            if legacy {
                let old = fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .open(&sidecar)
                    .unwrap();
                old.lock_exclusive().unwrap();
                let resolved =
                    resolve_windows_parent(&root.path().canonicalize().unwrap(), "guide.txt")
                        .unwrap();
                let concurrent =
                    windows_open_lock(&root.path().canonicalize().unwrap(), &resolved).unwrap();
                let conflict = FileExt::try_lock_exclusive(&concurrent).unwrap_err();
                assert_eq!(
                    conflict.raw_os_error(),
                    fs2::lock_contended_error().raw_os_error()
                );
                FileExt::unlock(&old).unwrap();
                FileExt::try_lock_exclusive(&concurrent).unwrap();
            }
            for round in 0..4 {
                fs::write(&target, "start").unwrap();
                let barrier = Arc::new(Barrier::new(5));
                let writers: Vec<_> = (0..5)
                    .map(|id| {
                        let ready = barrier.clone();
                        let tool = FsTool::new(root.path()).unwrap();
                        thread::spawn(move || {
                            ready.wait();
                            let content = format!("writer {id} round {round}");
                            match tool.edit_file("guide.txt", "start", &content) {
                                Ok(_) => Some(content),
                                Err(err) if err.kind() == ErrorKind::AlreadyExists => None,
                                Err(err) => {
                                    panic!("write failed outside precondition check: {err}")
                                }
                            }
                        })
                    })
                    .collect();
                let winners: Vec<_> = writers
                    .into_iter()
                    .filter_map(|w| w.join().unwrap())
                    .collect();
                assert_eq!(winners.len(), 1);
                assert_eq!(fs::read_to_string(&target).unwrap(), winners[0]);
                assert_eq!(sidecar.try_exists().unwrap(), legacy);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_publication_lock_stays_exclusive_for_an_older_peer() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempdir().unwrap();
        let cwd = root.path().canonicalize().unwrap();
        let sidecar = cwd.join(".guide.txt.kepik.lock");
        let resolved = resolve_windows_parent(&cwd, "guide.txt").unwrap();
        let owner = windows_publication_lock(&cwd, &resolved).unwrap();
        let old = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(windows_containment::FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&sidecar)
            .unwrap();
        let conflict = FileExt::try_lock_exclusive(&old).unwrap_err();
        assert_eq!(
            conflict.raw_os_error(),
            fs2::lock_contended_error().raw_os_error()
        );
        drop(owner);
        FileExt::try_lock_exclusive(&old).unwrap();
        drop(old);
        assert!(!sidecar.try_exists().unwrap());
        fs::create_dir(&sidecar).unwrap();
        assert!(windows_publication_lock(&cwd, &resolved).is_err());
        assert!(sidecar.is_dir());
        assert!(!cwd.join("guide.txt").exists());
    }

    #[cfg(windows)]
    #[test]
    fn windows_publication_lock_is_released_when_a_process_dies() {
        use std::os::windows::process::CommandExt;
        const FIXTURE: &str = "KEPIK_TEST_LOCK_CHILD";
        if let Some(dir) = std::env::var_os(FIXTURE) {
            let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
            assert_eq!(cwd, PathBuf::from(dir));
            let resolved = resolve_windows_parent(&cwd, "guide.txt").unwrap();
            let lock = windows_publication_lock(&cwd, &resolved).unwrap();
            fs::File::create_new(cwd.join("ready")).unwrap();
            std::thread::sleep(std::time::Duration::from_secs(30));
            drop(lock);
            panic!("test parent did not terminate the fixture");
        }
        let root = tempdir().unwrap();
        let exe = std::env::current_exe().unwrap();
        let mut child = std::process::Command::new(exe)
            .args([
                "--exact",
                "tools::fs::tests::windows_publication_lock_is_released_when_a_process_dies",
            ])
            .env(FIXTURE, root.path().canonicalize().unwrap())
            .current_dir(root.path())
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let started = std::time::Instant::now();
        let ready = root.path().join("ready");
        while !ready.exists() && started.elapsed() < std::time::Duration::from_secs(10) {
            if let Some(status) = child.try_wait().unwrap() {
                panic!("fixture exited before securing lock: {status}");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(
            ready.exists(),
            "lock child did not reach precondition check"
        );
        assert!(!root
            .path()
            .join(".guide.txt.kepik.lock")
            .try_exists()
            .unwrap());
        FsTool::new(root.path())
            .unwrap()
            .edit_file("guide.txt", "", "saved")
            .unwrap();
    }

    #[test]
    fn edit_requires_exact_precondition_and_writes_atomic_diff() {
        let root = tempdir().unwrap();
        fs::write(root.path().join("file.txt"), "old\n").unwrap();
        let tool = FsTool::new(root.path()).unwrap();
        let result = tool.edit_file("file.txt", "old\n", "new\n").unwrap();
        assert_eq!(
            fs::read_to_string(root.path().join("file.txt")).unwrap(),
            "new\n"
        );
        assert!(result.diff.contains("-old"));
        assert!(result.diff.contains("+new"));
        let error = tool.edit_file("file.txt", "old\n", "bad\n").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert!(!publication_occurred(&error));
        assert_eq!(
            fs::read_to_string(root.path().join("file.txt")).unwrap(),
            "new\n"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn directory_sync_failure_is_marked_after_publication() {
        for existing in [false, true] {
            let root = tempdir().unwrap();
            let path = root.path().join("file.txt");
            let tool = FsTool::new(root.path()).unwrap();
            let resolved = tool.rooted.resolve_parent("file.txt").unwrap();
            let target = existing.then(|| {
                fs::write(&path, "old\n").unwrap();
                TargetSnapshot::from_file(open_regular_read_handle(&resolved).unwrap()).unwrap()
            });
            let error = atomic_replace(&resolved, b"new\n", target.as_ref(), |_| {
                Err(io::Error::other("synthetic directory sync failure"))
            })
            .unwrap_err();
            assert!(publication_occurred(&error));
            assert_eq!(error.kind(), ErrorKind::Other);
            assert_eq!(error.to_string(), "synthetic directory sync failure");
            assert_eq!(fs::read_to_string(path).unwrap(), "new\n");
        }
    }

    #[test]
    fn create_resolver_allows_new_file_beneath_workspace_only() {
        let root = tempdir().unwrap();
        let tool = FsTool::new(root.path()).unwrap();
        assert!(tool.resolve_for_create("new/file.txt").is_err());
        fs::create_dir(root.path().join("new")).unwrap();
        assert!(tool.resolve_for_create("new/file.txt").is_ok());
        assert!(tool.resolve_for_create("../outside").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn edit_rejects_symlink_replacement() {
        use std::os::unix::fs::symlink;
        let root = tempdir().unwrap();
        let outside = tempdir().unwrap();
        fs::write(root.path().join("file.txt"), "old\n").unwrap();
        fs::write(outside.path().join("file.txt"), "outside\n").unwrap();
        let tool = FsTool::new(root.path()).unwrap();
        fs::remove_file(root.path().join("file.txt")).unwrap();
        symlink(
            outside.path().join("file.txt"),
            root.path().join("file.txt"),
        )
        .unwrap();
        assert!(tool.edit_file("file.txt", "old\n", "new\n").is_err());
        assert_eq!(
            fs::read_to_string(outside.path().join("file.txt")).unwrap(),
            "outside\n"
        );
    }

    #[test]
    fn missing_file_error_suggests_near_matches_from_the_pinned_parent() {
        let root = tempdir().unwrap();
        fs::write(root.path().join("report.md"), "text\n").unwrap();
        let tool = FsTool::new(root.path()).unwrap();
        let error = tool.read_file("reprot.md", 20).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotFound);
        let message = error.to_string();
        assert!(message.contains("no such file"));
        assert!(message.contains("did you mean"));
        assert!(message.contains("report.md"));
    }

    #[test]
    fn missing_file_suggestions_are_relative_and_ignore_common_directories() {
        let root = tempdir().unwrap();
        let directory = Path::new("projects/archives/drafts/long-prefix");
        fs::create_dir_all(root.path().join(directory)).unwrap();
        fs::write(root.path().join(directory).join("unrelated.md"), "").unwrap();
        let tool = FsTool::new(root.path()).unwrap();
        let missing = directory.join("reprot.md");
        let read = || {
            tool.read_file(missing.to_str().unwrap(), 1)
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            read(),
            format!("error: no such file: {}", missing.display())
        );
        let neighbor = directory.join("report.md");
        fs::write(root.path().join(&neighbor), "").unwrap();
        assert_eq!(
            read(),
            format!(
                "error: no such file: {}\ndid you mean: {}",
                missing.display(),
                neighbor.display()
            )
        );
    }

    #[test]
    fn missing_file_suggestions_preserve_absolute_labels_and_machine_exclusions() {
        let root = tempdir().unwrap();
        let mut tool = FsTool::new(root.path()).unwrap();
        let grant = super::super::machine::MachineAccess {
            roots: vec![tool.workspace_root().to_owned()],
            denied: vec![tool.workspace_root().join("report1.md")],
        };
        tool.exclusions = Some(Arc::new(grant));
        fs::write(root.path().join("report1.md"), "").unwrap();
        fs::create_dir(root.path().join("report2.md")).unwrap();
        fs::write(root.path().join("report3.md"), "").unwrap();
        fs::hard_link(root.path().join("report3.md"), root.path().join("other.md")).unwrap();
        fs::write(root.path().join("report4.md"), "").unwrap();
        let missing = root.path().join("report.md");
        let label = missing.to_str().unwrap();
        let expected = format!(
            "error: no such file: {label}\ndid you mean: {}",
            root.path().join("report4.md").display()
        );
        let read = tool
            .read_page_as("report.md", 1, 1, Some(label))
            .unwrap_err();
        let edit = tool
            .edit_span("report.md", "old", "new", Some(label))
            .unwrap_err();
        assert_eq!(read.to_string(), expected);
        assert_eq!(edit.to_string(), expected);
        let label = root.path().join("absent").join("report.md");
        let error = tool
            .read_page_as("absent/report.md", 1, 1, label.to_str())
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("error: no such file: {}", label.display())
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn missing_file_suggestions_skip_unsafe_or_lossy_names() {
        use std::os::unix::ffi::OsStrExt;
        let root = tempdir().unwrap();
        let tool = FsTool::new(root.path()).unwrap();
        fs::write(root.path().join("report\n.md"), "").unwrap();
        fs::write(
            root.path()
                .join(std::ffi::OsStr::from_bytes(b"report\xff.md")),
            "",
        )
        .unwrap();
        std::os::unix::fs::symlink("missing.md", root.path().join("reports.md")).unwrap();
        let error = tool.read_file("report.md", 1).unwrap_err();
        assert_eq!(error.to_string(), "error: no such file: report.md");
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn missing_file_distance_has_a_unicode_character_budget() {
        assert_eq!(edit_distance("résumé.md", "resume.md", 2), Some(2));
        assert_eq!(edit_distance("résumé.md", "resume.md", 1), None);
        assert_eq!(edit_distance("doc.md", "docs.md", 1), Some(1));
        assert_eq!(edit_distance("docs.md", "doc.md", 1), Some(1));
        assert_eq!(edit_distance("doc.md", "dossier.md", 1), None);
    }

    #[test]
    fn validate_relative_is_shared_with_component_walker() {
        assert!(crate::tools::capability::validate_relative("dir/file").is_ok());
        assert!(crate::tools::capability::validate_relative("/absolute").is_err());
    }

    #[test]
    fn ensure_dir_all_creates_nested_directories_inside_workspace() {
        let root = tempdir().unwrap();
        let tool = FsTool::new(root.path()).unwrap();
        let created = tool.ensure_dir_all("nested/deep/dir").unwrap();
        assert!(created.is_dir());
        assert!(tool.ensure_dir_all("../outside").is_err());
    }

    #[test]
    fn ensure_dir_all_refuses_excluded_directories() {
        let root = tempdir().unwrap();
        let mut tool = FsTool::new(root.path()).unwrap();
        let grant = super::super::machine::MachineAccess {
            roots: vec![tool.workspace_root().to_owned()],
            denied: vec![tool.workspace_root().join("private")],
        };
        tool.exclusions = Some(Arc::new(grant));

        for excluded in [".kepik", ".kepik/nested", "private", "private/sub"] {
            let err = tool.ensure_dir_all(excluded).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::PermissionDenied, "{excluded}");
            assert!(!root.path().join(excluded).exists(), "{excluded}");
        }
        assert!(tool.ensure_dir_all("allowed/sub").unwrap().is_dir());
    }

    #[test]
    fn edit_span_normalizes_lf_against_crlf_files_and_preserves_crlf() {
        let root = tempdir().unwrap();
        let tool = FsTool::new(root.path()).unwrap();
        let file = root.path().join("crlf.txt");
        fs::write(&file, "alpha\r\nbeta\r\ngamma\r\ndup\r\ndup\r\ndelta\r\n").unwrap();

        let (_edit, updated) = tool
            .edit_span("crlf.txt", "alpha\nbeta", "alpha\nupdated\nline", None)
            .unwrap();
        assert_eq!(
            updated,
            "alpha\r\nupdated\r\nline\r\ngamma\r\ndup\r\ndup\r\ndelta\r\n"
        );
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "alpha\r\nupdated\r\nline\r\ngamma\r\ndup\r\ndup\r\ndelta\r\n"
        );

        // Multiple normalized matches still fail ambiguity checks.
        let ambig = tool
            .edit_span("crlf.txt", "dup\n", "once\n", None)
            .unwrap_err();
        assert_eq!(ambig.kind(), ErrorKind::AlreadyExists);
    }

    #[test]
    fn windows_validator_accepts_clean_relative_paths() {
        assert_eq!(
            windows_containment::validate_windows_relative_path("src/main.rs").unwrap(),
            vec!["src", "main.rs"]
        );
        assert_eq!(
            windows_containment::validate_windows_relative_path(r"src\tools\fs.rs").unwrap(),
            vec!["src", "tools", "fs.rs"]
        );
        assert_eq!(
            windows_containment::validate_windows_relative_path("./a//b\\c.txt").unwrap(),
            vec!["a", "b", "c.txt"]
        );
        // Non-reserved names that merely start with a DOS device prefix must pass.
        assert_eq!(
            windows_containment::validate_windows_relative_path("console/nullable/com10.rs")
                .unwrap(),
            vec!["console", "nullable", "com10.rs"]
        );
    }

    #[test]
    fn windows_validator_rejects_all_escape_classes() {
        let cases = [
            "",
            ".",
            "./",
            "foo\0bar",
            "foo\nbar.txt",
            "../outside",
            r"..\outside",
            r"a\..\..\outside",
            "/etc/passwd",
            r"\Windows\System32\drivers\etc\hosts",
            r"C:\Windows\System32\cmd.exe",
            "C:/Windows/win.ini",
            "c:relative.txt",
            "C:",
            r"\\server\share\file.txt",
            "//server/share/file.txt",
            r"\\?\C:\Windows\win.ini",
            r"\\.\PhysicalDrive0",
            r"\??\C:\Windows\win.ini",
            "file.txt:hidden",
            "file.txt::$DATA",
            "dir:stream/file.txt",
            "trailing-dot.",
            "trailing-space ",
            "dir/file.txt.",
            "dir/file.txt ",
            "bad<name>.txt",
            "bad|pipe.txt",
            "bad?wild.txt",
            "bad*star.txt",
            "CON",
            "con.txt",
            "PRN",
            "aux.rs",
            "NUL.tar.gz",
            "COM1",
            "com9.log",
            "LPT1",
            "lpt9.md",
            "dir/CON.json",
            "CONIN$",
            "CONOUT$",
        ];
        for path in cases {
            let err = windows_containment::validate_windows_relative_path(path)
                .expect_err(&format!("expected rejection for {path:?}"));
            assert_eq!(
                err.kind(),
                ErrorKind::PermissionDenied,
                "wrong error kind for {path:?}"
            );
        }
    }

    #[test]
    fn windows_root_containment_is_case_insensitive_and_normalizes_verbatim() {
        assert!(windows_containment::is_contained_in_windows_root(
            r"C:\Users\Dev\Work",
            r"c:\users\dev\work\src\main.rs"
        ));
        assert!(windows_containment::is_contained_in_windows_root(
            r"\\?\C:\Users\Dev\Work",
            r"C:\Users\Dev\Work\src\main.rs"
        ));
        assert!(windows_containment::is_contained_in_windows_root(
            r"C:\Users\Dev\Work",
            r"\\?\C:\USERS\DEV\WORK"
        ));
        assert!(windows_containment::is_contained_in_windows_root(
            r"\\?\UNC\filesrv\repo\work",
            r"\\FILESRV\REPO\work\sub\file.rs"
        ));
        // Prefix boundary, cross-drive, traversal, and device namespace escapes must fail.
        assert!(!windows_containment::is_contained_in_windows_root(
            r"C:\Users\Dev\Work",
            r"C:\Users\Dev\Workspace\file.rs"
        ));
        assert!(!windows_containment::is_contained_in_windows_root(
            r"C:\Users\Dev\Work",
            r"D:\Users\Dev\Work\file.rs"
        ));
        assert!(!windows_containment::is_contained_in_windows_root(
            r"C:\Users\Dev\Work",
            r"C:\Users\Dev\Work\..\Other\file.rs"
        ));
        assert!(!windows_containment::is_contained_in_windows_root(
            r"C:\Users\Dev\Work",
            r"\\.\C:\Users\Dev\Work\file.rs"
        ));
        assert!(!windows_containment::is_contained_in_windows_root(
            r"C:\Users\Dev\Work",
            r"\\filesrv\share\Work\file.rs"
        ));
    }

    #[test]
    fn windows_reparse_point_attribute_helper_detects_reparse_flag() {
        assert!(!windows_containment::is_reparse_point(0));
        assert!(!windows_containment::is_reparse_point(0x0000_0020)); // FILE_ATTRIBUTE_ARCHIVE
        assert!(!windows_containment::is_reparse_point(0x0000_0010)); // FILE_ATTRIBUTE_DIRECTORY
        assert!(windows_containment::is_reparse_point(
            windows_containment::FILE_ATTRIBUTE_REPARSE_POINT
        ));
        assert!(windows_containment::is_reparse_point(
            0x0000_0010 | windows_containment::FILE_ATTRIBUTE_REPARSE_POINT
        ));
        assert!(windows_containment::is_device_attribute(
            windows_containment::FILE_ATTRIBUTE_DEVICE
        ));
        assert!(!windows_containment::is_device_attribute(0x0000_0080));
    }

    #[test]
    fn closest_match_hint_surfaces_indentation_and_token_drift() {
        let content = "\
fn unrelated_top() {
    let alpha = 1;
}

fn target_handler(ctx: &Context) -> bool {
        let value = compute_score(ctx, true);
        if value > 10 {
            return true;
        }
        false
}
";
        // Indentation + minor token drift (compute_score arg differs).
        let old_str = "\
fn target_handler(ctx: &Context) -> bool {
    let value = compute_score(ctx, false);
    if value > 10 {
        return true;
    }
    false
}";
        let hint = closest_match_hint(content, old_str).expect("must return closest match hint");
        assert!(hint.contains("Closest match (lines 5-11):"), "{hint}");
        assert!(
            hint.contains("    6\t        let value = compute_score(ctx, true);"),
            "{hint}"
        );
        assert!(hint.chars().count() <= 800, "{hint}");

        // Distinctive anchor line (>= 12 chars) matches even when < 50% of lines match.
        let anchor_old = "\
fn target_handler(ctx: &Context) -> bool {
    let completely_different_a = 1;
    let completely_different_b = 2;
    let completely_different_c = 3;
}";
        let anchor_hint =
            closest_match_hint(content, anchor_old).expect("anchor >= 12 chars must match");
        assert!(anchor_hint.contains("target_handler"), "{anchor_hint}");
    }

    #[test]
    fn closest_match_hint_returns_none_on_unrelated_or_oversized_inputs() {
        let content = "struct ServerConfig {\n    port: u16,\n    workers: usize,\n}\n";
        assert!(
            closest_match_hint(content, "fn completely_different() {\n    call();\n}").is_none()
        );
        assert!(closest_match_hint(content, "   \n\t\n").is_none());
        assert!(closest_match_hint(content, "").is_none());

        let too_many_lines = (0..41)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(closest_match_hint(&too_many_lines, &too_many_lines).is_none());

        let oversized_file = "a\n".repeat(100_005);
        assert!(oversized_file.len() > 200_000);
        assert!(closest_match_hint(&oversized_file, "a\na").is_none());
    }

    #[test]
    fn closest_match_hint_redacts_secrets_and_bounds_length() {
        let long_line = format!(
            "fn leaky_block_identifier() {{\n    let token = \"sk-abcdefghijklmnop1234\";\n    let pad = \"{}\";\n}}",
            "x".repeat(1000)
        );
        let old_str =
            "fn leaky_block_identifier() {\n    let token = \"other\";\n    let pad = \"y\";\n}";
        let hint = closest_match_hint(&long_line, old_str).expect("must return bounded hint");
        assert!(hint.chars().count() <= 800, "len={}", hint.chars().count());
        assert!(!hint.contains("sk-abcdefghijklmnop1234"), "{hint}");
    }

    #[test]
    fn edit_span_not_found_includes_closest_match_hint_without_weakening_exact_match() {
        let root = tempdir().unwrap();
        let tool = FsTool::new(root.path()).unwrap();
        let file = root.path().join("sample.rs");
        let original = "fn demo() {\n        let x = 1;\n        let y = 2;\n}\n";
        fs::write(&file, original).unwrap();

        let err = tool
            .edit_span(
                "sample.rs",
                "fn demo() {\n    let x = 1;\n    let y = 2;\n}",
                "replaced",
                None,
            )
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::AlreadyExists);
        let msg = err.to_string();
        assert!(msg.contains("old_str not found"), "{msg}");
        assert!(msg.contains("Closest match (lines 1-4):"), "{msg}");
        assert!(msg.contains("    2\t        let x = 1;"), "{msg}");
        assert_eq!(fs::read_to_string(&file).unwrap(), original);
    }
}

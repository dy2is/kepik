use crate::tools::capability::{ResolvedParent, RootedDir};
use fs2::FileExt;
use similar::TextDiff;
use std::fs;
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use unicode_width::UnicodeWidthStr;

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
}

#[derive(Debug, Clone, PartialEq)]
pub struct EditResult {
    pub path: PathBuf,
    pub diff: String,
    pub bytes_written: usize,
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
        let rooted = Arc::new(RootedDir::new(root.clone())?);
        Ok(Self {
            workspace_root: root,
            rooted,
        })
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
        self.rooted.dup()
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
        #[cfg(not(target_os = "linux"))]
        {
            Err(io::Error::new(
                ErrorKind::Unsupported,
                "pinned workspace containment is only available on Linux",
            ))
        }
    }

    /// Resolve an existing relative path beneath the workspace root.
    ///
    /// This method is retained for diagnostics. The returned pathname is not
    /// effect authority; reads and edits retain the component-wise directory
    /// handles produced by `RootedDir` instead.
    pub fn resolve(&self, path: &str) -> io::Result<PathBuf> {
        let resolved = self.rooted.resolve_parent(path)?;
        let file = open_regular_read_handle(&resolved)?;
        reject_hard_link_for_mutation(&file, HardLinkUse::Read)?;
        Ok(resolved.display_path)
    }

    /// Resolve a relative create destination's parent.
    ///
    /// The returned pathname is diagnostic only. Effectful operations use the
    /// retained directory descriptor so a symlink swap cannot redirect them.
    pub fn resolve_for_create(&self, path: &str) -> io::Result<PathBuf> {
        let resolved = self.rooted.resolve_parent(path)?;
        Ok(resolved.display_path)
    }

    pub fn edit_file(
        &self,
        path: &str,
        expected: &str,
        replacement: &str,
    ) -> io::Result<EditResult> {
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
        })
    }

    pub fn read_file(&self, path: &str, max_lines: usize) -> io::Result<String> {
        let resolved = match self.rooted.resolve_parent(path) {
            Ok(resolved) => resolved,
            Err(error) => return Err(read_error(path, error)),
        };
        let file = match open_regular_read_handle(&resolved) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(missing_file_error(&resolved));
            }
            Err(error) => return Err(error),
        };
        reject_hard_link_for_mutation(&file, HardLinkUse::Read)?;

        // The opened descriptor is the authority. Parent and final-component
        // symlink swaps cannot redirect a read after this point.
        let limit = max_lines.clamp(1, MAX_READ_LIMIT);
        let mut bytes = Vec::new();
        file.take(MAX_READ_BYTES + 1).read_to_end(&mut bytes)?;
        let capped = bytes.len() as u64 > MAX_READ_BYTES;
        if capped {
            bytes.truncate(MAX_READ_BYTES as usize);
        }
        let content = match String::from_utf8(bytes) {
            Ok(content) => content,
            Err(error) if capped => {
                let valid_bytes = error.utf8_error().valid_up_to();
                String::from_utf8(error.into_bytes()[..valid_bytes].to_vec())
                    .expect("valid_up_to identifies a valid UTF-8 prefix")
            }
            Err(_) => {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "read target is not UTF-8",
                ));
            }
        };
        let total = content.lines().count();
        let shown = total.min(limit);
        let mut output = format!(
            "{}  ({} lines, showing 1-{})",
            resolved.display_path.display(),
            total,
            shown
        );
        if total == 0 {
            output.push_str("\n(empty file)");
        } else {
            output.push('\n');
            for (index, line) in content.lines().take(shown).enumerate() {
                let _width = UnicodeWidthStr::width(line);
                if index > 0 {
                    output.push('\n');
                }
                output.push_str(&format!("{:>5}\t{line}", index + 1));
            }
        }
        if capped {
            output.push_str(&format!(
                "\n... (truncated: file larger than {MAX_READ_BYTES} bytes)"
            ));
        } else if total > shown {
            output.push_str(&format!("\n... (truncated after {limit} lines)"));
        }
        Ok(output)
    }

    pub fn default_read_limit() -> usize {
        DEFAULT_READ_LIMIT
    }

    pub fn max_read_limit() -> usize {
        MAX_READ_LIMIT
    }
}

fn read_error(path: &str, error: io::Error) -> io::Error {
    if error.kind() == ErrorKind::NotFound {
        io::Error::new(ErrorKind::NotFound, format!("error: no such file: {path}"))
    } else {
        error
    }
}

/// Build a missing-file error with near matches listed from the pinned parent
/// directory. Listing is done through the held directory fd, so it cannot be
/// redirected by a later rename or symlink swap of the parent path.
fn missing_file_error(resolved: &ResolvedParent) -> io::Error {
    let requested = &resolved.display_path;
    let mut message = format!("error: no such file: {}", requested.display());
    let suggestions = list_suggestions(resolved, requested);
    if !suggestions.is_empty() {
        message.push_str(&format!("\ndid you mean: {}", suggestions.join(", ")));
    }
    io::Error::new(ErrorKind::NotFound, message)
}

fn list_suggestions(resolved: &ResolvedParent, requested: &Path) -> Vec<String> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;

        let parent = match requested.parent() {
            Some(parent) => parent,
            None => return Vec::new(),
        };
        let listing =
            match fs::read_dir(format!("/proc/self/fd/{}", resolved.directory.as_raw_fd())) {
                Ok(listing) => listing,
                Err(_) => return Vec::new(),
            };
        let path_len = requested.to_string_lossy().len().max(1);
        let mut near = listing
            .filter_map(Result::ok)
            .map(|entry| {
                let candidate = parent.join(entry.file_name());
                let distance =
                    edit_distance(&requested.to_string_lossy(), &candidate.to_string_lossy());
                (distance, candidate)
            })
            .filter(|(distance, _)| 1.0 - (*distance as f64 / path_len as f64) >= 0.6)
            .collect::<Vec<_>>();
        near.sort_by(|(left_distance, left_path), (right_distance, right_path)| {
            left_distance
                .cmp(right_distance)
                .then_with(|| right_path.cmp(left_path))
        });
        near.into_iter()
            .take(3)
            .map(|(_, candidate)| candidate.to_string_lossy().into_owned())
            .collect()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (resolved, requested);
        Vec::new()
    }
}

fn edit_distance(left: &str, right: &str) -> usize {
    let right = right.chars().collect::<Vec<_>>();
    let mut previous = (0..=right.len()).collect::<Vec<_>>();
    for (row, left_char) in left.chars().enumerate() {
        let mut current = vec![row + 1];
        for (column, right_char) in right.iter().enumerate() {
            let cost = usize::from(left_char != *right_char);
            current.push(
                (current[column] + 1)
                    .min(previous[column + 1] + 1)
                    .min(previous[column] + cost),
            );
        }
        previous = current;
    }
    previous[right.len()]
}

#[derive(Clone, Copy)]
enum HardLinkUse {
    Read,
    Mutation,
}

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
    let file = unsafe { fs::File::from_raw_fd(fd) };
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "filesystem target is not a regular file",
        ));
    }
    Ok(file)
}

#[cfg(not(target_os = "linux"))]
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
    Ok(unsafe { fs::File::from_raw_fd(fd) })
}

#[cfg(not(target_os = "linux"))]
fn open_lock(_resolved: &ResolvedParent) -> io::Result<fs::File> {
    Err(io::Error::new(
        ErrorKind::Unsupported,
        "race-resistant filesystem containment is unavailable on this platform",
    ))
}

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
            if unsafe { libc::fchown(temp.as_raw_fd(), target.uid, target.gid) } < 0 {
                return Err(io::Error::last_os_error());
            }
            if unsafe { libc::fchmod(temp.as_raw_fd(), target.mode & 0o7777) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        temp.write_all(bytes)?;
        temp.sync_all()?;

        match target {
            None => {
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
                    let old = unsafe { fs::File::from_raw_fd(old_fd) };
                    use std::os::unix::fs::MetadataExt;
                    let metadata = old.metadata()?;
                    metadata.dev() == target.device && metadata.ino() == target.inode
                };
                if !old_matches {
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
        let fd = unsafe {
            libc::openat(
                resolved.directory.as_raw_fd(),
                name_c.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        if fd >= 0 {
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

#[cfg(not(target_os = "linux"))]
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
    fn validate_relative_is_shared_with_component_walker() {
        assert!(crate::tools::capability::validate_relative("dir/file").is_ok());
        assert!(crate::tools::capability::validate_relative("/absolute").is_err());
    }
}

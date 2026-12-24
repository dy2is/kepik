use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    Read,
    ReadWrite,
    Append,
    CreateOnly,
}

impl Access {
    pub fn can_read(self) -> bool {
        matches!(self, Self::Read | Self::ReadWrite | Self::Append)
    }

    pub fn can_write(self) -> bool {
        matches!(self, Self::ReadWrite | Self::Append | Self::CreateOnly)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SymlinkMode {
    InsideRoot,
    NoSymlinks,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathPurpose {
    Workspace,
    SessionScratch,
    Journal,
    Artifact,
    Temporary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum CapabilitySource {
    Default,
    Operator,
    Project,
    Session,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathCapability {
    pub id: String,
    pub root: PathBuf,
    pub access: Access,
    /// Retained for wire compatibility. The descriptor-based resolver refuses
    /// symlinked components in every mode (`O_NOFOLLOW` per component), so
    /// `InsideRoot` no longer permits symlinks either. This is the
    /// conservative choice: a symlink that is inside the root at check time
    /// can be swapped for one that escapes before a later open.
    pub follow_symlinks: SymlinkMode,
    pub purpose: PathPurpose,
    pub source: CapabilitySource,
}

impl PathCapability {
    pub fn workspace(root: impl AsRef<Path>, access: Access) -> io::Result<Self> {
        let root = fs::canonicalize(root)?;
        if !root.is_dir() {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                "capability root is not a directory",
            ));
        }
        Ok(Self {
            id: "workspace:rw".into(),
            root,
            access,
            follow_symlinks: SymlinkMode::InsideRoot,
            purpose: PathPurpose::Workspace,
            source: CapabilitySource::Default,
        })
    }

    /// Construct a strictly confined `PathPurpose::SessionScratch` capability.
    ///
    /// Enforces `SymlinkMode::NoSymlinks` and refuses roots that overlap the
    /// user's home directory, `~/.kern`, any `.kern` path component, or any
    /// caller-supplied forbidden roots (such as a project repository root).
    pub fn session_scratch(
        root: impl AsRef<Path>,
        access: Access,
        forbidden_roots: &[&Path],
    ) -> io::Result<Self> {
        let root_ref = root.as_ref();
        // Reject a symlinked root before canonicalization so a symlink inside
        // an allowed area cannot redirect a scratch mount into a forbidden tree.
        let meta = fs::symlink_metadata(root_ref)?;
        if meta.file_type().is_symlink() {
            return Err(capability_denied(
                "session scratch root must not be a symlink",
            ));
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if crate::tools::fs::windows_containment::is_reparse_point(meta.file_attributes()) {
                return Err(capability_denied(
                    "session scratch root must not be a reparse point",
                ));
            }
        }
        if !meta.is_dir() {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                "session scratch root is not a directory",
            ));
        }
        let canonical_root = fs::canonicalize(root_ref)?;
        ensure_scratch_root_disjoint(&canonical_root, forbidden_roots)?;
        // Verify descriptor-based root opening works (`O_NOFOLLOW | O_DIRECTORY`).
        let _rooted = RootedDir::new(canonical_root.clone())?;
        Ok(Self {
            id: "session_scratch:rw".into(),
            root: canonical_root,
            access,
            follow_symlinks: SymlinkMode::NoSymlinks,
            purpose: PathPurpose::SessionScratch,
            source: CapabilitySource::Session,
        })
    }

    /// Bind a race-resistant rooted directory handle (`O_NOFOLLOW | O_DIRECTORY`)
    /// for this capability.
    pub(crate) fn bind_rooted_dir(&self) -> io::Result<RootedDir> {
        RootedDir::new(self.root.clone())
    }

    /// Resolve a relative path for read-only evidence collection.
    ///
    /// This compatibility API returns a pathname and is therefore not an
    /// authority for a later filesystem effect. Effectful callers must retain
    /// the directory handles used during resolution (as `FsTool` does).
    pub fn resolve_existing(&self, path: &str) -> io::Result<PathBuf> {
        self.resolve_existing_impl(path, false)
    }

    /// Resolve an absolute path only when an internal caller explicitly opts
    /// into absolute-in-root semantics.
    ///
    /// Normal model-originated paths must use `resolve_existing`, which accepts
    /// relative paths only. This named escape hatch exists for trusted evidence
    /// probes that already receive absolute host paths.
    pub fn resolve_existing_absolute_in_root(&self, path: &str) -> io::Result<PathBuf> {
        self.resolve_existing_impl(path, true)
    }

    fn resolve_existing_impl(&self, path: &str, allow_absolute: bool) -> io::Result<PathBuf> {
        if !self.access.can_read() {
            return Err(capability_denied("capability does not grant read access"));
        }
        let relative = self.relative_checked(path, allow_absolute)?;
        let rooted = RootedDir::new(self.root.clone())?;
        let parent = rooted.resolve_parent(&relative)?;
        let file = parent.open_existing()?;
        rooted.ensure_resolved_parent_beneath_root(&parent)?;
        drop(file);
        Ok(parent.display_path)
    }

    /// Resolve a relative create destination for read-only evidence collection.
    /// The returned pathname is not sufficient authority for an effect.
    pub fn resolve_create(&self, path: &str) -> io::Result<PathBuf> {
        self.resolve_create_impl(path, false)
    }

    /// Resolve an absolute create destination only after an explicit trusted
    /// absolute-in-root opt-in.
    pub fn resolve_create_absolute_in_root(&self, path: &str) -> io::Result<PathBuf> {
        self.resolve_create_impl(path, true)
    }

    fn resolve_create_impl(&self, path: &str, allow_absolute: bool) -> io::Result<PathBuf> {
        if !self.access.can_write() {
            return Err(capability_denied("capability does not grant write access"));
        }
        let relative = self.relative_checked(path, allow_absolute)?;
        let rooted = RootedDir::new(self.root.clone())?;
        let parent = rooted.resolve_parent(&relative)?;
        // Check an existing final component too; a create resolver must never
        // bless a symlink just because the parent itself is contained.
        match parent.open_existing() {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        rooted.ensure_resolved_parent_beneath_root(&parent)?;
        Ok(parent.display_path)
    }

    /// Normalize a supervisor's evidence target. Existing callers may supply
    /// absolute in-root paths. Validate the entire suffix before looking up
    /// any component, including names below a directory that does not exist.
    pub(super) fn evidence_relative(&self, path: &str) -> io::Result<String> {
        if !self.access.can_read() {
            return Err(capability_denied("capability does not grant read access"));
        }
        let relative = self.relative_checked(path, true)?;
        #[cfg(windows)]
        {
            use crate::tools::fs::windows_containment::validate_windows_relative_path;
            Ok(validate_windows_relative_path(&relative)?.join("\\"))
        }
        #[cfg(not(windows))]
        {
            Ok(Path::new(&relative)
                .components()
                .filter_map(|c| match c {
                    Component::Normal(name) => Some(name),
                    _ => None,
                })
                .collect::<PathBuf>()
                .to_string_lossy()
                .into_owned())
        }
    }

    fn relative_checked(&self, path: &str, allow_absolute: bool) -> io::Result<String> {
        let candidate = Path::new(path);
        let relative = if candidate.is_absolute() && allow_absolute {
            match candidate.strip_prefix(&self.root) {
                Ok(stripped) => stripped.to_path_buf(),
                Err(_) => {
                    #[cfg(windows)]
                    {
                        strip_windows_root_prefix(&self.root, candidate)?
                    }
                    #[cfg(not(windows))]
                    {
                        return Err(capability_denied("path escapes capability root"));
                    }
                }
            }
        } else {
            candidate.to_path_buf()
        };
        let relative = relative
            .to_str()
            .ok_or_else(|| capability_denied("path is not UTF-8"))?;
        validate_relative(relative)?;
        Ok(relative.to_owned())
    }
}

pub(crate) fn validate_relative(path: &str) -> io::Result<Vec<std::ffi::OsString>> {
    if path.is_empty() || path.contains('\0') {
        return Err(capability_denied("empty or NUL path"));
    }
    let candidate = Path::new(path);
    if candidate.is_absolute() {
        return Err(capability_denied(
            "absolute paths require explicit absolute-in-root mode",
        ));
    }
    let mut components = Vec::new();
    for component in candidate.components() {
        match component {
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(capability_denied("parent traversal is not allowed"));
            }
            Component::CurDir => {}
            Component::Normal(value) => components.push(value.to_os_string()),
        }
    }
    if components.is_empty() {
        return Err(capability_denied("path has no filename"));
    }
    Ok(components)
}

#[cfg(target_os = "linux")]
#[derive(Debug)]
pub(crate) struct RootedDir {
    root_path: PathBuf,
    root: fs::File,
}

#[cfg(target_os = "linux")]
pub(crate) struct ResolvedParent {
    pub(crate) directory: fs::File,
    pub(crate) name: std::ffi::OsString,
    pub(crate) display_path: PathBuf,
}

#[cfg(target_os = "linux")]
impl RootedDir {
    pub(crate) fn new(root_path: PathBuf) -> io::Result<Self> {
        use std::os::fd::FromRawFd;
        use std::os::unix::ffi::OsStrExt;

        let root_c = std::ffi::CString::new(root_path.as_os_str().as_bytes())
            .map_err(|_| capability_denied("capability root contains NUL"))?;
        // SAFETY: `root_c` is a NUL-terminated `CString` that outlives the
        // call, so `open` only reads initialized bytes; the returned fd is
        // checked for failure before it is wrapped in a `File`.
        let fd = unsafe {
            libc::open(
                root_c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            root_path,
            // SAFETY: `fd` was returned non-negative by `open` above and no
            // other owner exists, so this `File` closes it exactly once.
            root: unsafe { fs::File::from_raw_fd(fd) },
        })
    }

    pub(crate) fn root_identity(&self) -> io::Result<(u64, u64)> {
        use std::os::unix::fs::MetadataExt;

        let metadata = self.root.metadata()?;
        Ok((metadata.dev(), metadata.ino()))
    }

    /// Read-only access to the pinned root descriptor. Discovery tools
    /// duplicate this fd (F_DUPFD_CLOEXEC) to list the root itself without
    /// re-resolving its pathname; no write path uses it.
    pub(crate) fn root_fd(&self) -> &fs::File {
        &self.root
    }

    /// A fresh owned `RootedDir` over the SAME pinned directory entry,
    /// duplicated from this descriptor (never re-opened by pathname), so a
    /// companion tool shares this session's root identity.
    pub(crate) fn dup(&self) -> io::Result<Self> {
        use std::os::fd::{AsRawFd, FromRawFd};

        // SAFETY: `self.root` owns a live descriptor, so `as_raw_fd` is a
        // valid open fd for the duration of the call; `F_DUPFD_CLOEXEC` only
        // duplicates it and touches no Rust memory.
        let duplicated = unsafe { libc::fcntl(self.root.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
        if duplicated < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            root_path: self.root_path.clone(),
            // SAFETY: `duplicated` is the fresh descriptor returned by the
            // successful `fcntl` above and has no other owner.
            root: unsafe { fs::File::from_raw_fd(duplicated) },
        })
    }

    pub(crate) fn resolve_parent(&self, path: &str) -> io::Result<ResolvedParent> {
        use std::os::fd::{AsRawFd, FromRawFd};
        use std::os::unix::ffi::OsStrExt;

        let mut components = validate_relative(path)?;
        let name = components
            .pop()
            .ok_or_else(|| capability_denied("path has no filename"))?;
        // SAFETY: `self.root` owns a live descriptor; `fcntl` only duplicates
        // that fd and never dereferences Rust memory.
        let duplicated = unsafe { libc::fcntl(self.root.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
        if duplicated < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `duplicated` is the fresh descriptor from the checked
        // `fcntl` above and is owned solely by this `File`.
        let mut directory = unsafe { fs::File::from_raw_fd(duplicated) };
        let mut display_path = self.root_path.clone();
        for component in components {
            let component_c = std::ffi::CString::new(component.as_bytes())
                .map_err(|_| capability_denied("path component contains NUL"))?;
            // SAFETY: `directory` owns a live dirfd and `component_c` is a
            // NUL-terminated `CString` that outlives the call; `openat` only
            // reads the path and its fd is checked below.
            let fd = unsafe {
                libc::openat(
                    directory.as_raw_fd(),
                    component_c.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `fd` is the non-negative result of the `openat` above
            // and no other owner exists for it.
            directory = unsafe { fs::File::from_raw_fd(fd) };
            display_path.push(component);
        }
        display_path.push(&name);
        Ok(ResolvedParent {
            directory,
            name,
            display_path,
        })
    }

    pub(crate) fn ensure_resolved_parent_beneath_root(
        &self,
        parent: &ResolvedParent,
    ) -> io::Result<()> {
        self.ensure_parent_is_beneath_root(&parent.directory)
    }

    pub(crate) fn ensure_parent_is_beneath_root(&self, parent: &fs::File) -> io::Result<()> {
        use std::os::fd::AsRawFd;

        let current = fs::read_link(format!("/proc/self/fd/{}", parent.as_raw_fd()))?;
        let root = fs::read_link(format!("/proc/self/fd/{}", self.root.as_raw_fd()))?;
        if current.starts_with(&root) {
            Ok(())
        } else {
            Err(capability_denied(
                "resolved directory moved outside capability root",
            ))
        }
    }

    /// Ensure a relative subdirectory chain exists beneath this rooted
    /// directory, opening every component with `O_NOFOLLOW | O_DIRECTORY`.
    pub(crate) fn ensure_dir_all(&self, relative_dir: &str) -> io::Result<fs::File> {
        use std::os::fd::{AsRawFd, FromRawFd};
        use std::os::unix::ffi::OsStrExt;

        let components = validate_relative(relative_dir)?;
        // SAFETY: `self.root` owns a live descriptor; `fcntl` only duplicates
        // that fd and never dereferences Rust memory.
        let duplicated = unsafe { libc::fcntl(self.root.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
        if duplicated < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `duplicated` is the fresh descriptor from the checked
        // `fcntl` above and is owned solely by this `File`.
        let mut directory = unsafe { fs::File::from_raw_fd(duplicated) };
        for component in components {
            let component_c = std::ffi::CString::new(component.as_bytes())
                .map_err(|_| capability_denied("path component contains NUL"))?;
            // SAFETY: `directory` owns a live dirfd and `component_c` is a
            // NUL-terminated `CString` live for the call; `mkdirat` only reads
            // the path.
            let mk = unsafe { libc::mkdirat(directory.as_raw_fd(), component_c.as_ptr(), 0o700) };
            if mk < 0 {
                let err = io::Error::last_os_error();
                if err.kind() != ErrorKind::AlreadyExists {
                    return Err(err);
                }
            }
            // SAFETY: `directory` owns a live dirfd and `component_c` is
            // NUL-terminated for the duration of the call; `openat` only reads
            // the path and its fd is checked below.
            let fd = unsafe {
                libc::openat(
                    directory.as_raw_fd(),
                    component_c.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `fd` is the non-negative result of the `openat` above
            // and has no other owner.
            directory = unsafe { fs::File::from_raw_fd(fd) };
            self.ensure_parent_is_beneath_root(&directory)?;
        }
        Ok(directory)
    }

    pub(crate) fn root_path(&self) -> &Path {
        &self.root_path
    }
}

impl RootedDir {
    /// A missing parent and a missing leaf both mean that the proposed
    /// output is absent. Never turn a different resolution error into absence.
    pub(super) fn open_evidence_file(&self, relative: &str) -> io::Result<Option<fs::File>> {
        let parent = match self.resolve_parent(relative) {
            Ok(parent) => parent,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                #[cfg(windows)]
                verify_windows_root_path(&self.root_path)?;
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        // A volume-rooted observation must not follow an alias into a
        // different directory, even when both names are on the same drive.
        #[cfg(windows)]
        if !parent
            .parent_dir
            .join(&parent.name)
            .as_os_str()
            .eq_ignore_ascii_case(parent.display_path.as_os_str())
        {
            return Err(capability_denied(
                "declared output resolves through an alias",
            ));
        }
        let file = match parent.open_existing() {
            Ok(file) => Some(file),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        self.ensure_resolved_parent_beneath_root(&parent)?;
        Ok(file)
    }
}

impl ResolvedParent {
    pub(crate) fn open_existing(&self) -> io::Result<fs::File> {
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::{AsRawFd, FromRawFd};
            use std::os::unix::ffi::OsStrExt;

            let name = std::ffi::CString::new(self.name.as_bytes())
                .map_err(|_| capability_denied("path component contains NUL"))?;
            // SAFETY: name is NUL-terminated and the borrowed dirfd stays live.
            let fd = unsafe {
                libc::openat(
                    self.directory.as_raw_fd(),
                    name.as_ptr(),
                    libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
                )
            };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: a successful openat returned a new, owned descriptor.
            let file = unsafe { fs::File::from_raw_fd(fd) };
            if !file.metadata()?.is_file() {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    "filesystem target is not a regular file",
                ));
            }
            Ok(file)
        }
        #[cfg(windows)]
        {
            use crate::tools::fs::windows_containment;
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

            let target = self.parent_dir.join(&self.name);
            let metadata = fs::symlink_metadata(&target)?;
            if metadata.file_type().is_symlink()
                || windows_containment::is_reparse_point(metadata.file_attributes())
            {
                return Err(capability_denied(
                    "refusing to open Windows symlink or reparse point",
                ));
            }
            if windows_containment::is_device_attribute(metadata.file_attributes())
                || !metadata.is_file()
            {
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
                return Err(capability_denied(
                    "refusing to open Windows symlink or reparse point",
                ));
            }
            if windows_containment::is_device_attribute(open_meta.file_attributes())
                || !open_meta.is_file()
            {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    "filesystem target is not a regular file",
                ));
            }
            Ok(file)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            Err(unsupported_containment())
        }
    }

    /// Atomically replace or create the final component from a sibling temp
    /// filename in the same pinned parent directory.
    pub(crate) fn rename_from_sibling(
        &self,
        temp_name: &std::ffi::OsStr,
        noreplace: bool,
    ) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            use std::os::unix::ffi::OsStrExt;

            let from_c = std::ffi::CString::new(temp_name.as_bytes())
                .map_err(|_| capability_denied("path component contains NUL"))?;
            let to_c = std::ffi::CString::new(self.name.as_bytes())
                .map_err(|_| capability_denied("path component contains NUL"))?;
            let flags = if noreplace { libc::RENAME_NOREPLACE } else { 0 };
            // SAFETY: both names are NUL-terminated `CString`s that outlive the
            // call and `self.directory` owns a live dirfd; `renameat2` only
            // reads the two path strings and `flags` is 0 or RENAME_NOREPLACE.
            let rc = unsafe {
                libc::renameat2(
                    self.directory.as_raw_fd(),
                    from_c.as_ptr(),
                    self.directory.as_raw_fd(),
                    to_c.as_ptr(),
                    flags,
                )
            };
            if rc < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
        #[cfg(windows)]
        {
            use crate::tools::fs::windows_containment;
            use std::os::windows::fs::MetadataExt;

            let from = self.parent_dir.join(temp_name);
            let to = self.parent_dir.join(&self.name);
            match fs::symlink_metadata(&to) {
                Ok(meta) => {
                    if meta.file_type().is_symlink()
                        || windows_containment::is_reparse_point(meta.file_attributes())
                    {
                        return Err(capability_denied(
                            "refusing to replace Windows symlink or reparse point",
                        ));
                    }
                    if !meta.is_file() {
                        return Err(io::Error::new(
                            ErrorKind::InvalidInput,
                            "filesystem target is not a regular file",
                        ));
                    }
                    if noreplace {
                        return Err(io::Error::new(
                            ErrorKind::AlreadyExists,
                            "target already exists",
                        ));
                    }
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            fs::rename(&from, &to)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (temp_name, noreplace);
            Err(unsupported_containment())
        }
    }

    /// Create a sibling temporary file in the same pinned parent directory
    /// using `O_CREAT | O_EXCL | O_NOFOLLOW`.
    pub(crate) fn create_sibling(
        &self,
        temp_name: &std::ffi::OsStr,
        mode: u32,
    ) -> io::Result<fs::File> {
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::{AsRawFd, FromRawFd};
            use std::os::unix::ffi::OsStrExt;

            let name_c = std::ffi::CString::new(temp_name.as_bytes())
                .map_err(|_| capability_denied("path component contains NUL"))?;
            // SAFETY: `self.directory` owns a live dirfd, `name_c` is
            // NUL-terminated and outlives the call, and `mode` is only
            // consulted together with O_CREAT; the fd is checked below.
            let fd = unsafe {
                libc::openat(
                    self.directory.as_raw_fd(),
                    name_c.as_ptr(),
                    libc::O_WRONLY
                        | libc::O_CREAT
                        | libc::O_EXCL
                        | libc::O_NOFOLLOW
                        | libc::O_CLOEXEC,
                    mode as libc::mode_t,
                )
            };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `fd` is the non-negative result of the `openat` above
            // and has no other owner.
            Ok(unsafe { fs::File::from_raw_fd(fd) })
        }
        #[cfg(windows)]
        {
            use crate::tools::fs::windows_containment;
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

            let _ = mode;
            let temp_path = self.parent_dir.join(temp_name);
            let file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .custom_flags(windows_containment::FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&temp_path)?;
            let meta = file.metadata()?;
            if meta.file_type().is_symlink()
                || windows_containment::is_reparse_point(meta.file_attributes())
            {
                let _ = fs::remove_file(&temp_path);
                return Err(capability_denied(
                    "refusing to write to Windows symlink or reparse point",
                ));
            }
            Ok(file)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (temp_name, mode);
            Err(unsupported_containment())
        }
    }

    /// Unlink a sibling filename inside the same pinned parent directory.
    pub(crate) fn unlink_sibling(&self, sibling_name: &std::ffi::OsStr) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            use std::os::unix::ffi::OsStrExt;

            let name_c = std::ffi::CString::new(sibling_name.as_bytes())
                .map_err(|_| capability_denied("path component contains NUL"))?;
            // SAFETY: `self.directory` owns a live dirfd and `name_c` is a
            // NUL-terminated `CString` that outlives the call; `unlinkat` only
            // reads the path.
            let rc = unsafe { libc::unlinkat(self.directory.as_raw_fd(), name_c.as_ptr(), 0) };
            if rc < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
        #[cfg(windows)]
        {
            fs::remove_file(self.parent_dir.join(sibling_name))
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = sibling_name;
            Err(unsupported_containment())
        }
    }

    /// Set file mode bits on a sibling file in the pinned directory via its
    /// already-opened descriptor (`fchmod` on Linux; read-only attribute on
    /// Windows).
    pub(crate) fn set_mode_fd(file: &fs::File, mode: u32) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;

            // SAFETY: `file` owns a live descriptor for the call and `mode` is
            // masked to the 12 permission bits, so `fchmod` only changes mode
            // bits on that already-open inode.
            let rc = unsafe { libc::fchmod(file.as_raw_fd(), (mode & 0o7777) as libc::mode_t) };
            if rc < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
        #[cfg(windows)]
        {
            let mut perms = file.metadata()?.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly((mode & 0o222) == 0);
            file.set_permissions(perms)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (file, mode);
            Err(unsupported_containment())
        }
    }

    /// Flush directory metadata for the pinned parent directory.
    pub(crate) fn sync_parent_dir(&self) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        {
            self.directory.sync_all()
        }
        #[cfg(windows)]
        {
            Ok(())
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            Err(unsupported_containment())
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn unsupported_containment() -> io::Error {
    io::Error::new(
        ErrorKind::Unsupported,
        "race-resistant filesystem containment is unavailable on this platform",
    )
}

#[cfg(windows)]
#[derive(Debug)]
pub(crate) struct RootedDir {
    root_path: PathBuf,
}

#[cfg(windows)]
pub(crate) struct ResolvedParent {
    pub(crate) parent_dir: PathBuf,
    pub(crate) name: std::ffi::OsString,
    pub(crate) display_path: PathBuf,
}

#[cfg(windows)]
fn verify_windows_no_reparse_dir(dir: &Path) -> io::Result<()> {
    use crate::tools::fs::windows_containment;
    use std::os::windows::fs::MetadataExt;

    let metadata = fs::symlink_metadata(dir)?;
    if metadata.file_type().is_symlink()
        || windows_containment::is_reparse_point(metadata.file_attributes())
    {
        return Err(capability_denied(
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
fn verify_windows_root_path(root: &Path) -> io::Result<()> {
    use crate::tools::fs::windows_containment;

    verify_windows_no_reparse_dir(root)?;
    let canonical = fs::canonicalize(root)?;
    verify_windows_no_reparse_dir(&canonical)?;
    let expected = windows_containment::normalize_windows_verbatim_path(&root.to_string_lossy());
    let actual = windows_containment::normalize_windows_verbatim_path(&canonical.to_string_lossy());
    if expected.to_lowercase() == actual.to_lowercase() {
        Ok(())
    } else {
        Err(capability_denied(
            "capability root no longer matches its configured path",
        ))
    }
}

#[cfg(windows)]
fn strip_windows_root_prefix(root: &Path, candidate: &Path) -> io::Result<PathBuf> {
    use crate::tools::fs::windows_containment;

    let root_str = root.to_string_lossy();
    let cand_str = candidate.to_string_lossy();
    if !windows_containment::is_contained_in_windows_root(&root_str, &cand_str) {
        return Err(capability_denied("path escapes capability root"));
    }
    let norm_root = windows_containment::normalize_windows_verbatim_path(&root_str);
    let norm_cand = windows_containment::normalize_windows_verbatim_path(&cand_str);
    let root_len = norm_root.len();
    let rest = norm_cand
        .get(root_len..)
        .unwrap_or("")
        .trim_start_matches('\\');
    if rest.is_empty() {
        return Err(capability_denied("path has no filename"));
    }
    Ok(PathBuf::from(rest))
}

#[cfg(windows)]
impl RootedDir {
    pub(crate) fn new(root_path: PathBuf) -> io::Result<Self> {
        verify_windows_no_reparse_dir(&root_path)?;
        let canonical = fs::canonicalize(&root_path)?;
        verify_windows_no_reparse_dir(&canonical)?;
        Ok(Self {
            root_path: canonical,
        })
    }

    pub(crate) fn root_identity(&self) -> io::Result<(u64, u64)> {
        Err(unsupported_containment())
    }

    pub(crate) fn dup(&self) -> io::Result<Self> {
        verify_windows_root_path(&self.root_path)?;
        Ok(Self {
            root_path: self.root_path.clone(),
        })
    }

    pub(crate) fn resolve_parent(&self, path: &str) -> io::Result<ResolvedParent> {
        use crate::tools::fs::windows_containment;

        let mut components = windows_containment::validate_windows_relative_path(path)?;
        let name = components
            .pop()
            .ok_or_else(|| capability_denied("path has no filename"))?;
        verify_windows_root_path(&self.root_path)?;
        let canonical_root = fs::canonicalize(&self.root_path)?;

        let mut current = canonical_root.clone();
        let mut display_path = self.root_path.clone();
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
            return Err(capability_denied("path escapes capability root"));
        }

        display_path.push(&name);
        Ok(ResolvedParent {
            parent_dir: canonical_parent,
            name: std::ffi::OsString::from(name),
            display_path,
        })
    }

    pub(crate) fn resolve_relative_dir(&self, relative: &str) -> io::Result<PathBuf> {
        use crate::tools::fs::windows_containment;

        verify_windows_root_path(&self.root_path)?;
        let canonical_root = fs::canonicalize(&self.root_path)?;
        if relative == "." {
            return Ok(canonical_root);
        }
        let components = windows_containment::validate_windows_relative_path(relative)?;
        let mut current = canonical_root.clone();
        for component in components {
            current.push(&component);
            verify_windows_no_reparse_dir(&current)?;
        }
        let canonical_dir = fs::canonicalize(&current)?;
        verify_windows_no_reparse_dir(&canonical_dir)?;
        if !windows_containment::is_contained_in_windows_root(
            &canonical_root.to_string_lossy(),
            &canonical_dir.to_string_lossy(),
        ) {
            return Err(capability_denied("path escapes capability root"));
        }
        Ok(canonical_dir)
    }

    pub(crate) fn ensure_resolved_parent_beneath_root(
        &self,
        parent: &ResolvedParent,
    ) -> io::Result<()> {
        use crate::tools::fs::windows_containment;

        verify_windows_root_path(&self.root_path)?;
        verify_windows_no_reparse_dir(&parent.parent_dir)?;
        let canonical_root = fs::canonicalize(&self.root_path)?;
        let canonical_parent = fs::canonicalize(&parent.parent_dir)?;
        verify_windows_no_reparse_dir(&canonical_parent)?;
        if windows_containment::is_contained_in_windows_root(
            &canonical_root.to_string_lossy(),
            &canonical_parent.to_string_lossy(),
        ) {
            Ok(())
        } else {
            Err(capability_denied(
                "resolved directory moved outside capability root",
            ))
        }
    }

    pub(crate) fn ensure_dir_all(&self, relative_dir: &str) -> io::Result<PathBuf> {
        use crate::tools::fs::windows_containment;

        let components = windows_containment::validate_windows_relative_path(relative_dir)?;
        verify_windows_root_path(&self.root_path)?;
        let canonical_root = fs::canonicalize(&self.root_path)?;
        let mut current = canonical_root.clone();
        for component in components {
            current.push(&component);
            match fs::create_dir(&current) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            verify_windows_no_reparse_dir(&current)?;
            let canonical_current = fs::canonicalize(&current)?;
            verify_windows_no_reparse_dir(&canonical_current)?;
            if !windows_containment::is_contained_in_windows_root(
                &canonical_root.to_string_lossy(),
                &canonical_current.to_string_lossy(),
            ) {
                return Err(capability_denied(
                    "resolved directory moved outside capability root",
                ));
            }
            current = canonical_current;
        }
        Ok(current)
    }

    pub(crate) fn root_path(&self) -> &Path {
        &self.root_path
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
#[derive(Debug)]
pub(crate) struct RootedDir {
    root_path: PathBuf,
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) struct ResolvedParent {
    pub(crate) display_path: PathBuf,
}

#[cfg(not(any(target_os = "linux", windows)))]
impl RootedDir {
    pub(crate) fn new(root_path: PathBuf) -> io::Result<Self> {
        Ok(Self { root_path })
    }

    pub(crate) fn root_identity(&self) -> io::Result<(u64, u64)> {
        Err(unsupported_containment())
    }

    pub(crate) fn resolve_parent(&self, _path: &str) -> io::Result<ResolvedParent> {
        Err(unsupported_containment())
    }

    pub(crate) fn ensure_resolved_parent_beneath_root(
        &self,
        _parent: &ResolvedParent,
    ) -> io::Result<()> {
        Err(unsupported_containment())
    }

    pub(crate) fn ensure_dir_all(&self, _relative_dir: &str) -> io::Result<fs::File> {
        Err(unsupported_containment())
    }

    pub(crate) fn root_path(&self) -> &Path {
        &self.root_path
    }
}

/// Ensure a canonicalized session scratch root does not overlap the user's
/// home directory, `~/.kern`, any `.kern` component, or any caller-specified
/// forbidden roots (such as a repository or native state root).
fn ensure_scratch_root_disjoint(
    canonical_root: &Path,
    forbidden_roots: &[&Path],
) -> io::Result<()> {
    if canonical_root.parent().is_none() {
        return Err(capability_denied(
            "session scratch root cannot be the filesystem root",
        ));
    }
    if canonical_root
        .components()
        .any(|component| matches!(component, Component::Normal(name) if name == ".kern"))
    {
        return Err(capability_denied(
            "session scratch root must not reside under .kern",
        ));
    }
    for env_key in ["HOME", "USERPROFILE"] {
        if let Some(home) = std::env::var_os(env_key).map(PathBuf::from) {
            if let Ok(canonical_home) = fs::canonicalize(&home) {
                if paths_overlap(canonical_root, &canonical_home) {
                    return Err(capability_denied(
                        "session scratch root must not overlap HOME",
                    ));
                }
            }
        }
    }
    for forbidden in forbidden_roots {
        let canonical_forbidden = match fs::canonicalize(forbidden) {
            Ok(path) => path,
            Err(_) => forbidden.to_path_buf(),
        };
        if paths_overlap(canonical_root, &canonical_forbidden) {
            return Err(capability_denied(
                "session scratch root overlaps a forbidden directory",
            ));
        }
    }
    Ok(())
}

fn paths_overlap(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    {
        use crate::tools::fs::windows_containment;
        let l = left.to_string_lossy();
        let r = right.to_string_lossy();
        windows_containment::is_contained_in_windows_root(&l, &r)
            || windows_containment::is_contained_in_windows_root(&r, &l)
    }
    #[cfg(not(windows))]
    {
        left == right || left.starts_with(right) || right.starts_with(left)
    }
}

fn capability_denied(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn normal_capability_mode_is_relative_only() {
        let root = tempdir().unwrap();
        fs::write(root.path().join("file.txt"), "ok").unwrap();
        let capability = PathCapability::workspace(root.path(), Access::ReadWrite).unwrap();
        assert!(capability.resolve_existing("file.txt").is_ok());
        assert!(capability
            .resolve_existing(&root.path().join("file.txt").to_string_lossy())
            .is_err());
        assert!(capability.resolve_existing("../outside").is_err());
    }

    #[test]
    fn explicit_absolute_in_root_mode_is_named_and_contained() {
        let root = tempdir().unwrap();
        let outside = tempdir().unwrap();
        fs::write(root.path().join("file.txt"), "ok").unwrap();
        fs::write(outside.path().join("file.txt"), "no").unwrap();
        let capability = PathCapability::workspace(root.path(), Access::ReadWrite).unwrap();
        assert!(capability
            .resolve_existing_absolute_in_root(&root.path().join("file.txt").to_string_lossy())
            .is_ok());
        assert!(capability
            .resolve_existing_absolute_in_root(&outside.path().join("file.txt").to_string_lossy())
            .is_err());
    }

    #[test]
    fn create_capability_checks_parent_containment() {
        let root = tempdir().unwrap();
        let capability = PathCapability::workspace(root.path(), Access::CreateOnly).unwrap();
        assert!(capability.resolve_create("new.txt").is_ok());
        assert!(capability.resolve_create("missing/new.txt").is_err());
        assert!(capability
            .resolve_create(&root.path().join("new.txt").to_string_lossy())
            .is_err());
        assert!(capability
            .resolve_create_absolute_in_root(&root.path().join("new.txt").to_string_lossy())
            .is_ok());
    }
}

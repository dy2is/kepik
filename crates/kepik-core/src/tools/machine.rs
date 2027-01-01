//! Machine access widens a grant, never the project working directory.
//! Only the daemon selects this policy. Model arguments cannot change it.
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceAccess {
    #[default]
    Project,
    MachineFiles,
    MachineCommands,
}

impl WorkspaceAccess {
    /// Resolve file scope and the separate command grant once at launch.
    /// The CLI preview and daemon must reject the same invalid combinations.
    pub fn resolve(
        machine_files: bool,
        command_root: Option<&std::ffi::OsStr>,
    ) -> Result<Self, &'static str> {
        let root = command_root.unwrap_or_else(|| std::ffi::OsStr::new("project"));
        match root.to_str() {
            Some("project") if machine_files => Ok(Self::MachineFiles),
            Some("project") => Ok(Self::Project),
            Some("machine") if !machine_files => {
                Err("KEPIK_EXEC_ROOT=machine requires KEPIK_EFFECTS=machine")
            }
            Some("machine") if !cfg!(windows) => Err(
                "KEPIK_EXEC_ROOT=machine requires Windows. Use project commands on this platform.",
            ),
            Some("machine") => Ok(Self::MachineCommands),
            _ => Err("KEPIK_EXEC_ROOT must be project or machine"),
        }
    }

    /// Verify the selected project before advertising machine file tools.
    /// The caller resolves the state path even if it has not been created.
    pub fn validate_machine_project(project: &Path, resolved_state: &Path) -> io::Result<()> {
        MachineAccess::for_state(resolved_state.to_owned())?.validate_project(project)
    }

    /// Windows machine commands with the full network grant run directly
    /// on the host. A wider file grant alone cannot provide network isolation
    /// to such a shell, so isolated commands still use MXC.
    pub fn uses_windows_host_shell(self, network: super::NetworkMode) -> bool {
        self == Self::MachineCommands && network == super::NetworkMode::Full
    }

    pub fn command_root(self) -> &'static str {
        if self == Self::MachineCommands {
            "machine"
        } else {
            "project"
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct MachineAccess {
    pub roots: Vec<PathBuf>,
    pub denied: Vec<PathBuf>,
}

pub(super) const LEGACY_DIR: &str = ".kern";

pub(super) const MACHINE_PATH_GUIDANCE: &str =
    "Choose a local absolute path outside protected state, without aliases or parent traversal.";

pub(super) const WINDOWS_ABSOLUTE_FILE_SCOPE: &str =
    "Windows file tools accept absolute paths only on verified local fixed drives. Optical drives, including mounted ISO images, are excluded.";

impl MachineAccess {
    pub fn new(state: &Path) -> io::Result<Self> {
        let state = state.canonicalize()?;
        if !state.is_dir() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "Invalid state directory",
            ));
        }
        Self::for_state(state)
    }

    fn for_state(state: PathBuf) -> io::Result<Self> {
        if !state.is_absolute() || state.parent().is_none() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "Invalid state directory",
            ));
        }
        let roots = local_roots()?;
        let mut denied = vec![state];
        // Build names lexically. Never open legacy state to prepare a policy.
        let mut homes = Vec::new();
        for key in ["HOME", "USERPROFILE"] {
            if let Some(home) = std::env::var_os(key)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
            {
                homes.push(home);
            }
        }
        if let Some(home) = std::env::home_dir() {
            homes.push(home);
        }
        if homes.is_empty() {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "Cannot identify protected user state",
            ));
        }
        for home in homes {
            for name in [LEGACY_DIR, ".kepik", ".codex", ".agents", ".config/kepik"] {
                denied.push(home.join(name));
            }
        }
        if let Some(config) = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            denied.push(config.join("kepik"));
        }
        #[cfg(target_os = "linux")]
        for system in ["/proc", "/sys", "/dev", "/run"] {
            denied.push(PathBuf::from(system));
        }
        denied.sort();
        denied.dedup();
        Ok(Self { roots, denied })
    }

    pub fn validate_project(&self, project: &Path) -> io::Result<()> {
        if project.parent().is_none() || !self.allows(project) {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "Choose a local project directory outside protected state",
            ));
        }
        Ok(())
    }

    pub fn allows(&self, path: &Path) -> bool {
        self.roots.iter().any(|root| contains(root, path))
            && !self
                .denied
                .iter()
                .any(|forbidden| contains(forbidden, path))
            && !path.components().any(|part| {
                [LEGACY_DIR, ".kepik", ".codex", ".agents"]
                    .iter()
                    .any(|name| part.as_os_str().eq_ignore_ascii_case(name))
            })
    }

    /// Explain an already refused drive-letter path using only the captured
    /// grant. Never probe a caller-selected drive or infer its current type.
    pub(super) fn excludes_windows_drive(&self, path: &str) -> bool {
        let [letter, b':', b'\\' | b'/', ..] = path.as_bytes() else {
            return false;
        };
        letter.is_ascii_alphabetic()
            && !path.chars().any(char::is_control)
            && !self.roots.iter().any(|root| {
                super::fs::windows_containment::is_contained_in_windows_root(
                    &root.to_string_lossy(),
                    &path[..3],
                )
            })
    }

    /// Validate the complete name before opening even its first directory.
    /// A fully qualified path selects a *known* volume. The existing rooted
    /// walkers still check every component, handle, link and edit precondition.
    pub fn target(&self, path: &str) -> io::Result<(&Path, String)> {
        let invalid = || io::Error::new(ErrorKind::PermissionDenied, MACHINE_PATH_GUIDANCE);
        let input = Path::new(path);
        if !input.is_absolute() || path.chars().any(char::is_control) {
            return Err(invalid());
        }
        #[cfg(windows)]
        if !matches!(input.components().next(), Some(std::path::Component::Prefix(p))
                if matches!(p.kind(), std::path::Prefix::Disk(_)))
        {
            return Err(invalid());
        }
        let root = self
            .roots
            .iter()
            .find(|r| contains(r, input))
            .ok_or_else(invalid)?;
        let mut relative = PathBuf::new();
        for component in input.components() {
            use std::path::Component;
            match component {
                Component::Normal(name) => {
                    // Reject potential short-name aliases for excluded directories.
                    #[cfg(windows)]
                    if name
                        .to_string_lossy()
                        .as_bytes()
                        .windows(2)
                        .any(|s| s[0] == b'~' && s[1].is_ascii_digit())
                    {
                        return Err(invalid());
                    }
                    relative.push(name);
                }
                Component::ParentDir => return Err(invalid()),
                Component::RootDir | Component::Prefix(_) | Component::CurDir => {}
            }
        }
        if !self.allows(&root.join(&relative)) {
            return Err(invalid());
        }
        let relative = relative.to_str().ok_or_else(invalid)?;
        if relative.is_empty() {
            return Ok((root, ".".into()));
        }
        #[cfg(windows)]
        super::fs::windows_containment::validate_windows_relative_path(relative)?;
        #[cfg(not(windows))]
        super::capability::validate_relative(relative)?;
        Ok((root, relative.to_owned()))
    }
}

// A link inside an allowed directory can name an inode in excluded state.
pub(super) fn check_file(file: &std::fs::File) -> io::Result<()> {
    #[cfg(windows)]
    return super::windows_exec::check_single_link(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if file.metadata()?.nlink() == 1 {
            return Ok(());
        }
        Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "Machine file access refuses hard links",
        ))
    }
    #[cfg(not(any(windows, unix)))]
    Err(io::ErrorKind::Unsupported.into())
}

fn contains(root: &Path, path: &Path) -> bool {
    #[cfg(windows)]
    {
        super::fs::windows_containment::is_contained_in_windows_root(
            &root.to_string_lossy(),
            &path.to_string_lossy(),
        )
    }
    #[cfg(not(windows))]
    path.starts_with(root)
}

#[cfg(windows)]
fn local_roots() -> io::Result<Vec<PathBuf>> {
    use windows_sys::Win32::{
        Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives},
        System::WindowsProgramming::DRIVE_FIXED,
    };
    // SAFETY: no parameters. Only local fixed volumes are eligible. No UNC
    // names, mapped network drives, devices or arbitrary caller-supplied roots.
    let mask = unsafe { GetLogicalDrives() };
    if mask == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut roots = vec![];
    for letter in b'A'..=b'Z' {
        if mask & (1 << (letter - b'A')) == 0 {
            continue;
        }
        let drive = [letter as u16, b':' as u16, b'\\' as u16, 0];
        // SAFETY: drive is a NUL-terminated UTF-16 drive root.
        if unsafe { GetDriveTypeW(drive.as_ptr()) } == DRIVE_FIXED {
            let path = PathBuf::from(format!("{}:\\", letter as char));
            // Reject directory aliases (including substituted drive letters).
            if path.canonicalize().is_ok_and(|real| {
                real.parent().is_none()
                    && super::sandbox::normalize_windows_cwd(&real).is_ok_and(|p| p == path)
            }) {
                roots.push(path);
            }
        }
    }
    if roots.is_empty() {
        return Err(io::Error::new(
            ErrorKind::Unsupported,
            "No local fixed drive is available",
        ));
    }
    Ok(roots)
}

#[cfg(not(windows))]
fn local_roots() -> io::Result<Vec<PathBuf>> {
    Ok(vec![PathBuf::from("/")])
}

#[test]
fn excluded_windows_drive_diagnostic_uses_the_captured_roots_only() {
    let access = MachineAccess {
        roots: vec![PathBuf::from(r"C:\")],
        denied: vec![PathBuf::from(r"C:\protected")],
    };
    for path in [r"D:\samples\manual.txt", "d:/", "Z:/folder"] {
        assert!(access.excludes_windows_drive(path), "{path}");
    }
    for path in [
        r"C:\protected",
        "c:/folder",
        r"C:\folder\..\file",
        r"\\server\share",
        r"\\?\D:\folder",
        "D:relative",
        "D:/bad\0path",
        "relative",
    ] {
        assert!(!access.excludes_windows_drive(path), "{path}");
    }
}

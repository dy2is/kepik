//! Offline setup. Only the four release files and their version marker are replaced.
use crate::{NAMES, PACKAGE};
use semver::Version;
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Error, ErrorKind, Read, Write};
use std::path::{Component, Path};

const VERSION: &str = kepik_updates::build_version();
const MARKER: &str = ".kepik-version";
const LOCK: &str = ".kepik-setup.lock";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Install,
    Update,
    Repair,
    Current,
}

pub fn inspect(target: &Path) -> io::Result<Mode> {
    Package(PACKAGE).inspect(target)
}

/// Read the marker even if this setup is older or has no bundled payload.
/// An unpacked manual installation may have no recorded version.
pub fn installed_version(target: &Path) -> io::Result<Option<Version>> {
    check_directory(target)?;
    let marker = target.join(MARKER);
    let Some(meta) = file_info(&marker)? else {
        return Ok(None);
    };
    if meta.len() > 256 {
        return Err(invalid("Unexpected version marker"));
    }
    Version::parse(fs::read_to_string(marker)?.trim())
        .map(Some)
        .map_err(|_| invalid("Invalid installed version"))
}

// Bound inflation by the length pinned at build time. Never use a filename
// or a size supplied by the compressed stream.
fn unpack(data: &[u8], length: u64, output: &mut impl Write) -> io::Result<()> {
    let decoder = flate2::bufread::ZlibDecoder::new(data);
    let mut bounded = decoder.take(length + 1);
    if io::copy(&mut bounded, output)? != length
        || bounded.into_inner().total_in() != data.len() as u64
    {
        return Err(invalid("Unexpected embedded file length"));
    }
    Ok(())
}

pub fn verify_source(source: &Path) -> io::Result<()> {
    if !crate::EMBEDDED.is_empty() {
        Package(PACKAGE).check_pins()?;
        if crate::EMBEDDED.len() != NAMES.len() {
            return Err(invalid("Incomplete preview"));
        }
        for (bytes, &(len, hash)) in crate::EMBEDDED.iter().zip(PACKAGE) {
            let mut digest = Sha256::new();
            unpack(bytes, len, &mut digest)?;
            if format!("{:x}", digest.finalize()) != hash {
                return Err(invalid("Invalid embedded preview"));
            }
        }
        return Ok(());
    }
    Package(PACKAGE).verify(source)
}

pub fn apply(
    source: &Path,
    target: &Path,
    expected_mode: Mode,
    progress: impl FnMut(f32),
) -> io::Result<()> {
    Package(PACKAGE).apply_from(source, target, expected_mode, progress, crate::EMBEDDED)
}

#[derive(Debug)]
enum Failure {
    Newer,
    Rollback(Error, std::path::PathBuf),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Newer => write!(f, "A newer version is installed"),
            Self::Rollback(error, path) => write!(
                f,
                "{error}. Rollback incomplete. Recovery files in {}",
                path.display()
            ),
        }
    }
}

impl std::error::Error for Failure {}

pub fn newer_version(error: &Error) -> bool {
    matches!(
        error.get_ref().and_then(|e| e.downcast_ref::<Failure>()),
        Some(Failure::Newer)
    )
}

pub fn rollback_incomplete(error: &Error) -> bool {
    matches!(
        error.get_ref().and_then(|e| e.downcast_ref::<Failure>()),
        Some(Failure::Rollback(..))
    )
}

fn invalid(message: &'static str) -> Error {
    Error::new(ErrorKind::InvalidData, message)
}

fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT includes directory junctions.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

// Check each parent before looking up its child, even for a missing destination.
pub fn check_directory(path: &Path) -> io::Result<()> {
    if !path.is_absolute() || path.parent().is_none() {
        return Err(invalid("Expected an absolute local directory"));
    }
    for component in path.components() {
        match component {
            #[cfg(windows)]
            Component::Prefix(prefix)
                if !matches!(
                    prefix.kind(),
                    std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
                ) =>
            {
                return Err(invalid("Expected a local drive"))
            }
            Component::ParentDir => return Err(invalid("Unexpected parent traversal")),
            Component::Normal(name) => {
                let name = name.to_string_lossy();
                if name.eq_ignore_ascii_case(".kern")
                    || name.ends_with(['.', ' '])
                    || name.contains(':')
                {
                    return Err(invalid("Unsupported directory component"));
                }
            }
            _ => {}
        }
    }
    for parent in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        match parent.symlink_metadata() {
            Ok(meta) if is_link(&meta) || !meta.is_dir() => {
                return Err(invalid("Expected a plain directory"));
            }
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => break,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn file_info(path: &Path) -> io::Result<Option<Metadata>> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() && !is_link(&meta) => Ok(Some(meta)),
        Ok(_) => Err(invalid("Expected a regular file")),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn matches(path: &Path, (length, hash): (u64, &str)) -> io::Result<bool> {
    let mut digest = Sha256::new();
    let mut file = File::open(path)?.take(length + 1);
    Ok(io::copy(&mut file, &mut digest)? == length && format!("{:x}", digest.finalize()) == hash)
}

struct Package<'a>(&'a [(u64, &'a str)]);

impl Package<'_> {
    fn check_pins(&self) -> io::Result<()> {
        if self.0.len() != NAMES.len() {
            return Err(Error::new(ErrorKind::NotFound, "Missing setup package"));
        }
        Ok(())
    }

    fn verify(&self, source: &Path) -> io::Result<()> {
        self.check_pins()?;
        check_directory(source)?;
        for (name, &pin) in NAMES.into_iter().zip(self.0) {
            let path = source.join(name);
            if file_info(&path)?.is_none() {
                return Err(Error::new(ErrorKind::NotFound, name));
            }
            if !matches(&path, pin)? {
                return Err(invalid("Setup file does not match the release"));
            }
        }
        Ok(())
    }

    fn inspect(&self, target: &Path) -> io::Result<Mode> {
        let release = Version::parse(VERSION).expect("Cargo package version");
        self.inspect_release(target, &release)
    }

    fn inspect_release(&self, target: &Path, release: &Version) -> io::Result<Mode> {
        self.check_pins()?;
        // Changing channels never authorizes a downgrade. SemVer ignores build
        // metadata but orders numeric nightly identifiers numerically.
        let version = installed_version(target)?.map(|v| {
            let build = |value: &Version| {
                value
                    .build
                    .as_str()
                    .strip_prefix("preview.")?
                    .parse::<u64>()
                    .ok()
            };
            v.cmp_precedence(release)
                .then_with(|| match (build(&v), build(release)) {
                    (Some(old), Some(new)) => old.cmp(&new),
                    _ => Ordering::Equal,
                })
        });
        if version == Some(Ordering::Greater) {
            return Err(Error::new(ErrorKind::InvalidData, Failure::Newer));
        }
        let mut present = [false; NAMES.len()];
        let mut current = true;
        for (i, (name, &pin)) in NAMES.into_iter().zip(self.0).enumerate() {
            let path = target.join(name);
            present[i] = file_info(&path)?.is_some();
            current = current && present[i] && matches(&path, pin)?;
        }
        Ok(match version {
            Some(Ordering::Less) => Mode::Update,
            _ if current => Mode::Current,
            None if !present.contains(&true) => Mode::Install,
            // A manually unpacked release may have no version marker.
            None if present[0] || present[2] => Mode::Update,
            _ => Mode::Repair,
        })
    }

    #[cfg(test)]
    fn apply(
        &self,
        source: &Path,
        target: &Path,
        expected: Mode,
        progress: impl FnMut(f32),
    ) -> io::Result<()> {
        self.apply_from(source, target, expected, progress, &[])
    }

    fn apply_from(
        &self,
        source: &Path,
        target: &Path,
        expected: Mode,
        mut progress: impl FnMut(f32),
        embedded: &[&[u8]],
    ) -> io::Result<()> {
        self.check_pins()?;
        if embedded.is_empty() {
            check_directory(source)?;
        } else if embedded.len() != NAMES.len() {
            return Err(invalid("Incomplete preview"));
        }
        check_directory(target)?;
        fs::create_dir_all(target)?;
        check_directory(target)?;
        let _lock = acquire_lock(target)?;
        if self.inspect(target)? != expected {
            return Err(invalid("Installation changed since inspection"));
        }
        progress(0.0);
        if expected != Mode::Current {
            check_directory(target)?;
            // The same volume allows renames in both directions. Never open
            // an existing product file for truncation.
            let stage = tempfile::Builder::new()
                .prefix(".kepik-setup-")
                .tempdir_in(target)?;
            let total = self.0.iter().map(|pin| pin.0).sum::<u64>();
            let mut copied = 0;
            for (index, (name, &(length, _))) in NAMES.into_iter().zip(self.0).enumerate() {
                check_directory(stage.path())?;
                let mut dst = File::create_new(stage.path().join(name))?;
                if let Some(bytes) = embedded.get(index) {
                    unpack(bytes, length, &mut dst)?;
                } else {
                    check_directory(source)?;
                    let path = source.join(name);
                    if file_info(&path)?.is_none() {
                        return Err(Error::new(ErrorKind::NotFound, name));
                    }
                    let mut src = File::open(path)?.take(length + 1);
                    if io::copy(&mut src, &mut dst)? != length {
                        return Err(invalid("Unexpected setup file length"));
                    }
                }
                dst.sync_all()?;
                copied += length;
                progress(0.8 * copied as f32 / total as f32);
            }
            check_directory(stage.path())?;
            let mut marker = File::create_new(stage.path().join(MARKER))?;
            writeln!(marker, "{VERSION}")?;
            marker.sync_all()?;
            drop(marker);
            self.verify(stage.path())?;
            if self.inspect(target)? != expected {
                return Err(invalid("Installation changed while staging"));
            }
            publish(stage, target)?;
        }
        progress(1.0);
        Ok(())
    }
}

fn acquire_lock(target: &Path) -> io::Result<File> {
    let path = target.join(LOCK);
    file_info(&path)?;
    // Keep the lock file between runs so two processes cannot lock different inodes.
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(3); // Allow readers and writers, deny deletion.
    }
    let file = options.open(path)?;
    if let Err(e) = fs2::FileExt::try_lock_exclusive(&file) {
        if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() {
            return Err(Error::new(
                ErrorKind::WouldBlock,
                "Setup is already running",
            ));
        }
        return Err(e);
    }
    Ok(file)
}

fn publish(stage: tempfile::TempDir, target: &Path) -> io::Result<()> {
    let backup = stage.path().join("previous");
    fs::create_dir(&backup)?;
    let mut saved = Vec::new();
    let mut added = Vec::new();
    let files = NAMES.into_iter().chain([MARKER]);
    let result = (|| {
        check_directory(target)?;
        // Move every old file before exposing any new binary. A locked
        // executable can fail this phase after earlier moves succeeded.
        for name in files.clone() {
            let path = target.join(name);
            if file_info(&path)?.is_some() {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::OpenOptionsExt;
                    // Windows can allow renaming a running executable.
                    OpenOptions::new()
                        .write(true)
                        .share_mode(0)
                        .open(&path)
                        .map_err(|e| Error::new(ErrorKind::WouldBlock, e))?;
                }
                fs::rename(path, backup.join(name))?;
                saved.push(name);
            }
        }
        for name in files {
            fs::rename(stage.path().join(name), target.join(name))?;
            if !saved.contains(&name) {
                added.push(name);
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        let mut failed = false;
        for name in added {
            failed |= fs::remove_file(target.join(name)).is_err();
        }
        for name in saved.into_iter().rev() {
            failed |= fs::rename(backup.join(name), target.join(name)).is_err();
        }
        if failed {
            // Never let TempDir cleanup erase the only surviving originals.
            return Err(Error::other(Failure::Rollback(error, stage.keep())));
        }
        return Err(error);
    }
    Ok(())
}

pub fn installed_size_kb(target: &Path) -> u32 {
    let actual: u64 = NAMES
        .iter()
        .filter_map(|name| file_info(&target.join(name)).ok().flatten())
        .map(|meta| meta.len())
        .sum();
    let bytes = if actual > 0 {
        actual
    } else {
        PACKAGE.iter().map(|(len, _)| *len).sum()
    };
    (bytes / 1024).clamp(1, u64::from(u32::MAX)) as u32
}

pub fn uninstall(target: &Path, mut progress: impl FnMut(f32)) -> io::Result<()> {
    check_directory(target)?;
    match target.symlink_metadata() {
        Ok(meta) if is_link(&meta) || !meta.is_dir() => {
            return Err(invalid("Expected a plain directory"));
        }
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {
            progress(1.0);
            return Ok(());
        }
        Err(e) => return Err(e),
    }
    let lock = acquire_lock(target)?;
    progress(0.1);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        for name in NAMES {
            let path = target.join(name);
            if file_info(&path)?.is_some() {
                OpenOptions::new()
                    .write(true)
                    .share_mode(0)
                    .open(&path)
                    .map_err(|e| Error::new(ErrorKind::WouldBlock, e))?;
            }
        }
    }
    let targets: Vec<_> = NAMES.into_iter().chain([MARKER]).collect();
    for (index, name) in targets.iter().enumerate() {
        let path = target.join(name);
        if file_info(&path)?.is_some() {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        progress(0.1 + 0.7 * (index + 1) as f32 / targets.len() as f32);
    }
    drop(lock);
    match fs::remove_file(target.join(LOCK)) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    if fs::read_dir(target)?.next().is_none() {
        let _ = fs::remove_dir(target);
    }
    progress(1.0);
    Ok(())
}

#[cfg(test)]
mod tests;

//! Offline setup. Only the four release files and their version marker are replaced.
use crate::{NAMES, PACKAGE};
use semver::Version;
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Error, ErrorKind, Read, Write};
use std::path::{Component, Path};
use std::time::{Duration, Instant};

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

/// Controls how [`apply_with_retry`] waits for target file locks during upgrades.
pub struct PublishWait<F> {
    pub timeout: Duration,
    pub poll_interval: Duration,
    pub grace_period: Duration,
    pub on_grace_elapsed: F,
}

pub fn apply(
    source: &Path,
    target: &Path,
    expected_mode: Mode,
    progress: impl FnMut(f32),
) -> io::Result<()> {
    Package(PACKAGE).apply_from(source, target, expected_mode, progress, crate::EMBEDDED)
}

/// Stages once and retries only lock acquisition and publish swapping up to `wait.timeout`.
pub fn apply_with_retry(
    source: &Path,
    target: &Path,
    expected_mode: Mode,
    progress: impl FnMut(f32),
    wait: PublishWait<impl FnMut(&Path)>,
) -> io::Result<()> {
    Package(PACKAGE).apply_from_with_retry(
        source,
        target,
        expected_mode,
        progress,
        crate::EMBEDDED,
        RetryPlan {
            wait,
            target_unlocked: target_files_unlocked,
        },
    )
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
                .then_with(|| build(&v).cmp(&build(release)))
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
        progress: impl FnMut(f32),
        embedded: &[&[u8]],
    ) -> io::Result<()> {
        self.apply_from_with_retry(
            source,
            target,
            expected,
            progress,
            embedded,
            RetryPlan {
                wait: PublishWait {
                    timeout: Duration::ZERO,
                    poll_interval: Duration::ZERO,
                    grace_period: Duration::ZERO,
                    on_grace_elapsed: |_: &Path| {},
                },
                target_unlocked: target_files_unlocked,
            },
        )
    }

    fn apply_from_with_retry(
        &self,
        source: &Path,
        target: &Path,
        expected: Mode,
        mut progress: impl FnMut(f32),
        embedded: &[&[u8]],
        mut plan: RetryPlan<impl FnMut(&Path), impl FnMut(&Path) -> io::Result<()>>,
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

        let mut remaining_budget = plan.wait.timeout;
        let lock_wait_start = Instant::now();
        let _lock = loop {
            match acquire_lock(target) {
                Ok(lock) => break lock,
                Err(err)
                    if is_lock_error(&err)
                        && !remaining_budget.is_zero()
                        && lock_wait_start.elapsed() < remaining_budget =>
                {
                    let left = remaining_budget.saturating_sub(lock_wait_start.elapsed());
                    if left.is_zero() {
                        return Err(err);
                    }
                    std::thread::sleep(plan.wait.poll_interval.min(left));
                }
                Err(err) => return Err(err),
            }
        };
        remaining_budget = remaining_budget.saturating_sub(lock_wait_start.elapsed());

        if self.inspect(target)? != expected {
            return Err(invalid("Installation changed since inspection"));
        }
        let mut last_progress = -1.0_f32;
        let mut emit = |value: f32| {
            let clamped = value.clamp(0.0, 1.0);
            if clamped > last_progress {
                last_progress = clamped;
                progress(clamped);
            }
        };
        emit(0.0);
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
                emit(0.8 * copied as f32 / total as f32);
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

            let mut stage = Some(stage);
            let publish_wait_start = Instant::now();
            let mut grace_fired = false;
            let mut last_wait_progress = 0.8_f32;
            loop {
                let attempt = (plan.target_unlocked)(target)
                    .and_then(|()| publish_staged(&mut stage, target));
                match attempt {
                    Ok(()) => break,
                    Err(err) if is_lock_error(&err) => {
                        let elapsed = publish_wait_start.elapsed();
                        if remaining_budget.is_zero() || elapsed >= remaining_budget {
                            return Err(err);
                        }
                        if !grace_fired && elapsed >= plan.wait.grace_period {
                            grace_fired = true;
                            (plan.wait.on_grace_elapsed)(target);
                        }
                        let frac = (elapsed.as_secs_f32() / remaining_budget.as_secs_f32())
                            .clamp(0.0, 1.0);
                        let wait_progress = 0.8 + 0.12 * frac;
                        if wait_progress >= last_wait_progress + 0.005 {
                            last_wait_progress = wait_progress;
                            emit(wait_progress);
                        }
                        let left = remaining_budget.saturating_sub(elapsed);
                        if left.is_zero() {
                            return Err(err);
                        }
                        std::thread::sleep(plan.wait.poll_interval.min(left));
                    }
                    Err(err) => return Err(err),
                }
            }
        }
        emit(1.0);
        Ok(())
    }
}

struct RetryPlan<F, U> {
    wait: PublishWait<F>,
    target_unlocked: U,
}

fn is_lock_error(err: &Error) -> bool {
    if err.kind() == ErrorKind::WouldBlock {
        return true;
    }
    #[cfg(windows)]
    if matches!(err.raw_os_error(), Some(32 | 33)) {
        return true;
    }
    false
}

fn target_files_unlocked(target: &Path) -> io::Result<()> {
    check_directory(target)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        for name in NAMES.into_iter().chain([MARKER]) {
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
    Ok(())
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

#[cfg(test)]
fn publish(stage: tempfile::TempDir, target: &Path) -> io::Result<()> {
    publish_staged(&mut Some(stage), target)
}

fn publish_staged(stage: &mut Option<tempfile::TempDir>, target: &Path) -> io::Result<()> {
    let stage_ref = stage
        .as_ref()
        .ok_or_else(|| invalid("Missing staging directory"))?;
    let backup = stage_ref.path().join("previous");
    if !backup.try_exists()? {
        fs::create_dir(&backup)?;
    } else if !backup
        .symlink_metadata()
        .is_ok_and(|m| m.is_dir() && !is_link(&m))
    {
        return Err(invalid("Unexpected backup entry in staging directory"));
    }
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
            fs::rename(stage_ref.path().join(name), target.join(name))?;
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
            let kept = stage.take().expect("staging dir present").keep();
            return Err(Error::other(Failure::Rollback(error, kept)));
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

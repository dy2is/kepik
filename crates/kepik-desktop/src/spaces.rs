//! Managed roots are ordinary daemon projects with a private per-chat cwd.
use super::*;
use std::{fs, io, path::Path, sync::mpsc};

pub(super) type Import = mpsc::Receiver<io::Result<Vec<String>>>;

fn base() -> Option<PathBuf> {
    #[cfg(windows)]
    let data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    data.filter(|p| p.is_absolute())
        .map(|p| p.join("Kepik/Conversations"))
}

fn belongs(path: &Path, base: &Path) -> bool {
    let display = scope::display_path(path);
    let path = Path::new(&display);
    path.parent() == Some(base)
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Lexical only. Listing history must never open paths from a journal.
pub(super) fn managed(path: &Path) -> bool {
    base().is_some_and(|b| belongs(path, &b))
}

pub(super) fn verified(path: &Path) -> bool {
    managed(path) && imports::checked(path).is_ok_and(|(real, _)| real == path && real.is_dir())
}

fn allocate(base: &Path) -> io::Result<PathBuf> {
    imports::validate(base)?;
    if imports::protected(base, false) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(not(unix))]
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    let mut missing = vec![];
    let mut parent = base;
    while fs::symlink_metadata(parent).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
        missing.push(parent);
        parent = parent.parent().ok_or(io::ErrorKind::InvalidInput)?;
    }
    let (_real, mut held) = imports::checked(parent)?;
    held.push(imports::directory(parent)?);
    for dir in missing.into_iter().rev() {
        if let Err(e) = builder.create(dir) {
            if e.kind() != io::ErrorKind::AlreadyExists {
                return Err(e);
            }
        }
        held.push(imports::directory(dir)?);
    }
    let path = base.join(uuid::Uuid::new_v4().simple().to_string());
    builder.create(&path)?;
    let (real, _) = imports::checked(&path)?;
    if !belongs(&real, base) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(real)
}

pub(super) fn create() -> io::Result<PathBuf> {
    allocate(&base().ok_or(io::ErrorKind::NotFound)?)
}

impl Desktop {
    pub(super) fn explicit_project(&self) -> Option<&Path> {
        self.project.as_deref().filter(|p| !managed(p))
    }

    pub(super) fn choose_attachments(&mut self, ctx: &Context, folders: bool) {
        if !self.can_navigate() {
            return;
        }
        let Some(root) = self.project.clone() else {
            return;
        };
        let dialog = rfd::FileDialog::new();
        let Some(paths) = (if folders {
            dialog.pick_folders()
        } else {
            dialog.pick_files()
        }) else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        self.importing = Some(rx);
        self.error.clear();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(imports::import(&root, &paths));
            ctx.request_repaint();
        });
    }

    pub(super) fn poll_import(&mut self) {
        let Some(rx) = &self.importing else {
            return;
        };
        match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Ok(Ok(paths)) => {
                for path in paths {
                    if !self.draft.is_empty() && !self.draft.ends_with('\n') {
                        self.draft.push('\n');
                    }
                    self.draft.push_str(&format!(
                        "\u{60}{}\u{60} ",
                        path.replace('\u{60}', "\\\u{60}")
                    ));
                }
                self.focus = true;
            }
            _ => {
                self.error =
                    tr("Could not attach. Check access, links and limits (1 GiB, 10,000 entries).")
                        .into()
            }
        }
        self.importing = None;
        self.panel = None;
    }
}

#[test]
fn separate_local_roots_exclude_nested_and_external_paths() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().join("Kepik/Conversations");
    let a = allocate(&base).unwrap();
    let b = allocate(&base).unwrap();
    assert_ne!(a, b);
    assert!(belongs(&a, &base));
    assert!(!belongs(&a.join(b.file_name().unwrap()), &base));
    assert!(!belongs(&temp.path().join(a.file_name().unwrap()), &base));
}

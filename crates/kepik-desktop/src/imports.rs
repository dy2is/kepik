//! Local snapshots selected by the user. No parser, shell or provider runs here.
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

const MAX_BYTES: u64 = 1 << 30;
const MAX_ENTRIES: usize = 10_000;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "Unsafe attachment path.")
}

fn too_large() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "Attachment limit exceeded.")
}

pub(super) fn validate(path: &Path) -> io::Result<()> {
    if !path.is_absolute() {
        return Err(invalid());
    }
    for part in path.components() {
        match part {
            Component::Normal(name) => {
                let name = name.to_str().ok_or_else(invalid)?;
                let key = name.trim_end_matches(['.', ' ']);
                if key.eq_ignore_ascii_case(".kepik")
                    || key.eq_ignore_ascii_case(".kern")
                    || name.chars().any(char::is_control)
                    || name.contains(['\\', ':'])
                {
                    return Err(invalid());
                }
            }
            Component::ParentDir | Component::CurDir => return Err(invalid()),
            #[cfg(windows)]
            Component::Prefix(prefix) => {
                use std::path::Prefix;
                if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
                    return Err(invalid());
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn plain(meta: &Metadata) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(invalid());
        }
    }
    if meta.is_dir() || meta.is_file() {
        Ok(())
    } else {
        Err(invalid())
    }
}

// Hold each selected directory open during traversal. On Windows deny
// directory renames and open the reparse point itself, never its target.
pub(super) fn directory(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options
            .access_mode(0x80)
            .share_mode(3)
            .custom_flags(0x02200000);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(0o200000 | 0o400000);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    plain(&meta)?;
    if !meta.is_dir() {
        return Err(invalid());
    }
    Ok(file)
}

pub(super) fn checked(path: &Path) -> io::Result<(PathBuf, Vec<File>)> {
    validate(path)?;
    let mut held = Vec::new();
    let mut ancestors: Vec<_> = path.ancestors().skip(1).collect();
    ancestors.reverse();
    for dir in ancestors {
        plain(&fs::symlink_metadata(dir)?)?;
        held.push(directory(dir)?);
    }
    plain(&fs::symlink_metadata(path)?)?;
    let canonical = path.canonicalize()?;
    validate(&canonical)?;
    Ok((canonical, held))
}

fn within(path: &Path, root: &Path) -> bool {
    #[cfg(windows)]
    {
        let fold = |p: &Path| {
            PathBuf::from(
                p.to_string_lossy()
                    .trim_start_matches(r"\\?\")
                    .replace('/', "\\")
                    .to_lowercase(),
            )
        };
        fold(path).starts_with(fold(root))
    }
    #[cfg(not(windows))]
    path.starts_with(root)
}

pub(super) fn protected(path: &Path, importing: bool) -> bool {
    let home =
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    let custom = std::env::var_os("KEPIK_HOME").map(PathBuf::from);
    if let Some(home) = home {
        if within(&home, path) {
            return true;
        }
    }
    custom.is_some_and(|state| {
        let state = std::path::absolute(&state).unwrap_or(state);
        within(path, &state) || (importing && within(&state, path))
    })
}

/// Use the same no-follow and identity checks for previewing a copy as for importing it.
pub(super) fn open_plain_file(source: &Path, meta: &Metadata) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000).share_mode(1);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(0o400000 | 0o4000);
    }
    let input = options.open(source)?;
    let opened = input.metadata()?;
    plain(&opened)?;
    if !opened.is_file() || opened.len() != meta.len() {
        return Err(invalid());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (meta.dev(), meta.ino()) != (opened.dev(), opened.ino()) {
            return Err(invalid());
        }
    }
    Ok(input)
}

struct Batch {
    remaining: u64,
    entries: usize,
}

impl Batch {
    fn copy(&mut self, source: &Path, dest: &Path, depth: usize) -> io::Result<()> {
        self.entries += 1;
        if depth > 64 || self.entries > MAX_ENTRIES {
            return Err(too_large());
        }
        validate(source)?;
        let meta = fs::symlink_metadata(source)?;
        plain(&meta)?;
        if meta.is_dir() {
            let _source_guard = directory(source)?;
            fs::create_dir(dest)?;
            let _dest_guard = directory(dest)?;
            for item in fs::read_dir(source)? {
                let item = item?;
                self.copy(&item.path(), &dest.join(item.file_name()), depth + 1)?;
            }
        } else {
            if meta.len() > self.remaining {
                return Err(too_large());
            }
            let input = open_plain_file(source, &meta)?;
            let mut output = File::create_new(dest)?;
            let copied = io::copy(&mut input.take(meta.len() + 1), &mut output)?;
            if copied != meta.len() {
                return Err(io::Error::other("Attachment changed during import."));
            }
            self.remaining -= copied;
        }
        Ok(())
    }
}

pub(super) fn import(root: &Path, sources: &[PathBuf]) -> io::Result<Vec<String>> {
    if sources.is_empty() {
        return Ok(Vec::new());
    }
    if sources.len() > 128 {
        return Err(too_large());
    }
    let (root, _parents) = checked(root)?;
    if protected(&root, false) {
        return Err(invalid());
    }
    let _root_guard = directory(&root)?;
    let name = format!(
        "attachments-{:.10}",
        uuid::Uuid::new_v4().simple().to_string()
    );
    let batch = root.join(&name);
    let mut limits = Batch {
        remaining: MAX_BYTES,
        entries: 0,
    };
    fs::create_dir(&batch)?;
    let result = (|| {
        let _batch_guard = directory(&batch)?;
        let mut paths = Vec::new();
        for (index, selected) in sources.iter().enumerate() {
            let (source, _guards) = checked(selected)?;
            if within(&root, &source) || within(&source, &batch) || protected(&source, true) {
                return Err(invalid());
            }
            let leaf = source
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(invalid)?;
            // Separate equal basenames from different folders without renaming them.
            let slot = (index + 1).to_string();
            let folder = batch.join(&slot);
            fs::create_dir(&folder)?;
            let _slot_guard = directory(&folder)?;
            limits.copy(&source, &folder.join(leaf), 0)?;
            paths.push(format!("{name}/{slot}/{leaf}"));
        }
        Ok(paths)
    })();
    if result.is_err() {
        // This random directory was created exclusively by this invocation.
        let _ = fs::remove_dir_all(&batch);
    }
    result
}

/// Remove newly imported `<root>/attachments-<hex>` batch directories after
/// post-import validation rejects them. Every path is strictly validated via
/// `safe_join`, prefix checks, and symlink-free ancestor verification.
pub(super) fn cleanup_batch(root: &Path, relative_paths: &[String]) {
    let Ok((real_root, root_held)) = checked(root) else {
        return;
    };
    if protected(&real_root, false) {
        return;
    }
    let mut batches = std::collections::BTreeSet::new();
    for rel in relative_paths {
        if crate::attachments::safe_join(root, rel).is_none() {
            continue;
        }
        if let Some(batch) = rel
            .split('/')
            .next()
            .filter(|b| b.starts_with("attachments-"))
        {
            batches.insert(batch);
        }
    }
    drop(root_held);
    for batch in batches {
        let candidate = real_root.join(batch);
        let Ok((real_batch, held)) = checked(&candidate) else {
            continue;
        };
        if real_batch.parent() != Some(real_root.as_path())
            || real_batch.file_name().and_then(|n| n.to_str()) != Some(batch)
            || protected(&real_batch, false)
            || !fs::symlink_metadata(&real_batch).is_ok_and(|m| m.is_dir())
        {
            continue;
        }
        drop(held);
        let _ = fs::remove_dir_all(&real_batch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn imports_binary_files_and_complete_folders_as_distinct_snapshots() {
        let root = tempdir().unwrap();
        let other = tempdir().unwrap();
        let tree = other.path().join("été");
        fs::create_dir_all(tree.join("nested/empty")).unwrap();
        let file = tree.join("nested/data.bin");
        fs::write(&file, [0, 0xff, 10]).unwrap();
        let paths = import(root.path(), &[tree.clone(), file.clone(), file.clone()]).unwrap();
        fs::write(&file, [3]).unwrap();
        assert_eq!(paths.len(), 3);
        assert_ne!(paths[1], paths[2]);
        let copy = root.path().join(&paths[0]);
        assert!(copy.join("nested/empty").is_dir());
        assert_eq!(
            fs::read(copy.join("nested/data.bin")).unwrap(),
            [0, 0xff, 10]
        );
        assert_eq!(
            fs::read(root.path().join(&paths[1])).unwrap(),
            [0, 0xff, 10]
        );
    }

    #[test]
    fn imports_reject_recursion_state_and_overflow_without_partial_files() {
        let base = tempdir().unwrap();
        let root = base.path().join("chat");
        fs::create_dir(&root).unwrap();
        let item = base.path().join("first");
        fs::write(&item, [42]).unwrap();
        let error = import(&root, &[item.clone(), base.path().to_owned()]).unwrap_err();
        assert_eq!(error.to_string(), invalid().to_string());
        assert!(import(&root, std::slice::from_ref(&root)).is_err());
        assert!(validate(&base.path().join(".KEPIK/state")).is_err());
        assert!(validate(&base.path().join("folder/../secret")).is_err());
        let mut batch = Batch {
            remaining: 0,
            entries: 0,
        };
        assert!(batch.copy(&item, &root.join("copy"), 0).is_err());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        assert_eq!(fs::read(&item).unwrap(), [42]);
    }

    #[cfg(unix)]
    #[test]
    fn imports_refuse_linked_files_and_ancestors() {
        use std::os::unix::fs::symlink;
        let root = tempdir().unwrap();
        let other = tempdir().unwrap();
        let tree = other.path().join("tree");
        fs::create_dir(&tree).unwrap();
        let file = other.path().join("private");
        fs::write(&file, "fixture").unwrap();
        symlink(&file, tree.join("linked")).unwrap();
        assert!(import(root.path(), &[tree]).is_err());
        let alias = root.path().join("alias");
        symlink(other.path(), &alias).unwrap();
        assert!(import(root.path(), &[alias.join("private")]).is_err());
        assert!(import(&alias, &[file]).is_err());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }
}

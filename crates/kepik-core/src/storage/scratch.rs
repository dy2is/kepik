//! One request can spill the same body under different tags. Remember only
//! candidate file names while preparing that request. Each use still checks
//! the current file type and bytes, including files created during the request.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const MAX_NAMES: usize = 16_384;

#[derive(Default)]
pub(crate) struct ScratchNames {
    root: Option<PathBuf>,
    by_digest: HashMap<String, Vec<OsString>>,
    count: usize,
    #[cfg(test)]
    pub(crate) scans: usize,
}

impl ScratchNames {
    fn remember(&mut self, digest: &str, name: OsString) {
        if self.count >= MAX_NAMES {
            // Fall back to the single-lookup path for very large directories.
            // A partial index must never decide that an alias does not exist.
            self.by_digest.clear();
            self.count = MAX_NAMES + 1;
            return;
        }
        let names = self.by_digest.entry(digest.to_owned()).or_default();
        names.push(name);
        self.count += 1;
    }

    fn load(&mut self, dir: &Path) -> io::Result<()> {
        if self.root.as_deref() == Some(dir) {
            return Ok(());
        }
        self.root = None;
        self.by_digest.clear();
        self.count = 0;
        #[cfg(test)]
        {
            self.scans += 1;
        }
        for entry in fs::read_dir(dir)? {
            let name = entry?.file_name();
            let text = name.to_string_lossy();
            let Some((_, digest)) = text.strip_suffix(".txt").and_then(|s| s.rsplit_once('-'))
            else {
                continue;
            };
            if digest.len() == 24 && digest.bytes().all(|b| b.is_ascii_hexdigit()) {
                let key = digest.to_owned();
                self.remember(&key, name);
                if self.count > MAX_NAMES {
                    break;
                }
            }
        }
        self.root = Some(dir.to_owned());
        Ok(())
    }
}

fn matches(path: &Path, content: &[u8]) -> io::Result<bool> {
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err),
    };
    Ok(meta.is_file() && meta.len() == content.len() as u64 && fs::read(path)? == content)
}

/// Preserve the journal's lexicographic choice among byte-identical aliases.
/// A proposed destination may never be written. Its name is only a hint.
pub(super) fn reusable(
    index: Option<&mut ScratchNames>,
    destination: &Path,
    digest: &str,
    content: &[u8],
) -> io::Result<Option<PathBuf>> {
    let dir = destination.parent().expect("destination is inside scratch");
    let mut first: Option<PathBuf> = None;
    let mut check = |path: PathBuf| -> io::Result<()> {
        if matches(&path, content)? && first.as_ref().is_none_or(|old| path < *old) {
            first = Some(path);
        }
        Ok(())
    };
    if let Some(index) = index {
        index.load(dir)?;
        if index.count <= MAX_NAMES {
            let new_name = destination.file_name().expect("scratch filename");
            let mut known = false;
            for name in index.by_digest.get(digest).into_iter().flatten() {
                known |= name == new_name;
                check(dir.join(name))?;
            }
            if first.is_none() && !known {
                index.remember(digest, new_name.to_owned());
            }
            return Ok(first);
        }
    }
    let suffix = format!("-{digest}.txt");
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().ends_with(&suffix) {
            check(entry.path())?;
        }
    }
    Ok(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_name_limit_discards_the_partial_index_but_still_checks_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let digest = "d".repeat(24);
        let original = dir.path().join(format!("a-{digest}.txt"));
        let target = dir.path().join(format!("b-{digest}.txt"));
        fs::write(&original, b"old").unwrap();
        let mut names = ScratchNames {
            root: Some(dir.path().to_owned()),
            ..Default::default()
        };
        for i in 0..=MAX_NAMES {
            names.remember(&digest, OsString::from(format!("t{i}-{digest}.txt")));
        }
        assert!(names.by_digest.is_empty());
        assert_eq!(
            reusable(Some(&mut names), &target, &digest, b"old").unwrap(),
            Some(original)
        );
        assert_eq!(
            reusable(Some(&mut names), &target, &digest, b"new").unwrap(),
            None
        );
    }
}

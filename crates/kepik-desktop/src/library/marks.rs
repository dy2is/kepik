//! Device-only overrides. Store only conversation IDs, user-entered names,
//! and organization flags. A missing title always means "use the live preview".

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const MAX_TITLE: usize = 160;
// Twice the terminal queue history the daemon keeps for a live chat.
const MAX_HANDLED: usize = 64;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Mark {
    pub title: Option<String>,
    pub pinned: bool,
    pub archived: bool,
    // Explicitly restoring the original chat should keep it in recents even
    // when an identical project continuation would normally replace it.
    #[serde(skip_serializing_if = "is_false")]
    pub(super) restored: bool,
    // Queue IDs of unsent follow-ups the user has already dealt with. The
    // daemon keeps these rows in its journal, so hide them on this device.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) handled: Vec<String>,
}

fn is_false(value: &bool) -> bool {
    !value
}

pub(crate) enum Change {
    Pin(bool),
    Archive(bool),
    Rename(String),
    Handled(Vec<String>),
}

type Entries = BTreeMap<String, Mark>;

#[derive(Default)]
pub(crate) struct Marks {
    path: Option<PathBuf>,
    entries: Entries,
}

impl Marks {
    pub fn load(preferences: Option<PathBuf>) -> io::Result<Self> {
        let path = preferences
            .filter(|p| p.is_absolute())
            .ok_or_else(unavailable)?
            .with_file_name("desktop-library.json");
        Ok(Self {
            entries: read(&path)?,
            path: Some(path),
        })
    }

    pub fn reload(&mut self) -> io::Result<()> {
        if let Some(path) = self.path.as_deref() {
            self.entries = read(path)?;
        }
        Ok(())
    }

    pub fn get(&self, id: &str) -> &Mark {
        static EMPTY: Mark = Mark {
            title: None,
            pinned: false,
            archived: false,
            restored: false,
            handled: Vec::new(),
        };
        self.entries.get(id).unwrap_or(&EMPTY)
    }

    pub fn apply(&mut self, id: &str, change: Change) -> io::Result<()> {
        validate_id(id)?;
        self.update(|entries| {
            let item = entries.entry(id.to_owned()).or_default();
            match change {
                Change::Pin(on) => item.pinned = on,
                Change::Archive(on) => {
                    item.archived = on;
                    item.restored = !on;
                }
                Change::Rename(raw) => {
                    let title = raw.split_whitespace().collect::<Vec<_>>().join(" ");
                    if !valid_title(&title) {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "Invalid conversation title.",
                        ));
                    }
                    item.title = (!title.is_empty()).then_some(title);
                }
                Change::Handled(ids) => {
                    for qid in ids {
                        validate_id(&qid)?;
                        if !item.handled.contains(&qid) {
                            item.handled.push(qid);
                        }
                    }
                    let excess = item.handled.len().saturating_sub(MAX_HANDLED);
                    item.handled.drain(..excess);
                }
            }
            // Even an explicit reset is a decision. Keep the empty entry so
            // a later refresh cannot resurrect marks from a continuation.
            Ok(true)
        })
    }

    /// Copy once from the paired library's direct continuation link. Future
    /// edits to the project thread and the original chat remain independent.
    pub fn inherit_all<'a>(
        &mut self,
        links: impl Iterator<Item = (&'a str, &'a str)>,
    ) -> io::Result<()> {
        let pending = links
            .filter(|&(id, _)| !self.entries.contains_key(id))
            .collect::<Vec<_>>();
        if pending.is_empty() {
            return Ok(());
        }
        // A refresh can discover many continuations. Merge all changes against
        // the latest file under a single lock, with one atomic publication.
        self.update(|entries| {
            let mut changed = false;
            for (id, source) in pending {
                validate_id(id)?;
                // An unmarked source also has a value at first discovery.
                // Record it once so later edits to the source stay local.
                let mark = entries.get(source).cloned().unwrap_or_default();
                if let std::collections::btree_map::Entry::Vacant(slot) =
                    entries.entry(id.to_owned())
                {
                    slot.insert(Mark {
                        restored: false,
                        handled: Vec::new(),
                        ..mark
                    });
                    changed = true;
                }
            }
            Ok(changed)
        })
    }

    fn update(&mut self, change: impl FnOnce(&mut Entries) -> io::Result<bool>) -> io::Result<()> {
        let path = self.path.as_deref().ok_or_else(unavailable)?;
        let mut dir = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            dir.mode(0o700);
        }
        dir.recursive(true)
            .create(path.parent().ok_or_else(unavailable)?)?;
        // Lock a stable sibling because replacing the JSON changes its inode.
        // Re-read under this lock so stale windows only change their own field.
        let lock = private_file(&path.with_extension("lock"), false)?;
        lock.lock()?;
        let mut latest = read(path)?;
        if change(&mut latest)? {
            write(path, &latest)?;
        }
        self.entries = latest;
        Ok(())
    }
}

fn unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Conversation preferences unavailable.",
    )
}

fn validate_id(id: &str) -> io::Result<()> {
    if id.is_empty()
        || id.len() > 120
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    {
        return Err(unavailable());
    }
    Ok(())
}

fn valid_title(title: &str) -> bool {
    title.chars().count() <= MAX_TITLE && !title.chars().any(char::is_control)
}

fn read(path: &Path) -> io::Result<Entries> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Entries::new()),
        Ok(meta) if meta.is_file() => {}
        _ => return Err(unavailable()),
    }
    let entries: Entries = serde_json::from_slice(&fs::read(path)?)?;
    for (id, mark) in &entries {
        validate_id(id)?;
        if mark.title.as_deref().is_some_and(|s| !valid_title(s)) {
            return Err(unavailable());
        }
        mark.handled.iter().try_for_each(|qid| validate_id(qid))?;
    }
    Ok(entries)
}

fn private_file(path: &Path, new: bool) -> io::Result<File> {
    if !new && path.symlink_metadata().is_ok_and(|meta| !meta.is_file()) {
        return Err(unavailable());
    }
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .read(true)
        .write(true)
        .truncate(false)
        .create(true)
        .create_new(new)
        .open(path)
}

fn write(path: &Path, entries: &Entries) -> io::Result<()> {
    let bytes = serde_json::to_vec(entries)?;
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let mut file = private_file(&temp, true)?;
    let written = file.write_all(&bytes).and_then(|_| file.sync_all());
    drop(file);
    let result = written.and_then(|_| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use kepik_types::search::Query;

    #[test]
    fn overrides_survive_restart_and_reset_without_storing_previews() {
        let home = tempfile::tempdir().unwrap();
        let prefs = home.path().join("config/desktop.json");
        let open = || Marks::load(Some(prefs.clone())).unwrap();
        let mut marks = open();
        assert!(!prefs.parent().unwrap().exists());
        marks.apply("s_chat", Change::Pin(true)).unwrap();
        marks
            .apply("s_chat", Change::Rename("  L’étude\n   du cœur ".into()))
            .unwrap();
        marks.apply("s_chat", Change::Archive(true)).unwrap();
        let mut marks = open();
        let mark = marks.get("s_chat");
        assert!(mark.pinned && mark.archived);
        assert!(Query::new("\"du coeur\" etude").matches(mark.title.as_deref().unwrap()));
        assert!(!prefs.exists());
        let path = marks.path.as_deref().unwrap();
        let stored: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(
            stored,
            serde_json::json!({"s_chat":{
                "title":"L’étude du cœur","pinned":true,"archived":true
            }})
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
        }
        marks.apply("s_chat", Change::Pin(false)).unwrap();
        marks.apply("s_chat", Change::Archive(false)).unwrap();
        marks.apply("s_chat", Change::Rename("   ".into())).unwrap();
        let fresh = open();
        let mark = fresh.get("s_chat");
        assert!(!mark.pinned && !mark.archived && mark.title.is_none() && mark.restored);
    }

    #[test]
    fn handled_follow_ups_are_bounded_and_belong_to_one_chat() {
        let home = tempfile::tempdir().unwrap();
        let open = || Marks::load(Some(home.path().join("desktop.json"))).unwrap();
        let mut marks = open();
        let ids = |range: std::ops::Range<usize>| range.map(|n| format!("q_{n}")).collect();
        marks.apply("chat", Change::Pin(true)).unwrap();
        marks
            .apply("chat", Change::Handled(ids(0..MAX_HANDLED)))
            .unwrap();
        marks.apply("chat", Change::Handled(ids(5..9))).unwrap();
        assert_eq!(open().get("chat").handled, ids(0..MAX_HANDLED));
        marks
            .apply("chat", Change::Handled(ids(MAX_HANDLED..MAX_HANDLED + 3)))
            .unwrap();
        assert_eq!(open().get("chat").handled, ids(3..MAX_HANDLED + 3));
        assert!(marks
            .apply("chat", Change::Handled(vec!["../outside".into()]))
            .is_err());
        marks
            .inherit_all([("project", "chat")].into_iter())
            .unwrap();
        let project = open().get("project").clone();
        assert!(project.pinned && project.handled.is_empty());
    }

    #[test]
    fn stale_windows_merge_fields_and_inheritance_never_replaces_edits() {
        let home = tempfile::tempdir().unwrap();
        let open = || Marks::load(Some(home.path().join("desktop.json"))).unwrap();
        let mut first = open();
        let mut second = open();
        first.apply("chat", Change::Pin(true)).unwrap();
        second
            .apply("chat", Change::Rename("Résumé".into()))
            .unwrap();
        first.reload().unwrap();
        assert_eq!(first.get("chat"), second.get("chat"));
        assert!(first.get("chat").pinned);
        first
            .inherit_all([("project", "chat")].into_iter())
            .unwrap();
        assert_eq!(first.get("chat"), first.get("project"));
        first.apply("project", Change::Pin(false)).unwrap();
        first
            .apply("project", Change::Rename(String::new()))
            .unwrap();
        second
            .inherit_all([("project", "chat")].into_iter())
            .unwrap();
        assert_eq!(open().get("project"), &Mark::default());
        assert_eq!(open().get("chat").title.as_deref(), Some("Résumé"));
    }

    #[test]
    fn unmarked_continuation_stays_independent_of_later_source_edits() {
        let home = tempfile::tempdir().unwrap();
        let open = || Marks::load(Some(home.path().join("desktop.json"))).unwrap();
        let mut stale = open();
        let mut first = open();
        first
            .inherit_all([("project", "chat")].into_iter())
            .unwrap();

        let mut other = open();
        other.apply("chat", Change::Pin(true)).unwrap();
        other
            .apply("chat", Change::Rename("Original".into()))
            .unwrap();
        other.apply("chat", Change::Archive(true)).unwrap();

        // A stale window sees both the existing continuation and a new one.
        // Only the latter should inherit the latest marks from disk.
        stale
            .inherit_all([("project", "chat"), ("later", "chat")].into_iter())
            .unwrap();
        let mut reopened = open();
        reopened
            .inherit_all([("project", "chat")].into_iter())
            .unwrap();
        assert_eq!(reopened.get("project"), &Mark::default());
        assert_eq!(reopened.get("later"), other.get("chat"));
        assert_eq!(reopened.get("chat"), other.get("chat"));
    }

    #[test]
    fn simultaneous_windows_keep_every_edit() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("desktop.json");
        let barrier = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for id in ["one", "two", "three", "four"] {
                let mut marks = Marks::load(Some(path.clone())).unwrap();
                let ready = &barrier;
                scope.spawn(move || {
                    ready.wait();
                    marks.apply(id, Change::Pin(true)).unwrap();
                });
            }
        });
        let latest = Marks::load(Some(path)).unwrap();
        assert_eq!(latest.entries.len(), 4);
        assert!(latest.entries.values().all(|m| m.pinned));
    }

    #[test]
    fn failed_updates_keep_original_memory_and_file() {
        let home = tempfile::tempdir().unwrap();
        let mut marks = Marks::load(Some(home.path().join("desktop.json"))).unwrap();
        marks.apply("chat", Change::Pin(true)).unwrap();
        let path = marks.path.clone().unwrap();
        let stored = fs::read(&path).unwrap();
        assert!(marks
            .apply("chat", Change::Rename("x".repeat(MAX_TITLE + 1)))
            .is_err());
        assert!(marks.apply("../outside", Change::Pin(true)).is_err());
        assert_eq!(fs::read(&path).unwrap(), stored);
        fs::write(&path, b"broken JSON").unwrap();
        assert!(marks.reload().is_err());
        assert!(marks.apply("chat", Change::Pin(false)).is_err());
        assert!(marks.get("chat").pinned);
        assert_eq!(fs::read(path).unwrap(), b"broken JSON");
    }

    #[cfg(unix)]
    #[test]
    fn refuses_redirected_settings_and_lock_files() {
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let mut marks = Marks::load(Some(home.path().join("desktop.json"))).unwrap();
        let path = marks.path.clone().unwrap();
        let outside = other.path().join("unrelated");
        symlink(&outside, path.with_extension("lock")).unwrap();
        assert!(marks.apply("chat", Change::Pin(true)).is_err());
        assert!(!outside.exists());
        assert!(!marks.get("chat").pinned);
        fs::write(&outside, b"{}").unwrap();
        symlink(&outside, &path).unwrap();
        assert!(marks.reload().is_err());
    }
}

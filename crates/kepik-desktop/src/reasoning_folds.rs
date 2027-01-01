//! Device-only record of which reasoning blocks a person folded or unfolded.
//! It holds session IDs, request IDs and one flag. Never any reasoning text.

use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const MAX_SESSIONS: usize = 200;
const MAX_CHOICES: usize = 200;
const MAX_ID: usize = 160;
const MAX_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Session {
    id: String,
    // Oldest choice first.
    choices: Vec<(String, bool)>,
}

/// The session edited last is at the end.
#[derive(Default)]
pub(crate) struct Folds {
    path: Option<PathBuf>,
    sessions: Vec<Session>,
}

impl Folds {
    pub fn load(preferences: Option<PathBuf>) -> Self {
        let path = preferences
            .filter(|p| p.is_absolute())
            .map(|p| p.with_file_name("desktop-reasoning.json"));
        let sessions = path
            .as_deref()
            .and_then(|p| read(p).ok())
            .unwrap_or_default();
        Self { path, sessions }
    }

    pub fn choices(&self, session: &str) -> &[(String, bool)] {
        self.sessions
            .iter()
            .find(|s| s.id == session)
            .map_or(&[], |s| &s.choices)
    }

    pub fn remember(&mut self, session: &str, request: &str, open: bool) -> io::Result<()> {
        if !valid(session) || !valid(request) {
            return Err(unavailable());
        }
        insert(&mut self.sessions, session, request, open);
        let Some(path) = self.path.as_deref() else {
            return Ok(());
        };
        let mut dir = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            dir.mode(0o700);
        }
        dir.recursive(true)
            .create(path.parent().ok_or_else(unavailable)?)?;
        // Read again under the lock, so another window keeps its choices.
        let lock = private_file(&path.with_extension("lock"), false)?;
        lock.lock()?;
        let mut latest = match read(path) {
            Ok(sessions) => sessions,
            // Set a damaged file aside. A link or a folder is refused.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
                ) && path.symlink_metadata().is_ok_and(|meta| meta.is_file()) =>
            {
                fs::rename(path, path.with_extension("bad"))?;
                self.sessions.clone()
            }
            Err(error) => return Err(error),
        };
        insert(&mut latest, session, request, open);
        write(path, &latest)?;
        self.sessions = latest;
        Ok(())
    }
}

fn insert(sessions: &mut Vec<Session>, session: &str, request: &str, open: bool) {
    let mut entry = match sessions.iter().position(|s| s.id == session) {
        Some(i) => sessions.remove(i),
        None => Session {
            id: session.to_owned(),
            choices: Vec::new(),
        },
    };
    entry.choices.retain(|(id, _)| id != request);
    entry.choices.push((request.to_owned(), open));
    let excess = entry.choices.len().saturating_sub(MAX_CHOICES);
    entry.choices.drain(..excess);
    sessions.push(entry);
    let excess = sessions.len().saturating_sub(MAX_SESSIONS);
    sessions.drain(..excess);
}

fn valid(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID && !id.chars().any(char::is_control)
}

fn unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Reasoning preferences unavailable.",
    )
}

fn read(path: &Path) -> io::Result<Vec<Session>> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Ok(meta) if meta.is_file() && meta.len() <= MAX_BYTES => {}
        _ => return Err(unavailable()),
    }
    let sessions: Vec<Session> = serde_json::from_slice(&fs::read(path)?)?;
    let bounded = sessions.len() <= MAX_SESSIONS
        && sessions.iter().all(|s| {
            valid(&s.id)
                && s.choices.len() <= MAX_CHOICES
                && s.choices.iter().all(|(id, _)| valid(id))
        });
    bounded.then_some(sessions).ok_or_else(unavailable)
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

fn write(path: &Path, sessions: &[Session]) -> io::Result<()> {
    let bytes = serde_json::to_vec(sessions)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(unavailable());
    }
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

    fn one(id: &str, open: bool) -> Vec<(String, bool)> {
        vec![(id.to_owned(), open)]
    }

    #[test]
    fn a_choice_survives_a_restart_and_the_file_holds_only_ids() {
        let home = tempfile::tempdir().unwrap();
        let prefs = home.path().join("config/desktop.json");
        let open = || Folds::load(Some(prefs.clone()));
        let mut folds = open();
        assert!(!prefs.parent().unwrap().exists(), "loading writes nothing");
        folds.remember("s_1", "req:1.a", true).unwrap();
        folds.remember("s_1", "req:1.a", false).unwrap();
        folds.remember("s_2", "req", true).unwrap();
        let again = open();
        assert_eq!(again.choices("s_1"), one("req:1.a", false));
        assert_eq!(again.choices("s_2"), one("req", true));
        assert!(again.choices("s_3").is_empty());
        let path = prefs.with_file_name("desktop-reasoning.json");
        let stored: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            stored,
            serde_json::json!([
                {"id":"s_1","choices":[["req:1.a",false]]},
                {"id":"s_2","choices":[["req",true]]}
            ])
        );
        assert!(!prefs.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
        }
    }

    #[test]
    fn the_oldest_choices_and_sessions_are_dropped_first() {
        let mut folds = Folds::default();
        for n in 0..MAX_CHOICES + 3 {
            folds.remember("s", &format!("r{n}"), true).unwrap();
        }
        assert_eq!(folds.choices("s").len(), MAX_CHOICES);
        assert_eq!(folds.choices("s")[0].0, "r3");
        for n in 0..MAX_SESSIONS - 1 {
            folds.remember(&format!("other{n}"), "r", true).unwrap();
        }
        // Editing a session again makes it recent.
        folds.remember("s", "last", false).unwrap();
        folds.remember("one more", "r", true).unwrap();
        assert_eq!(folds.sessions.len(), MAX_SESSIONS);
        assert!(!folds.choices("s").is_empty());
        assert!(folds.choices("other0").is_empty());
    }

    #[test]
    fn escaped_request_ids_cannot_make_a_saved_file_unreadable() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("desktop-reasoning.json");
        fs::write(&path, b"[]").unwrap();
        let sessions = vec![
            Session {
                id: "s".into(),
                choices: vec![("\\".repeat(MAX_ID), true); MAX_CHOICES],
            };
            MAX_SESSIONS
        ];
        assert!(write(&path, &sessions).is_err());
        assert_eq!(fs::read(path).unwrap(), b"[]");
    }

    #[test]
    fn two_windows_keep_both_choices() {
        let home = tempfile::tempdir().unwrap();
        let open = || Folds::load(Some(home.path().join("desktop.json")));
        let (mut first, mut second) = (open(), open());
        first.remember("a", "r", true).unwrap();
        second.remember("b", "r", false).unwrap();
        let latest = open();
        assert_eq!(latest.choices("a"), one("r", true));
        assert_eq!(latest.choices("b"), one("r", false));
    }

    #[test]
    fn a_broken_file_is_set_aside_and_choices_are_remembered_again() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("desktop-reasoning.json");
        let open = || Folds::load(Some(home.path().join("desktop.json")));
        let too_many = serde_json::to_vec(&vec![("s", [0; 0]); MAX_SESSIONS + 1]).unwrap();
        for broken in [&b"broken"[..], b"[{\"id\":", b"", &too_many] {
            fs::write(&path, broken).unwrap();
            open().remember("s", "r", true).unwrap();
            assert_eq!(open().choices("s"), one("r", true));
            assert_eq!(fs::read(path.with_extension("bad")).unwrap(), broken);
        }
        let mut folds = open();
        assert!(folds.remember("s", "bad\nid", true).is_err());
        assert!(folds.remember("", "r", true).is_err());
        assert_eq!(folds.choices("s"), one("r", true));
    }

    #[cfg(unix)]
    #[test]
    fn a_redirected_file_or_lock_is_refused() {
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let outside = other.path().join("unrelated");
        let path = home.path().join("desktop-reasoning.json");
        let mut folds = Folds::load(Some(home.path().join("desktop.json")));
        symlink(&outside, path.with_extension("lock")).unwrap();
        assert!(folds.remember("s", "r", true).is_err());
        assert!(!outside.exists());
        fs::remove_file(path.with_extension("lock")).unwrap();
        fs::write(&outside, b"[]").unwrap();
        symlink(&outside, &path).unwrap();
        assert!(folds.remember("s", "r", true).is_err());
        assert_eq!(fs::read(&outside).unwrap(), b"[]");
    }
}

//! Merge paired metadata, the current server query and device-only edits.
//! Paths here are display and filtering data, never project permissions.

use super::marks::Marks;
use chrono::{DateTime, Local, NaiveDate};
use kepik_types::search::{Query, Text};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use unicode_segmentation::UnicodeSegmentation;

mod distinguish;
#[cfg(test)]
mod tests;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Filter {
    pub query: String,
    pub scope: Scope,
    pub archived: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Scope {
    #[default]
    All,
    Chats,
    Project(PathBuf),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Group {
    Drafts,
    Pinned,
    Today,
    Yesterday,
    Week,
    Month,
    #[default]
    Older,
    Archived,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Self::Drafts => "Drafts",
            Self::Pinned => "Pinned",
            Self::Today => "Today",
            Self::Yesterday => "Yesterday",
            Self::Week => "Previous 7 days",
            Self::Month => "Previous 30 days",
            Self::Older => "Older",
            Self::Archived => "Archived",
        }
    }

    fn for_date(today: NaiveDate, timestamp: i64) -> Self {
        let Some(date) = DateTime::from_timestamp_millis(timestamp) else {
            return Self::Older;
        };
        // Compare local calendar dates, including across daylight saving changes.
        match (today - date.with_timezone(&Local).date_naive()).num_days() {
            ..=0 => Self::Today,
            1 => Self::Yesterday,
            2..=7 => Self::Week,
            8..=30 => Self::Month,
            _ => Self::Older,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Row {
    pub id: String,
    pub title: String,
    pub cwd: Option<PathBuf>,
    // Display metadata only. Authorization continues to use the actual path.
    pub managed: bool,
    pub project_hint: Option<String>,
    pub time_hint: Option<String>,
    pub updated_at_ms: i64,
    pub snippet: Option<String>,
    pub turn_id: Option<String>,
    pub match_role: Option<String>,
    pub match_journal_n: Option<u64>,
    pub branched: bool,
    pub has_subagents: bool,
    pub running: bool,
    pub continued_from: Option<String>,
    pub original: bool,
    pub pinned: bool,
    pub archived: bool,
    pub draft: bool,
    pub group: Group,
}

struct Entry {
    row: Row,
    title: Text,
    original_revision: Option<i64>,
}

impl Entry {
    fn parse(value: &Value) -> Option<Self> {
        let id = value["session_id"].as_str()?;
        if id.is_empty() || id.starts_with('@') {
            return None;
        }
        let cwd = match value.get("cwd")? {
            Value::Null => None,
            Value::String(s) if !s.is_empty() => Some(PathBuf::from(s)),
            _ => return None,
        };
        let field = |key: &str| {
            value[key]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let title = field("title").unwrap_or_default();
        Some(Self {
            title: Text::new(&title),
            original_revision: value["original_updated_at_ms"]
                .as_i64()
                .filter(|_| value["original_unchanged"] == true),
            row: Row {
                id: id.into(),
                cwd,
                title,
                updated_at_ms: value["updated_at_ms"].as_i64().unwrap_or_default(),
                snippet: field("snippet"),
                turn_id: field("turn_id"),
                match_role: field("match_role"),
                match_journal_n: match &value["match_journal_n"] {
                    Value::Null => None,
                    n => Some(n.as_u64()?),
                },
                continued_from: field("continued_from"),
                branched: value["branched"] == true,
                has_subagents: value["has_subagents"] == true,
                running: value["running"].as_bool().unwrap_or(false),
                ..Row::default()
            },
        })
    }
}

struct Draft {
    cwd: Option<PathBuf>,
    text: Text,
}

#[derive(Default)]
pub(crate) struct Index {
    saved: BTreeMap<String, Entry>,
    query: String,
    hits: BTreeMap<String, Entry>,
    drafts: BTreeMap<String, Draft>,
    projects: Vec<PathBuf>,
    hints: HashMap<String, String>,
}

impl Index {
    /// A search page never evicts the ordinary list or permanently changes its
    /// snippet. Each page contains the complete paired library result object.
    pub fn merge(&mut self, page: &Value, query: &str, append: bool) {
        let Some(rows) = page["sessions"].as_array() else {
            return;
        };
        let query = query.trim();
        let target = if query.is_empty() {
            &mut self.saved
        } else {
            if self.query != query {
                self.hits.clear();
                self.query = query.to_owned();
            }
            &mut self.hits
        };
        if !append {
            target.clear();
        }
        for item in rows.iter().filter_map(Entry::parse) {
            if target
                .get(&item.row.id)
                .is_none_or(|prev| prev.row.updated_at_ms <= item.row.updated_at_ms)
            {
                target.insert(item.row.id.clone(), item);
            }
        }
        if query.is_empty() && !append {
            // Metadata refresh is published atomically. An obsolete search
            // excerpt must not resurrect a removed or edited conversation.
            self.hits.retain(|id, hit| {
                self.saved.get(id).is_some_and(|item| {
                    item.row.updated_at_ms == hit.row.updated_at_ms && item.row.cwd == hit.row.cwd
                })
            });
        }
        self.rebuild_projects();
    }

    /// Only reuse saved metadata. A draft or a search excerpt is private
    /// to its own view and must not become the conversation's title.
    pub(super) fn running_metadata(&self, id: &str, cwd: &Option<PathBuf>) -> Option<Value> {
        let mut item = json!({"session_id":id, "cwd":cwd, "running":true});
        if let Some(entry) = self.saved.get(id) {
            let row = &entry.row;
            if &row.cwd != cwd {
                return None;
            }
            item["title"] = json!(row.title);
            item["updated_at_ms"] = json!(row.updated_at_ms);
            item["continued_from"] = json!(row.continued_from);
            item["branched"] = json!(row.branched);
            item["has_subagents"] = json!(row.has_subagents);
        }
        Some(item)
    }

    pub fn clear_hits(&mut self) {
        self.query.clear();
        if !self.hits.is_empty() {
            self.hits.clear();
            self.rebuild_projects();
        }
    }

    pub fn set_running(&mut self, id: &str, running: bool) {
        if let Some(entry) = self.saved.get_mut(id) {
            entry.row.running = running;
        }
        if let Some(entry) = self.hits.get_mut(id) {
            entry.row.running = running;
        }
    }

    pub fn clear_running(&mut self) {
        for entry in self.saved.values_mut().chain(self.hits.values_mut()) {
            entry.row.running = false;
        }
    }

    /// Keep unsent text in this window only. A draft can precede its session's
    /// first accepted prompt and thus have no corresponding library entry.
    pub fn set_drafts(
        &mut self,
        drafts: &BTreeMap<String, String>,
        scopes: &BTreeMap<String, Option<PathBuf>>,
    ) {
        self.drafts = drafts
            .iter()
            .filter_map(|(id, raw)| {
                if raw.trim().is_empty() {
                    return None;
                }
                let cwd = scopes.get(id).cloned().unwrap_or_else(|| {
                    self.saved
                        .get(id)
                        .and_then(|e| e.row.cwd.clone())
                        .or_else(|| {
                            id.strip_prefix('@')
                                .filter(|s| !s.is_empty())
                                .map(PathBuf::from)
                        })
                });
                Some((
                    id.clone(),
                    Draft {
                        cwd,
                        text: Text::new(raw),
                    },
                ))
            })
            .collect();
        self.rebuild_projects();
    }

    fn rebuild_projects(&mut self) {
        let mut projects = BTreeMap::new();
        for path in self
            .saved
            .values()
            .chain(self.hits.values())
            .filter_map(|e| e.row.cwd.as_ref())
            .chain(self.drafts.values().filter_map(|d| d.cwd.as_ref()))
            .filter(|p| !crate::spaces::managed(p))
        {
            projects
                .entry(project_key(path))
                .or_insert_with(|| path.clone());
        }
        self.projects = projects.into_values().collect();
        self.hints = project_hints(&self.projects);
    }

    pub fn projects(&self) -> &[PathBuf] {
        &self.projects
    }

    pub fn project_hint(&self, path: &Path) -> Option<&str> {
        if self.hints.is_empty() {
            return None;
        }
        self.hints.get(&project_key(path)).map(String::as_str)
    }

    pub fn rows(&self, marks: &Marks, filter: &Filter) -> Vec<Row> {
        let query = Query::new(filter.query.trim());
        let empty = BTreeMap::new();
        let hits = if !query.is_empty() && self.query == filter.query.trim() {
            &self.hits
        } else {
            &empty
        };
        let project = match &filter.scope {
            Scope::Project(path) => Some(project_key(path)),
            _ => None,
        };
        let today = Local::now().date_naive();
        let originals = self.originals(marks, hits);
        let ids = self
            .saved
            .keys()
            .chain(hits.keys().filter(|id| !self.saved.contains_key(*id)))
            .chain(
                self.drafts
                    .keys()
                    .filter(|id| !self.saved.contains_key(*id) && !hits.contains_key(*id)),
            );
        let mut rows = Vec::new();
        for id in ids {
            let saved = self.saved.get(id);
            // Generation and request ID fence late replies. Rewinding a turn
            // can make a newer journal end at an older timestamp. The current
            // search is authoritative within the same project boundary.
            let hit = hits
                .get(id)
                .filter(|h| saved.is_none_or(|s| h.row.cwd == s.row.cwd));
            let entry = hit.or(saved);
            let draft = self.drafts.get(id);
            let mark = marks.get(id);
            if filter.archived {
                if !mark.archived {
                    continue;
                }
            } else if query.is_empty()
                && draft.is_none()
                && (mark.archived
                    || (filter.scope == Scope::All && originals.get(id.as_str()) == Some(&true)))
            {
                continue;
            }

            let cwd = match entry {
                Some(e) => e.row.cwd.as_ref(),
                None => draft.and_then(|d| d.cwd.as_ref()),
            };
            if (filter.scope == Scope::Chats && cwd.is_some_and(|p| !crate::spaces::managed(p)))
                || project
                    .as_ref()
                    .is_some_and(|key| cwd.is_none_or(|p| project_key(p) != *key))
            {
                continue;
            }

            let draft_match = draft.and_then(|d| d.text.find(&query));
            if !query.is_empty() && hit.is_none() && draft_match.is_none() {
                let title_match = match mark.title.as_deref() {
                    Some(title) => query.matches(title),
                    None => entry.is_some_and(|e| e.title.matches(&query)),
                };
                if !title_match {
                    continue;
                }
            }
            let mut row = entry.map(|e| e.row.clone()).unwrap_or_else(|| Row {
                id: id.clone(),
                cwd: cwd.cloned(),
                ..Row::default()
            });
            if let Some(title) = mark.title.as_ref() {
                row.title.clone_from(title);
            }
            row.managed = cwd.is_some_and(|p| crate::spaces::managed(p));
            row.project_hint = cwd
                .and_then(|path| self.project_hint(path))
                .map(str::to_owned);
            if let Some(d) = draft {
                row.draft = true;
                if row.title.is_empty() {
                    row.title = d.text.as_str().graphemes(true).take(96).collect();
                }
                if let Some(offset) = draft_match.filter(|_| hit.is_none()) {
                    let text = d.text.as_str();
                    let start = text[..offset]
                        .grapheme_indices(true)
                        .rev()
                        .nth(30)
                        .map_or(0, |(i, _)| i);
                    let preview: String = text[start..].graphemes(true).take(150).collect();
                    row.snippet = (preview != row.title).then_some(preview);
                }
            }
            row.original = originals.contains_key(id.as_str());
            row.pinned = mark.pinned;
            row.archived = mark.archived;
            row.group = if row.draft && !filter.archived {
                Group::Drafts
            } else if row.archived {
                Group::Archived
            } else if row.pinned {
                Group::Pinned
            } else {
                Group::for_date(today, row.updated_at_ms)
            };
            rows.push(row);
        }
        rows.sort_unstable_by(|a, b| {
            a.group
                .cmp(&b.group)
                .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
                .then_with(|| a.id.cmp(&b.id))
        });
        distinguish::mark(&mut rows, today);
        rows
    }

    // Only the paired daemon can verify the full copied dialogue. Recheck
    // the source revision here because the two rows can arrive on different
    // pages. When proof is missing, keep both conversations visible.
    fn originals<'a>(
        &'a self,
        marks: &Marks,
        hits: &'a BTreeMap<String, Entry>,
    ) -> HashMap<&'a str, bool> {
        let mut originals = HashMap::new();
        for child in self.saved.values().chain(hits.values()) {
            let Some(id) = child.row.continued_from.as_deref() else {
                continue;
            };
            let source = marks.get(id);
            let copy = marks.get(&child.row.id);
            let duplicate = child.row.cwd.is_some()
                && !source.restored
                && !source.archived
                && !copy.restored
                && !copy.archived
                && source.pinned == copy.pinned
                && source.title == copy.title
                && self.saved.get(id).is_some_and(|original| {
                    original.row.cwd.is_none()
                        && original.row.updated_at_ms > 0
                        && Some(original.row.updated_at_ms) == child.original_revision
                });
            *originals.entry(id).or_default() |= duplicate;
        }
        originals
    }
}

// Most folders need just a basename. Among collisions choose the shortest
// distinguishing suffix. Sorting by reversed components means that only the
// two adjacent paths can share the longest suffix, even in a large library.
fn project_hints(projects: &[PathBuf]) -> HashMap<String, String> {
    let paths = projects
        .iter()
        .map(|p| (project_key(p), p))
        .collect::<Vec<_>>();
    let mut reversed = paths
        .iter()
        .map(|(key, path)| {
            let parts = key
                .rsplit(['/', '\\'])
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>();
            (parts, key, path)
        })
        .collect::<Vec<_>>();
    reversed.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut labels = HashMap::new();
    for (i, (parts, key, path)) in reversed.iter().enumerate() {
        let shared = |other: usize| {
            reversed.get(other).map_or(0, |(adjacent, _, _)| {
                parts
                    .iter()
                    .zip(adjacent)
                    .take_while(|(a, b)| a == b)
                    .count()
            })
        };
        let common = shared(i.wrapping_sub(1)).max(shared(i + 1));
        if common == 0 {
            continue;
        }
        let raw = path.to_string_lossy();
        let mut suffix = raw
            .rsplit(['/', '\\'])
            .filter(|p| !p.is_empty())
            .take(common + 1)
            .collect::<Vec<_>>();
        suffix.reverse();
        let label = if suffix.len() <= common {
            raw.into_owned()
        } else {
            suffix.join(" / ")
        };
        labels.insert((*key).clone(), label);
    }
    labels
}

// Use daemon-equivalent path matching without opening or resolving a folder.
fn project_key(path: &Path) -> String {
    let path = path.to_string_lossy();
    let raw = path.strip_prefix(r"\\?\").unwrap_or(&path);
    let mut key = if raw.starts_with(r"UNC\") || raw.starts_with(r"unc\") {
        format!(r"\\{}", &raw[4..])
    } else {
        raw.to_owned()
    };
    if key.starts_with(r"\\") || key.as_bytes().get(1) == Some(&b':') {
        key = key.replace('/', "\\").to_ascii_lowercase();
        while key.len() > 3 && key.ends_with('\\') {
            key.pop();
        }
    } else {
        while key.len() > 1 && key.ends_with('/') {
            key.pop();
        }
    }
    key
}

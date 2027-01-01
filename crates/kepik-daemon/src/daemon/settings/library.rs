//! The paired Desktop can browse conversations without attaching to them.
//! This is a read-only projection of completed messages, never authority to
//! open a project, start a turn, or supply context to a provider.

use super::*;
use kepik_core::journal::JournalEvent;
use kepik_core::storage::redaction::redact_text_serving;
use kepik_types::search::{Query as Search, Text};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::SystemTime;

const MAX_CACHE_BYTES: usize = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 16_384;
const MAX_SNIPPET: usize = 320;
const MAX_SNAPSHOTS: usize = 4;
const MAX_MATCHES: usize = 65_536;

impl Daemon {
    pub(super) async fn library(&self, p: &Value) -> io::Result<Value> {
        let query = Query::parse(p)?;
        let home = self.config.kepik_home.clone();
        let cache = self.settings.library.clone();
        let running = self.running_session_ids();
        let activity = p["if_activity_snapshot"]
            .as_str()
            .filter(|s| s.len() == 32)
            .map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            let mut cache = cache
                .lock()
                .map_err(|_| invalid("Conversation library unavailable."))?;
            let metadata = query.offset == 0 && query.terms.is_empty();
            // A sidebar spinner only needs to know when a background actor
            // stops. An explicit refresh or a search always checks the files.
            if metadata
                && cache.activity.as_ref().is_some_and(|(id, actors, at)| {
                    activity.as_ref() == Some(id)
                        && actors == &running
                        && at.elapsed().as_secs() < 30
                })
            {
                return Ok(json!({"activity_unchanged":true}));
            }
            let page = cache.search_with_running(&home, query, &running)?;
            if metadata {
                cache.activity = page["snapshot"]
                    .as_str()
                    .filter(|_| !running.is_empty() && page["partial"] == false)
                    .map(|id| (id.to_owned(), running, Instant::now()));
            }
            Ok(page)
        })
        .await
        .map_err(|_| invalid("Conversation library unavailable."))?
    }
}

struct Query {
    terms: Search,
    offset: usize,
    limit: usize,
    snapshot: Option<String>,
}

impl Query {
    fn parse(p: &Value) -> io::Result<Self> {
        let raw = match &p["query"] {
            Value::Null => "",
            Value::String(s) if s.len() <= 512 => s,
            _ => return Err(invalid("Search must be at most 512 bytes.")),
        };
        let page = |field: &str, default| match &p[field] {
            Value::Null => Ok(default),
            n => n
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| invalid("Invalid conversation page.")),
        };
        Ok(Self {
            terms: Search::new(raw),
            offset: page("offset", 0)?,
            snapshot: p["snapshot"]
                .as_str()
                .filter(|s| s.len() == 32)
                .map(str::to_owned),
            limit: page("limit", 100)?.clamp(1, HISTORY_PAGE_LIMIT as usize),
        })
    }
}

// Other windows can append, edit, rewind or delete journals between requests.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    bytes: u64,
    modified: SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
    #[cfg(windows)]
    created: SystemTime,
}

impl Stamp {
    fn read(path: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let m = path.symlink_metadata()?;
        if !m.is_file() {
            return Err(invalid("Expected a regular conversation journal."));
        }
        Ok(Self {
            bytes: m.len(),
            modified: m.modified()?,
            #[cfg(unix)]
            identity: (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()),
            #[cfg(windows)]
            created: m.created()?,
        })
    }

    /// A running turn only appends. The text read before that growth is still
    /// in the file. A shorter or replaced file proves nothing about it.
    fn grew_from(&self, earlier: &Self) -> bool {
        #[cfg(unix)]
        let same = (self.identity.0, self.identity.1) == (earlier.identity.0, earlier.identity.1);
        #[cfg(windows)]
        let same = self.created == earlier.created;
        same && self.bytes >= earlier.bytes
    }
}

// Keep ordered IDs and revisions only. No raw messages or path permissions
// live in the paging cursor. Each paired daemon owns its own short-lived set.
struct Hit {
    id: String,
    stamp: Stamp,
    updated_at_ms: i64,
}

struct Snapshot {
    id: String,
    terms: Search,
    next: usize,
    hits: Vec<Hit>,
    partial: bool,
    created: Instant,
}

#[derive(Default)]
pub(super) struct Cache {
    activity: Option<(String, HashSet<String>, Instant)>,
    entries: HashMap<String, (Stamp, Option<Conversation>)>,
    snapshots: VecDeque<Snapshot>,
    #[cfg(test)]
    reads: usize,
    #[cfg(test)]
    scans: usize,
}

impl Cache {
    #[cfg(test)]
    fn search(&mut self, home: &Path, query: Query) -> io::Result<Value> {
        self.search_with_running(home, query, &HashSet::new())
    }

    fn search_with_running(
        &mut self,
        home: &Path,
        query: Query,
        running: &HashSet<String>,
    ) -> io::Result<Value> {
        self.snapshots
            .retain(|s| s.created.elapsed().as_secs() < 120);
        let snapshot = if query.offset == 0 {
            self.scan(home, query.terms)?
        } else {
            let Some(index) = self.snapshots.iter().position(|s| {
                Some(&s.id) == query.snapshot.as_ref()
                    && s.terms == query.terms
                    && s.next == query.offset
            }) else {
                return Ok(json!({"stale":true}));
            };
            self.snapshots.remove(index).expect("matched snapshot")
        };
        Ok(self.page_with_running(home, snapshot, query.limit, running))
    }

    #[cfg(test)]
    fn page(&mut self, home: &Path, snapshot: Snapshot, limit: usize) -> Value {
        self.page_with_running(home, snapshot, limit, &HashSet::new())
    }

    fn page_with_running(
        &mut self,
        home: &Path,
        mut snapshot: Snapshot,
        limit: usize,
        running: &HashSet<String>,
    ) -> Value {
        let total = snapshot.hits.len();
        let end = (snapshot.next + limit).min(total);
        let dir = home.join("sessions");
        let hits = &snapshot.hits[snapshot.next..end];
        let mut sessions = Vec::with_capacity(hits.len());
        let mut originals = Vec::new();
        for hit in hits {
            let fallback;
            // A long scan can outlive a rewind even on the first page, and a
            // running turn appends all the time. Read a changed journal again
            // instead of serving its old text or dropping the conversation.
            // Oversized documents can also match without being retained.
            let document = match self.entries.get(&hit.id) {
                Some((stamp, Some(c)))
                    if *stamp == hit.stamp && current(&dir, &hit.id, hit.stamp) =>
                {
                    c
                }
                _ => {
                    let Ok((_, Some(c))) = read_current(home, &dir, &hit.id) else {
                        return json!({"stale":true});
                    };
                    fallback = c;
                    &fallback
                }
            };
            let Some(mut row) = document.result(&snapshot.terms) else {
                return json!({"stale":true});
            };
            row.running = running.contains(&row.session_id);
            if let Some((stamp, Some(source))) = row
                .continued_from
                .as_deref()
                .and_then(|id| self.entries.get(id))
            {
                if document.keeps_prefix(source) {
                    originals.push((source.row.session_id.as_str(), *stamp));
                    row.original_unchanged = true;
                    row.original_updated_at_ms = Some(source.row.updated_at_ms);
                }
            }
            sessions.push(row);
        }
        // The originals can collapse a duplicate, so they must not have moved.
        if originals
            .into_iter()
            .any(|(id, stamp)| !current(&dir, id, stamp))
        {
            return json!({"stale":true});
        }
        let result = json!({
            "sessions":sessions, "total":total, "next_offset":(end < total).then_some(end),
            "snapshot":snapshot.id, "partial":snapshot.partial
        });
        if end < total {
            snapshot.next = end;
            if self.snapshots.len() == MAX_SNAPSHOTS {
                self.snapshots.pop_front();
            }
            self.snapshots.push_back(snapshot);
        }
        result
    }

    fn scan(&mut self, home: &Path, terms: Search) -> io::Result<Snapshot> {
        #[cfg(test)]
        {
            self.scans += 1;
        }
        let dir = home.join("sessions");
        let mut files = Vec::new();
        let mut partial = false;
        match dir.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Ok(m) if m.is_dir() => {
                for entry in dir.read_dir()? {
                    let Ok(entry) = entry else {
                        partial = true;
                        continue;
                    };
                    let Ok(id) = entry.file_name().into_string() else {
                        continue;
                    };
                    if id.len() > 120
                        || !id
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                    {
                        continue;
                    }
                    match entry.file_type() {
                        Ok(ty) if ty.is_dir() => {}
                        Ok(_) => continue,
                        Err(_) => {
                            partial = true;
                            continue;
                        }
                    }
                    match Stamp::read(&entry.path().join("events.jsonl")) {
                        Ok(stamp) => files.push((id, stamp)),
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                        Err(_) => partial = true,
                    }
                }
            }
            _ => return Err(invalid("Conversation library unavailable.")),
        }

        // Retain recent documents first. Overflow remains searchable.
        files.sort_unstable_by_key(|(_, stamp)| std::cmp::Reverse(stamp.modified));
        let mut old = std::mem::take(&mut self.entries);
        let mut remaining = MAX_CACHE_BYTES;
        let mut hits = Vec::new();
        for (id, stamp) in files {
            let (stamp, conversation) = match old.remove(&id) {
                Some((prev, item)) if prev == stamp => (stamp, item),
                _ => {
                    #[cfg(test)]
                    {
                        self.reads += 1;
                    }
                    let Ok(read) = read_current(home, &dir, &id) else {
                        partial = true;
                        continue;
                    };
                    read
                }
            };
            if let Some(c) = conversation.as_ref().filter(|c| {
                terms.is_empty() || c.messages.iter().rev().any(|m| m.text.matches(&terms))
            }) {
                hits.push(Hit {
                    id: id.clone(),
                    stamp,
                    updated_at_ms: c.row.updated_at_ms,
                });
            }
            let size = conversation.as_ref().map_or(0, Conversation::size);
            if size <= remaining && self.entries.len() < MAX_ENTRIES {
                remaining -= size;
                self.entries.insert(id, (stamp, conversation));
            }
        }
        hits.sort_unstable_by(|a, b| {
            b.updated_at_ms
                .cmp(&a.updated_at_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        if hits.len() > MAX_MATCHES {
            hits.truncate(MAX_MATCHES);
            hits.shrink_to_fit();
            partial = true;
        }
        Ok(Snapshot {
            id: uuid::Uuid::new_v4().simple().to_string(),
            terms,
            next: 0,
            hits,
            partial,
            created: Instant::now(),
        })
    }
}

/// The journal's revision, only through real directories.
fn revision(dir: &Path, id: &str) -> io::Result<Stamp> {
    let path = dir.join(id);
    if !dir.symlink_metadata()?.is_dir() || !path.symlink_metadata()?.is_dir() {
        return Err(invalid("Expected a regular conversation directory."));
    }
    Stamp::read(&path.join("events.jsonl"))
}

fn current(dir: &Path, id: &str, stamp: Stamp) -> bool {
    revision(dir, id).is_ok_and(|now| now == stamp)
}

/// Read one conversation while its turn may still be appending. The returned
/// revision predates the read, so any growth is picked up by the next scan.
/// An unfinished last row is ignored here and left for the writer to repair.
fn read_current(home: &Path, dir: &Path, id: &str) -> io::Result<(Stamp, Option<Conversation>)> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        let stamp = revision(dir, id)?;
        #[cfg(test)]
        tests::race();
        match Journal::open_existing(home, id) {
            Ok(journal) if revision(dir, id)?.grew_from(&stamp) => {
                return Ok((stamp, Conversation::read(id, journal)));
            }
            Err(e) if e.kind() != io::ErrorKind::WouldBlock => return Err(e),
            _ if attempt == 3 => return Err(invalid("The conversation is being replaced.")),
            _ => {}
        }
    }
}

#[derive(Clone, serde::Serialize)]
struct Row {
    session_id: String,
    title: String,
    model: String,
    recent_models: Vec<Value>,
    cwd: Option<String>,
    updated_at_ms: i64,
    branched: bool,
    continued_from: Option<String>,
    original_unchanged: bool,
    original_updated_at_ms: Option<i64>,
    has_subagents: bool,
    running: bool,
    snippet: Option<String>,
    turn_id: Option<String>,
    match_role: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    match_journal_n: Option<u64>,
}

struct Conversation {
    row: Row,
    messages: Vec<MessageText>,
    event_count: usize,
    continued_event_count: Option<usize>,
    closed: bool,
}

impl Conversation {
    fn read(id: &str, journal: Journal) -> Option<Self> {
        let meta = journal.meta();
        if subagent_thread::is_child(id, &meta) {
            return None;
        }
        let cwd = if journal.is_folderless().ok()? {
            None
        } else {
            let path = meta.get("cwd")?.as_str()?;
            if path.is_empty() || path.len() > 8192 {
                return None;
            }
            Some(path.to_owned())
        };
        let parent = meta.get("parent").and_then(Value::as_str);
        let continued_from = meta
            .get("continued_from")
            .and_then(Value::as_str)
            .filter(|s| Some(*s) == parent && s.len() <= 120)
            .map(str::to_owned);
        let continued_event_count = meta
            .get("continued_event_count")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok());
        let model = meta
            .get("model")
            .and_then(Value::as_str)
            .filter(|s| s.len() <= 512 && is_real_model_id(s))
            .map(redact_text_serving)
            .unwrap_or_default();
        let closed = !journal.turn_is_open();
        let events = journal.into_events();
        let mut messages = Vec::new();
        let mut title = None;
        let mut answer = None;
        let mut has_subagents = false;
        let mut recent_models = Vec::new();
        let mut provider = Some("");
        let mut selected = "";
        for e in &events {
            match e.kind() {
                Some("meta") => {
                    if let Some(c) = e.get("connection") {
                        provider = match c {
                            Value::Null => Some(""),
                            Value::String(id)
                                if custom::is_id(id)
                                    || presets::find(id).is_some()
                                    || matches!(
                                        id.as_str(),
                                        "chatgpt"
                                            | "openai"
                                            | "anthropic"
                                            | "google"
                                            | "openrouter"
                                            | "compatible"
                                    ) =>
                            {
                                Some(id.as_str())
                            }
                            _ => None,
                        };
                    }
                    if let Some(m) = e.get("model").and_then(Value::as_str) {
                        selected = m;
                    }
                }
                Some("turn_start") => {
                    answer = None;
                    let model = e.get("model").and_then(Value::as_str).unwrap_or(selected);
                    let Some(provider) = provider else { continue };
                    if model.len() <= 512 && is_real_model_id(model) {
                        recent_models.retain(|item: &Value| {
                            item["model"] != model || item["provider"] != provider
                        });
                        recent_models.push(json!({"model":redact_text_serving(model),"provider":provider,"at":(e.get("ts").and_then(Value::as_f64).unwrap_or_default()*1000.) as i64}));
                        if recent_models.len() > 12 {
                            recent_models.remove(0);
                        }
                    }
                }
                Some("user") => {
                    answer = None;
                    if let Some(text) = message_text(e) {
                        title.get_or_insert_with(|| {
                            text.lines()
                                .next()
                                .unwrap_or_default()
                                .chars()
                                .take(96)
                                .collect()
                        });
                        messages.push(MessageText::new(e, &text));
                    }
                }
                // A queued message can be withdrawn after the engine records
                // a steering boundary. Keep that answer as a candidate until
                // a delivered user message clears it or another reply replaces
                // it. Only a completed turn makes the candidate searchable.
                Some("assistant") => {
                    answer = (!["interrupted", "partial"]
                        .iter()
                        .any(|k| e.get(k) == Some(&Value::Bool(true)))
                        && e.get("tool_calls").is_none_or(|v| {
                            v.is_null() || v.as_array().is_some_and(Vec::is_empty)
                        }))
                    .then_some(e);
                }
                Some("turn_end") => {
                    if let Some(a) = answer.take().filter(|a| {
                        title.is_some()
                            && matches!(
                                e.get("reason").and_then(Value::as_str),
                                None | Some("done" | "blocked" | "unverified")
                            )
                            && a.get("turn_id")
                                .zip(e.get("turn_id"))
                                .is_none_or(|(a, b)| a == b)
                    }) {
                        if let Some(text) = message_text(a) {
                            messages.push(MessageText::new(a, &text));
                        }
                    }
                }
                Some("subagent_spawn") => {
                    has_subagents |= subagent_thread::child_id(e).is_some_and(|child| child != id);
                }
                _ => {}
            }
        }
        let ts = events
            .last()?
            .get("ts")
            .and_then(Value::as_f64)
            .unwrap_or_default();
        Some(Self {
            row: Row {
                session_id: id.to_owned(),
                title: title?,
                model,
                recent_models,
                cwd,
                updated_at_ms: (ts * 1000.) as i64,
                branched: parent.is_some(),
                continued_from,
                original_unchanged: false,
                original_updated_at_ms: None,
                has_subagents,
                running: false,
                snippet: None,
                turn_id: None,
                match_role: None,
                match_journal_n: None,
            },
            messages,
            event_count: events.len(),
            continued_event_count,
            closed,
        })
    }

    // A project may have advanced since continuation. Require the complete
    // original prefix, including turn identity. A changed event count also
    // catches a rewind to an earlier, otherwise matching prefix.
    fn keeps_prefix(&self, source: &Self) -> bool {
        self.row.cwd.is_some()
            && source.row.cwd.is_none()
            && source.closed
            && self.continued_event_count == Some(source.event_count)
            && self.messages.len() >= source.messages.len()
            && self
                .messages
                .iter()
                .zip(&source.messages)
                .all(|(a, b)| a.turn_id == b.turn_id && a.role == b.role && a.digest == b.digest)
    }

    fn size(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.row.title.capacity()
            + self.row.session_id.capacity()
            + self.row.model.capacity()
            + self.row.recent_models.capacity() * std::mem::size_of::<Value>()
            + self
                .row
                .recent_models
                .iter()
                .map(|m| 1024 + m["model"].as_str().map_or(0, str::len))
                .sum::<usize>()
            + self.row.cwd.as_ref().map_or(0, String::capacity)
            + self.messages.capacity() * std::mem::size_of::<MessageText>()
            + self
                .messages
                .iter()
                .map(|m| m.text.capacity_bytes() + m.turn_id.as_ref().map_or(0, String::capacity))
                .sum::<usize>()
    }

    fn result(&self, terms: &Search) -> Option<Row> {
        if terms.is_empty() {
            let last = self.messages.last()?;
            let mut row = self.row.clone();
            if row.title != last.text.as_str() {
                row.snippet = Some(last.snippet(0));
            }
            return Some(row);
        }
        let (message, offset) = self
            .messages
            .iter()
            .rev()
            .find_map(|m| m.text.find(terms).map(|offset| (m, offset)))?;
        let mut row = self.row.clone();
        row.snippet = Some(message.snippet(offset));
        row.turn_id.clone_from(&message.turn_id);
        row.match_role = Some(message.role);
        // A steering message and the original question share a turn and role.
        // Use the same durable position as attach, never a filtered row index.
        row.match_journal_n = message.journal_n;
        Some(row)
    }
}

fn message_text(event: &JournalEvent) -> Option<String> {
    let text = event.get("text")?.as_str()?.trim();
    (!text.is_empty()).then(|| redact_text_serving(text))
}

struct MessageText {
    text: Text,
    // Local comparison only. Never include a content fingerprint in a reply.
    digest: [u8; 32],
    role: &'static str,
    turn_id: Option<String>,
    journal_n: Option<u64>,
}

impl MessageText {
    fn new(event: &JournalEvent, text: &str) -> Self {
        Self {
            text: Text::new(text),
            digest: Sha256::digest(
                event
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .as_bytes(),
            )
            .into(),
            role: if event.kind() == Some("user") {
                "user"
            } else {
                "assistant"
            },
            journal_n: event.n(),
            turn_id: event
                .get("turn_id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty() && id.len() <= 256)
                .map(str::to_owned),
        }
    }

    fn snippet(&self, focus: usize) -> String {
        let text = self.text.as_str();
        if text.len() <= MAX_SNIPPET {
            return text.to_owned();
        }
        let window = MAX_SNIPPET - 2 * '…'.len_utf8();
        let mut start = focus.saturating_sub(80).min(text.len() - window);
        while !text.is_char_boundary(start) {
            start += 1;
        }
        let mut end = (start + window).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let mut out = String::new();
        if start > 0 {
            out.push('…');
        }
        out.push_str(text[start..end].trim());
        if end < text.len() {
            out.push('…');
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::paired;
    use super::*;
    use std::cell::RefCell;
    use std::fs;

    type Race = Option<Box<dyn FnMut()>>;
    thread_local! {
        /// Another writer's work between the revision check and the read.
        static RACE: RefCell<Race> = const { RefCell::new(None) };
    }

    pub(super) fn race() {
        RACE.with_borrow_mut(|race| {
            if let Some(run) = race {
                run();
            }
        });
    }

    fn start(home: &Path, id: &str, meta: Value) -> Journal {
        let mut j = Journal::new(home, id).unwrap();
        j.emit("meta", meta).unwrap();
        j
    }

    async fn search(d: &Daemon, query: &str) -> Value {
        d.settings_request(&json!({"control":"test-ui","op":"library","query":query}))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn recent_models_keep_the_route_per_actual_turn() {
        let home = tempfile::tempdir().unwrap();
        let route = "custom-0123456789abcdef0123456789abcdef";
        let mut j = start(
            home.path(),
            "recent",
            json!({"cwd":"/project","connection":route,"model":"demo"}),
        );
        j.emit("turn_start", json!({"turn_id":"t","model":"demo"}))
            .unwrap();
        j.emit("user", json!({"text":"test"})).unwrap();
        j.emit("turn_end", json!({"turn_id":"t","reason":"done"}))
            .unwrap();
        j.emit("meta", json!({"model":"unused","connection":"openai"}))
            .unwrap();
        let row = Conversation::read("recent", j).unwrap().row;
        assert_eq!(row.recent_models.len(), 1);
        assert_eq!(row.recent_models[0]["provider"], route);
        assert_eq!(row.recent_models[0]["model"], "demo");
    }

    #[tokio::test]
    async fn library_requires_pairing_and_never_grants_project_access() {
        let home = tempfile::tempdir().unwrap();
        let d = paired(home.path());
        let mut j = start(
            home.path(),
            "project",
            json!({
                "cwd":"/unmounted/project", "connection_identity":"hidden-binding"
            }),
        );
        j.emit("user", json!({"text":"First question\nSecond line"}))
            .unwrap();
        let mut p = json!({"op":"library"});
        assert!(d.settings_request(&p).await.is_err());
        p["control"] = json!("wrong");
        assert!(d.settings_request(&p).await.is_err());
        assert_eq!(d.settings.library.lock().unwrap().reads, 0);

        let result = search(&d, "").await;
        let row = &result["sessions"][0];
        assert_eq!(row["cwd"], "/unmounted/project");
        assert_eq!(row["title"], "First question");
        assert!(row["updated_at_ms"].as_i64().unwrap() > 0);
        assert!(!result.to_string().contains("hidden-binding"));
        assert!(d.sessions.read().unwrap().is_empty());
        assert!(d.session_actors.lock().unwrap().is_empty());
        assert!(!j.meta().contains_key("title"));
        assert_eq!(
            Journal::open_existing(home.path(), "project")
                .unwrap()
                .event_count(),
            2
        );

        let history = d
            .settings_request(&json!({
                "op":"history", "control":"test-ui", "cwd":"/other/project"
            }))
            .await
            .unwrap();
        assert_eq!(history["sessions"], json!([]));
    }

    #[tokio::test]
    async fn library_keeps_branches_and_excludes_children_and_unsent_text() {
        let home = tempfile::tempdir().unwrap();
        let mut d = paired(home.path());
        d.config.folderless = true;
        let chat = json!({"folderless":true,"cwd":null});
        let mut j = start(home.path(), "chat", chat.clone());
        j.emit("user", json!({"text":"Plan"})).unwrap();
        j.emit(
            "subagent_spawn",
            json!({"session_id":"chat-sub-turn-1","task":"hidden task"}),
        )
        .unwrap();
        let mut branch = start(
            home.path(),
            "branch",
            json!({
                "cwd":"/research", "parent":"chat", "continued_from":"chat"
            }),
        );
        branch.emit("user", json!({"text":"Plan"})).unwrap();
        branch.fork("fork", None).unwrap();
        for (id, meta) in [
            (
                "chat-sub-turn-1",
                json!({"cwd":"/research","parent":"chat"}),
            ),
            ("marked", json!({"cwd":"/research","subagent":true})),
            (
                "handle",
                json!({"cwd":"/research","subagent_handle":"sub_1"}),
            ),
            ("invalid", json!({"cwd":"/research","folderless":true})),
        ] {
            start(home.path(), id, meta)
                .emit("user", json!({"text":"hidden child"}))
                .unwrap();
        }
        start(home.path(), "draft", chat)
            .emit("queue", json!({"text":"hidden draft"}))
            .unwrap();

        let result = search(&d, "").await;
        assert_eq!(result["total"], 3);
        let rows = result["sessions"].as_array().unwrap();
        let row = |id: &str| rows.iter().find(|r| r["session_id"] == id).unwrap();
        assert!(row("chat")["cwd"].is_null());
        assert_eq!(row("chat")["has_subagents"], true);
        assert_eq!(row("branch")["continued_from"], "chat");
        assert_eq!(row("fork")["branched"], true);
        assert!(row("fork")["continued_from"].is_null());
        assert_eq!(search(&d, "hidden").await["total"], 0);
    }

    #[tokio::test]
    async fn library_compares_the_continued_prefix_without_disclosing_a_digest() {
        let home = tempfile::tempdir().unwrap();
        let d = paired(home.path());
        let turn = |j: &mut Journal, id: &str, answer: &str| {
            j.emit("user", json!({"turn_id":id,"text":"Question"}))
                .unwrap();
            j.emit("assistant", json!({"turn_id":id,"text":answer}))
                .unwrap();
            j.emit("turn_end", json!({"turn_id":id,"reason":"done"}))
                .unwrap();
        };
        let mut source = start(home.path(), "chat", json!({"folderless":true,"cwd":null}));
        turn(&mut source, "a", "One");
        let meta = json!({"cwd":"/fixture","parent":"chat","continued_from":"chat",
            "continued_event_count":source.event_count(),"model":"fixture-model"});
        let mut project = start(home.path(), "project", meta.clone());
        turn(&mut project, "a", "One");
        turn(&mut project, "b", "Two");
        let mut edited = start(home.path(), "edited", meta);
        turn(&mut edited, "a", "Edited");
        let page = search(&d, "").await;
        let row = |id: &str| {
            page["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["session_id"] == id)
                .unwrap()
        };
        assert_eq!(row("project")["original_unchanged"], true);
        assert_eq!(
            row("project")["original_updated_at_ms"],
            row("chat")["updated_at_ms"]
        );
        assert_eq!(row("project")["model"], "fixture-model");
        assert_eq!(row("edited")["original_unchanged"], false);
        assert!(!page.to_string().contains("digest"));
        turn(&mut source, "c", "Independent reply");
        let page = search(&d, "").await;
        assert!(page["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["original_unchanged"] == false));
    }

    #[tokio::test]
    async fn library_steering_keeps_the_final_answer_when_the_queue_item_is_withdrawn() {
        let home = tempfile::tempdir().unwrap();
        let d = paired(home.path());
        let mut j = start(home.path(), "chat", json!({"folderless":true,"cwd":null}));
        j.emit("turn_start", json!({"turn_id":"t"})).unwrap();
        j.emit("user", json!({"turn_id":"t","text":"Which drink?"}))
            .unwrap();
        j.emit("queue_added", json!({"qid":"q","text":"Withdrawn draft"}))
            .unwrap();
        let answer = j
            .emit(
                "assistant",
                json!({"turn_id":"t","text":"Coffee","steer_boundary":true}),
            )
            .unwrap();
        j.emit("queue_cancelled", json!({"qid":"q"})).unwrap();
        assert_eq!(search(&d, "coffee").await["total"], 0);
        j.emit("turn_end", json!({"turn_id":"t","reason":"done"}))
            .unwrap();
        let result = search(&d, "coffee").await;
        let hit = &result["sessions"][0];
        assert_eq!(hit["match_role"], "assistant");
        assert_eq!(hit["match_journal_n"], answer.n().unwrap());
        assert_eq!(search(&d, "").await["sessions"][0]["snippet"], "Coffee");
        assert_eq!(search(&d, "withdrawn").await["total"], 0);
    }

    #[tokio::test]
    async fn library_steering_excludes_superseded_interrupted_and_tool_responses() {
        let home = tempfile::tempdir().unwrap();
        let d = paired(home.path());
        let mut j = start(home.path(), "project", json!({"cwd":"/fixture"}));
        for (turn, reason) in [
            ("interrupted", "interrupted"),
            ("tool", "done"),
            ("steered", "done"),
            ("corrected", "done"),
        ] {
            j.emit("turn_start", json!({"turn_id":turn})).unwrap();
            j.emit("user", json!({"turn_id":turn,"text":"Which drink?"}))
                .unwrap();
            let mut first = json!({"turn_id":turn,"text":"Grape juice","steer_boundary":true});
            if turn == "tool" {
                first["tool_calls"] = json!([{"id":"read"}]);
            }
            j.emit("assistant", first).unwrap();
            if matches!(turn, "steered" | "corrected") {
                j.emit(
                    "user",
                    json!({"turn_id":turn,"text":"One word, please.","steer":true}),
                )
                .unwrap();
            }
            if turn == "corrected" {
                j.emit("assistant", json!({"turn_id":turn,"text":"Coffee"}))
                    .unwrap();
            }
            j.emit("turn_end", json!({"turn_id":turn,"reason":reason}))
                .unwrap();
        }
        assert_eq!(search(&d, "grape").await["total"], 0);
        let result = search(&d, "coffee").await;
        assert_eq!(result["sessions"][0]["turn_id"], "corrected");
        assert_eq!(result["sessions"][0]["match_role"], "assistant");
    }

    #[tokio::test]
    async fn library_distinguishes_multiple_user_messages_within_a_turn() {
        let home = tempfile::tempdir().unwrap();
        let d = paired(home.path());
        let mut j = start(home.path(), "project", json!({"cwd":"/fixture"}));
        j.emit("turn_start", json!({"turn_id":"t"})).unwrap();
        let first = j
            .emit("user", json!({"turn_id":"t","text":"First question"}))
            .unwrap();
        j.emit("note", json!({"turn_id":"t","text":"Internal note"}))
            .unwrap();
        let next = j
            .emit(
                "user",
                json!({"turn_id":"t","text":"Change of plan","steer":true}),
            )
            .unwrap();
        let answer = j
            .emit("assistant", json!({"turn_id":"t","text":"Final reply"}))
            .unwrap();
        j.emit("turn_end", json!({"turn_id":"t","reason":"done"}))
            .unwrap();
        for (query, role, n) in [
            ("first", "user", first.n()),
            ("plan", "user", next.n()),
            ("final", "assistant", answer.n()),
        ] {
            let result = search(&d, query).await;
            let hit = &result["sessions"][0];
            assert_eq!(hit["turn_id"], "t");
            assert_eq!(hit["match_role"], role);
            assert_eq!(hit["match_journal_n"], n.unwrap());
        }
        assert_eq!(search(&d, "internal").await["total"], 0);
        assert!(search(&d, "").await["sessions"][0]
            .get("match_journal_n")
            .is_none());
    }

    #[tokio::test]
    async fn library_finds_exact_turn_and_only_completed_answers() {
        let home = tempfile::tempdir().unwrap();
        let d = paired(home.path());
        let mut j = start(home.path(), "chat", json!({"folderless":true,"cwd":null}));
        j.emit(
            "user",
            json!({"turn_id":"a","text":"Façade et de\u{301}tail"}),
        )
        .unwrap();
        j.emit(
            "assistant",
            json!({"text":"hidden provisional","tool_calls":[{}]}),
        )
        .unwrap();
        j.emit("tool_result", json!({"text":"hidden result"}))
            .unwrap();
        j.emit("assistant", json!({"text":"hidden candidate"}))
            .unwrap();
        let answer = format!(
            "{} Le cœur de l’Étude 東京 [secret]hidden[/secret] {}",
            "é 🦔 ".repeat(110),
            "中".repeat(150)
        );
        j.emit(
            "assistant",
            json!({"text":answer,"turn_id":"a","thinking":"hidden reasoning"}),
        )
        .unwrap();
        assert_eq!(search(&d, "coeur").await["total"], 0);
        j.emit("turn_end", json!({"turn_id":"a","reason":"done"}))
            .unwrap();
        j.emit("user", json!({"turn_id":"b","text":"Second topic"}))
            .unwrap();
        j.emit(
            "assistant",
            json!({"text":"hidden batch","tool_calls":[{}]}),
        )
        .unwrap();
        j.emit("turn_end", json!({"reason":"done"})).unwrap();
        j.emit("user", json!({"turn_id":"c","text":"Third topic"}))
            .unwrap();
        j.emit("assistant", json!({"text":"hidden partial","partial":true}))
            .unwrap();
        j.emit("turn_end", json!({"reason":"interrupted"})).unwrap();

        let result = search(&d, "東京 \"COEUR de l'etude\"").await;
        let row = &result["sessions"][0];
        assert_eq!(row["turn_id"], "a");
        assert_eq!(row["match_role"], "assistant");
        let snippet = row["snippet"].as_str().unwrap();
        assert!(snippet.len() <= MAX_SNIPPET);
        assert!(snippet.contains("cœur de l’Étude 東京"));
        assert!(!snippet.contains("hidden"));
        assert_eq!(
            search(&d, "DETAIL facade").await["sessions"][0]["match_role"],
            "user"
        );
        assert_eq!(search(&d, "\"detail facade\"").await["total"], 0);
        assert_eq!(search(&d, "facade coeur").await["total"], 0);
        assert_eq!(search(&d, "hidden").await["total"], 0);
        assert_eq!(
            search(&d, "").await["sessions"][0]["snippet"],
            "Third topic"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn library_does_not_follow_redirected_directories_or_journals() {
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let d = paired(home.path());
        let mut outside = start(other.path(), "other", json!({"cwd":"/private"}));
        outside
            .emit("user", json!({"text":"Outside library"}))
            .unwrap();
        let sessions = home.path().join("sessions");
        fs::create_dir_all(sessions.join("linked_file")).unwrap();
        symlink(outside.session_dir(), sessions.join("linked_dir")).unwrap();
        symlink(
            outside.events_path(),
            sessions.join("linked_file/events.jsonl"),
        )
        .unwrap();
        assert_eq!(search(&d, "").await["total"], 0);
        assert_eq!(d.settings.library.lock().unwrap().reads, 0);
    }

    #[tokio::test]
    async fn library_scans_once_for_three_pages_of_synthetic_journals() {
        let home = tempfile::tempdir().unwrap();
        let d = paired(home.path());
        for n in 0..401 {
            let path = home.path().join("sessions").join(format!("chat_{n:03}"));
            fs::create_dir_all(&path).unwrap();
            let header = json!({"kind":"meta","n":0,"ts":0,"cwd":"/fixture"});
            let user = json!({"kind":"user","n":1,"ts":n+1,"text":"Agenda"});
            fs::write(path.join("events.jsonl"), format!("{header}\n{user}\n")).unwrap();
        }
        let mut p = json!({"op":"library","control":"test-ui","query":"agenda","limit":200});
        for (start, count) in [(0, 200), (200, 200), (400, 1)] {
            let page = d.settings_request(&p).await.unwrap();
            assert_eq!(page["total"], 401);
            assert_eq!(page["partial"], false);
            assert_eq!(page["sessions"].as_array().unwrap().len(), count);
            assert_eq!(
                page["sessions"][0]["session_id"],
                format!("chat_{:03}", 400 - start)
            );
            p["offset"] = page["next_offset"].clone();
            p["snapshot"] = page["snapshot"].clone();
        }
        assert!(p["offset"].is_null());
        let cache = d.settings.library.lock().unwrap();
        assert_eq!(cache.scans, 1);
        assert_eq!(cache.reads, 401);
        assert!(cache.snapshots.is_empty());
    }

    #[tokio::test]
    async fn library_paging_keeps_concurrent_queries_separate_across_new_sessions() {
        let home = tempfile::tempdir().unwrap();
        let d = paired(home.path());
        for id in ["first", "second"] {
            start(home.path(), id, json!({"cwd":"/fixture"}))
                .emit("user", json!({"text":"First topic"}))
                .unwrap();
        }
        let mut browse = json!({"op":"library","control":"test-ui","limit":1});
        let mut find = browse.clone();
        find["query"] = json!("topic");
        let a = d.settings_request(&browse).await.unwrap();
        let b = d.settings_request(&find).await.unwrap();
        assert_ne!(a["snapshot"], b["snapshot"]);
        start(home.path(), "new", json!({"cwd":"/fixture"}))
            .emit("user", json!({"text":"New topic"}))
            .unwrap();
        browse["offset"] = json!(1);
        assert_eq!(d.settings_request(&browse).await.unwrap()["stale"], true);
        browse["snapshot"] = b["snapshot"].clone();
        assert_eq!(d.settings_request(&browse).await.unwrap()["stale"], true);
        browse["snapshot"] = a["snapshot"].clone();
        find["offset"] = json!(1);
        find["snapshot"] = b["snapshot"].clone();
        for params in [find, browse] {
            let page = d.settings_request(&params).await.unwrap();
            assert_eq!(page["total"], 2);
            assert_ne!(
                page["sessions"][0]["session_id"],
                a["sessions"][0]["session_id"]
            );
            assert_ne!(page["sessions"][0]["session_id"], "new");
            assert!(page["next_offset"].is_null());
        }
        assert_eq!(d.settings.library.lock().unwrap().scans, 2);
        assert_eq!(search(&d, "").await["total"], 3);
    }

    #[test]
    fn library_rechecks_a_cached_first_page_before_serving_a_removed_excerpt() {
        let home = tempfile::tempdir().unwrap();
        let mut j = start(home.path(), "chat", json!({"folderless":true,"cwd":null}));
        j.emit("user", json!({"text":"Private preview"})).unwrap();
        let mut cache = Cache::default();
        let query = || Query::parse(&json!({"query":"private"})).unwrap();
        let warm = cache.search(home.path(), query()).unwrap();
        assert_eq!(warm["sessions"][0]["snippet"], "Private preview");

        // Simulate another window changing the journal while the rest of the
        // directory is being scanned. The first page must not use the old hit.
        let first = cache.scan(home.path(), query().terms).unwrap();
        assert_eq!(first.next, 0);
        assert_eq!(first.hits.len(), 1);
        fs::remove_file(j.events_path()).unwrap();
        assert_eq!(cache.page(home.path(), first, 1), json!({"stale":true}));
        assert_eq!(cache.reads, 1);
        assert_eq!(cache.search(home.path(), query()).unwrap()["total"], 0);
    }

    /// Sub-agents report progress into the parent journal many times a second.
    /// The conversation the user is watching must not leave the list for it.
    #[test]
    fn library_keeps_a_conversation_whose_journal_grows_during_the_scan() {
        let home = tempfile::tempdir().unwrap();
        let mut j = start(home.path(), "busy", json!({"folderless":true,"cwd":null}));
        j.emit("user", json!({"text":"Compare the plans"})).unwrap();
        start(home.path(), "idle", json!({"folderless":true,"cwd":null}))
            .emit("user", json!({"text":"Another plans question"}))
            .unwrap();
        for query in ["", "plans"] {
            let mut cache = Cache::default();
            let query = || Query::parse(&json!({"query":query})).unwrap();
            // Growth between the directory listing and each journal read.
            let mut j = Journal::open_existing(home.path(), "busy").unwrap();
            RACE.set(Some(Box::new(move || {
                j.emit("subagent_progress", json!({"handle":"sub_1"}))
                    .unwrap();
            })));
            let first = cache.scan(home.path(), query().terms).unwrap();
            assert!(!first.partial);
            assert_eq!(first.hits.len(), 2);
            RACE.set(None);
            // Growth between the scan and the reply.
            Journal::open_existing(home.path(), "busy")
                .unwrap()
                .emit("subagent_progress", json!({"handle":"sub_1"}))
                .unwrap();
            let page = cache.page(home.path(), first, 10);
            assert_eq!(page["total"], 2, "{page}");
            assert!(page["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["session_id"] == "busy" && row["title"] == "Compare the plans"));
            // The next scan sees the growth instead of the older projection.
            let reads = cache.reads;
            cache.search(home.path(), query()).unwrap();
            assert_eq!(cache.reads, reads + 1);
        }
    }

    #[test]
    fn library_lists_a_conversation_that_ends_in_an_unfinished_row() {
        let home = tempfile::tempdir().unwrap();
        let mut j = start(home.path(), "torn", json!({"folderless":true,"cwd":null}));
        j.emit("user", json!({"text":"Keep me"})).unwrap();
        let mut raw = fs::read(j.events_path()).unwrap();
        raw.extend_from_slice(b"{\"n\":2,\"kind\":\"assist");
        fs::write(j.events_path(), &raw).unwrap();
        let page = Cache::default()
            .search(home.path(), Query::parse(&json!({})).unwrap())
            .unwrap();
        assert_eq!(page["sessions"][0]["title"], "Keep me");
        // Browsing reads the journal. Only its writer may repair it.
        assert_eq!(fs::read(j.events_path()).unwrap(), raw);
    }

    #[test]
    fn library_rechecks_the_cached_original_even_when_only_the_continuation_matches() {
        let home = tempfile::tempdir().unwrap();
        let mut source = start(home.path(), "chat", json!({"folderless":true,"cwd":null}));
        source.emit("user", json!({"text":"Question"})).unwrap();
        source.emit("turn_end", json!({"reason":"done"})).unwrap();
        let meta = json!({"cwd":"/fixture","parent":"chat","continued_from":"chat",
            "continued_event_count":source.event_count()});
        let mut child = start(home.path(), "child", meta);
        child.emit("user", json!({"text":"Question"})).unwrap();
        child.emit("turn_end", json!({"reason":"done"})).unwrap();
        child.emit("user", json!({"text":"Follow-up"})).unwrap();

        let mut cache = Cache::default();
        let query = || Query::parse(&json!({"query":"follow-up"})).unwrap();
        let warm = cache.search(home.path(), query()).unwrap();
        assert_eq!(warm["total"], 1);
        assert_eq!(warm["sessions"][0]["original_unchanged"], true);
        let first = cache.scan(home.path(), query().terms).unwrap();
        assert_eq!(first.hits[0].id, "child");
        source.emit("user", json!({"text":"Diverged"})).unwrap();
        assert_eq!(cache.page(home.path(), first, 1), json!({"stale":true}));
        assert_eq!(cache.reads, 2);

        let refreshed = cache.search(home.path(), query()).unwrap();
        assert_eq!(refreshed["sessions"][0]["original_unchanged"], false);
        assert!(refreshed["sessions"][0]["original_updated_at_ms"].is_null());
        assert_eq!(cache.reads, 3);
    }

    #[tokio::test]
    async fn library_rejects_replaced_page_items_and_flags_incomplete_scans() {
        let home = tempfile::tempdir().unwrap();
        let d = paired(home.path());
        for id in ["first", "second"] {
            start(home.path(), id, json!({"cwd":"/fixture"}))
                .emit("user", json!({"text":"Private preview"}))
                .unwrap();
        }
        let mut p = json!({"op":"library","control":"test-ui","limit":1});
        let page = d.settings_request(&p).await.unwrap();
        assert_eq!(page["partial"], false);
        let id = if page["sessions"][0]["session_id"] == "first" {
            "second"
        } else {
            "first"
        };
        let other = Journal::open_existing(home.path(), id).unwrap();
        fs::write(other.events_path(), b"broken journal\n").unwrap();
        p["offset"] = json!(1);
        p["snapshot"] = page["snapshot"].clone();
        assert_eq!(d.settings_request(&p).await.unwrap(), json!({"stale":true}));
        let refreshed = search(&d, "").await;
        assert_eq!(refreshed["partial"], true);
        assert_eq!(refreshed["total"], 1);
        assert!(!refreshed.to_string().contains("broken journal"));
    }

    #[tokio::test]
    async fn library_reuses_unchanged_files_and_refreshes_external_changes() {
        let home = tempfile::tempdir().unwrap();
        let d = paired(home.path());
        for id in ["first", "second", "third"] {
            start(home.path(), id, json!({"cwd":"/fixture"}))
                .emit("user", json!({"text":"Question"}))
                .unwrap();
        }
        let mut page = json!({"op":"library","control":"test-ui","limit":2});
        let first = d.settings_request(&page).await.unwrap();
        assert_eq!(first["total"], 3);
        assert_eq!(first["next_offset"], 2);
        page["offset"] = first["next_offset"].clone();
        page["snapshot"] = first["snapshot"].clone();
        let next = d.settings_request(&page).await.unwrap();
        assert!(next["next_offset"].is_null());
        assert_eq!(d.settings.library.lock().unwrap().scans, 1);
        assert_eq!(next["sessions"].as_array().unwrap().len(), 1);
        assert!(!first["sessions"]
            .as_array()
            .unwrap()
            .contains(&next["sessions"][0]));
        assert_eq!(search(&d, "question").await["total"], 3);
        assert_eq!(d.settings.library.lock().unwrap().reads, 3);

        let mut elsewhere = Journal::open_existing(home.path(), "second").unwrap();
        elsewhere.emit("user", json!({"text":"New topic"})).unwrap();
        assert_eq!(
            search(&d, "new topic").await["sessions"][0]["session_id"],
            "second"
        );
        assert_eq!(d.settings.library.lock().unwrap().reads, 4);
        fs::remove_file(elsewhere.events_path()).unwrap();
        assert_eq!(search(&d, "new topic").await["total"], 0);
        assert_eq!(search(&d, "").await["total"], 2);
        page["query"] = json!("x".repeat(513));
        assert!(d.settings_request(&page).await.is_err());
    }

    #[tokio::test]
    async fn library_reports_running_session_status_for_active_actors() {
        let home = tempfile::tempdir().unwrap();
        let d = paired(home.path());
        for id in ["active", "idle"] {
            start(home.path(), id, json!({"cwd":"/fixture"}))
                .emit("user", json!({"text":"Question"}))
                .unwrap();
        }
        let (tx, _rx) = tokio::sync::mpsc::channel(4);
        let active_flag = Arc::new(AtomicBool::new(true));
        let idle_flag = Arc::new(AtomicBool::new(false));
        {
            let mut actors = d.session_actors.lock().unwrap();
            for (id, flag) in [("active", active_flag.clone()), ("idle", idle_flag)] {
                actors.insert(
                    id.to_owned(),
                    SessionActorHandle {
                        generation: 1,
                        running: flag,
                        snapshot: Arc::new(Mutex::new(ActorSnapshot::default())),
                        tx: tx.clone(),
                        lease: Arc::new(()),
                    },
                );
            }
        }

        fn find_row<'a>(list: &'a [Value], id: &str) -> &'a Value {
            list.iter().find(|r| r["session_id"] == id).unwrap()
        }
        let first = search(&d, "").await;
        let rows = first["sessions"].as_array().unwrap();
        assert_eq!(find_row(rows, "active")["running"], true);
        assert_eq!(find_row(rows, "idle")["running"], false);

        let probe =
            json!({"op":"library","control":"test-ui","if_activity_snapshot":first["snapshot"]});
        let scans = || d.settings.library.lock().unwrap().scans;
        assert_eq!(
            d.settings_request(&probe).await.unwrap(),
            json!({"activity_unchanged":true})
        );
        assert_eq!(scans(), 1);
        assert!(d
            .settings_request(&json!({"op":"library","if_activity_snapshot":first["snapshot"]}))
            .await
            .is_err());
        let refreshed = search(&d, "").await;
        assert_eq!(scans(), 2);
        let probe = json!({"op":"library","control":"test-ui","if_activity_snapshot":refreshed["snapshot"]});
        d.settings
            .library
            .lock()
            .unwrap()
            .activity
            .as_mut()
            .unwrap()
            .2 -= std::time::Duration::from_secs(31);
        let expired = d.settings_request(&probe).await.unwrap();
        assert_eq!(scans(), 3);
        let probe =
            json!({"op":"library","control":"test-ui","if_activity_snapshot":expired["snapshot"]});
        active_flag.store(false, Ordering::Release);
        let second = d.settings_request(&probe).await.unwrap();
        assert_eq!(scans(), 4);
        let rows = second["sessions"].as_array().unwrap();
        assert_eq!(find_row(rows, "active")["running"], false);
        assert_eq!(find_row(rows, "idle")["running"], false);
    }
}

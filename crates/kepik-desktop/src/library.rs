//! Device-only conversation organization and paired, cross-project lookup.
//! Searching never subscribes to a session or opens a folder.
use super::*;
use index::{Filter, Index, Row, Scope};
use marks::{Change, Marks};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

mod blocked;
mod index;
mod marks;
mod organize;
mod results;
mod search;
mod sidebar;
#[cfg(test)]
mod tests;

const PAGE: usize = 200;
const DEBOUNCE: f64 = 0.175;

// Stage pages under one request generation. The old list stays usable while
// a refresh is in flight, including pins found only on a later page.
#[derive(Default)]
struct Request {
    id: u64,
    generation: u64,
    query: String,
    snapshot: Option<String>,
    total: Option<usize>,
    rows: Vec<Value>,
    partial: bool,
    retried: bool,
    activity_snapshot: Option<String>,
}

impl Request {
    fn stage(&mut self, mut page: Value) -> Result<Option<Value>, String> {
        let invalid = || tr("Could not load conversations.").to_owned();
        let rows = page
            .get_mut("sessions")
            .and_then(Value::as_array_mut)
            .map(std::mem::take)
            .ok_or_else(invalid)?;
        let end = self
            .rows
            .len()
            .checked_add(rows.len())
            .ok_or_else(invalid)?;
        let total = page["total"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(invalid)?;
        let snapshot = page["snapshot"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if rows.len() > PAGE
            || total > 65_536
            || self.total.is_some_and(|n| n != total)
            || (self.snapshot.is_some() && self.snapshot != snapshot)
        {
            return Err(invalid());
        }
        let more = match page.get("next_offset") {
            Some(Value::Null) if end == total => false,
            Some(n)
                if snapshot.is_some()
                    && !rows.is_empty()
                    && end < total
                    && n.as_u64() == Some(end as u64) =>
            {
                true
            }
            _ => return Err(invalid()),
        };
        self.snapshot = snapshot;
        self.total = Some(total);
        self.partial |= page["partial"] == true;
        self.rows.extend(rows);
        if more {
            Ok(None)
        } else {
            page["sessions"] = Value::Array(std::mem::take(&mut self.rows));
            Ok(Some(page))
        }
    }
}

struct Selection {
    row: Row,
    from_search: bool,
    name: String,
    focus: bool,
}

pub(super) struct Reveal {
    session: String,
    turn: String,
    role: Option<String>,
    journal_n: Option<u64>,
}

#[derive(Default)]
pub(super) struct Library {
    marks: Marks,
    index: Index,
    filter: Filter,
    sidebar_query: String,
    recent: Arc<[Row]>,
    results: Arc<[Row]>,
    generation: u64,
    partial_history: bool,
    partial_search: bool,
    metadata: Option<Request>,
    matches: Option<Request>,
    refresh: bool,
    due: Option<f64>,
    focus: bool,
    cursor: Option<usize>,
    // Retain a selected search result by identity across a daemon handoff.
    // The full-text page can arrive after the refreshed title-only list.
    inspected: Option<String>,
    scroll_to_cursor: bool,
    selection: Option<Selection>,
    blocked: Option<blocked::Blocked>,
    notice: String,
    unavailable: bool,
    running_sessions: HashSet<String>,
    // Include daemon-reported activity in addition to the local overrides.
    // Navigation checks run for every visible row on every pointer event.
    active_ids: HashSet<String>,
    running_poll_at: Option<f64>,
    activity_snapshot: Option<String>,
    pub(super) reveal: Option<Reveal>,
}

impl Library {
    pub(super) fn focus_search(&mut self) {
        self.focus = true;
    }

    pub(super) fn load_marks(&mut self, prefs: Option<PathBuf>) {
        match Marks::load(prefs) {
            Ok(marks) => self.marks = marks,
            Err(_) => self.unavailable = true,
        }
    }

    pub(super) fn follow_up_settled(&self, sid: &str, qid: &str) -> bool {
        self.marks.get(sid).handled.iter().any(|id| id == qid)
    }

    /// Hide these unsent follow-ups on this device from now on. Returns false
    /// if they could not be saved and would come back after a restart.
    pub(super) fn settle_follow_ups(
        &mut self,
        sid: &str,
        ids: impl IntoIterator<Item = String>,
    ) -> bool {
        let new: Vec<_> = ids
            .into_iter()
            .filter(|qid| !self.follow_up_settled(sid, qid))
            .collect();
        new.is_empty() || self.marks.apply(sid, Change::Handled(new)).is_ok()
    }

    /// Any other conversation that is still replying, by its visible title.
    pub(super) fn background_title(&self, current: &str) -> Option<String> {
        const MAX: usize = 48;
        let sid = self.background_sessions(current).min()?;
        let title = self.title(sid).unwrap_or_default().trim();
        if title.is_empty() {
            return Some(tr("Untitled conversation").to_owned());
        }
        let mut short: String = title.chars().take(MAX).collect();
        if title.chars().nth(MAX).is_some() {
            short.push('…');
        }
        Some(short)
    }

    pub(super) fn has_history(&self) -> bool {
        !self.recent.is_empty()
    }

    pub(super) fn title(&self, sid: &str) -> Option<&str> {
        self.marks.get(sid).title.as_deref().or_else(|| {
            self.recent
                .iter()
                .find(|r| r.id == sid)
                .map(|row| row.title.as_str())
        })
    }

    pub(super) fn sync_drafts(
        &mut self,
        drafts: &BTreeMap<String, String>,
        scopes: &BTreeMap<String, Option<PathBuf>>,
    ) {
        self.index.set_drafts(drafts, scopes);
        self.rebuild();
    }

    fn apply_running(&self, mut rows: Vec<Row>) -> Arc<[Row]> {
        if !self.running_sessions.is_empty() {
            for row in &mut rows {
                if self.running_sessions.contains(&row.id) {
                    row.running = true;
                }
            }
        }
        rows.into()
    }

    pub(crate) fn set_running(&mut self, session_id: &str, running: bool) {
        if session_id.is_empty() || session_id.starts_with('@') {
            return;
        }
        self.activity_snapshot = None;
        if running {
            self.running_sessions.insert(session_id.to_owned());
        } else {
            self.running_sessions.remove(session_id);
        }
        self.index.set_running(session_id, running);
        self.rebuild();
    }

    pub(crate) fn is_running(&self, session_id: &str) -> bool {
        self.active_ids.contains(session_id)
    }

    pub(crate) fn has_running(&self) -> bool {
        !self.active_ids.is_empty()
    }

    pub(crate) fn has_background_running(&self, current_session: &str) -> bool {
        self.active_ids.len() > usize::from(self.is_running(current_session))
    }

    pub(super) fn background_sessions<'a>(
        &'a self,
        current: &'a str,
    ) -> impl Iterator<Item = &'a String> {
        self.active_ids.iter().filter(move |sid| *sid != current)
    }

    /// Keep sorting and accent normalization off the per-frame drawing path.
    fn rebuild(&mut self) {
        let rows = self.index.rows(&self.marks, &Filter::default());
        self.recent = self.apply_running(rows);
        self.active_ids.clone_from(&self.running_sessions);
        self.active_ids.extend(
            self.recent
                .iter()
                .filter(|row| row.running)
                .map(|row| row.id.clone()),
        );
        self.update_results();
    }

    fn update_results(&mut self) {
        let selected = self.cursor.and_then(|i| self.results.get(i));
        let next: Arc<[Row]> = if self.filter == Filter::default() {
            self.recent.clone()
        } else {
            self.apply_running(self.index.rows(&self.marks, &self.filter))
        };
        if let Some(at) = self
            .inspected
            .as_ref()
            .and_then(|id| next.iter().position(|row| row.id == *id))
        {
            self.scroll_to_cursor |= self.cursor != Some(at);
            self.cursor = Some(at);
        } else if let Some(cursor) = &mut self.cursor {
            let at = selected
                .and_then(|item| next.iter().position(|row| row.id == item.id))
                .unwrap_or_else(|| (*cursor).min(next.len().saturating_sub(1)));
            self.scroll_to_cursor |= at != *cursor;
            *cursor = at;
        }
        self.results = next;
    }

    fn changed(&mut self, now: f64) {
        self.generation = self.generation.wrapping_add(1);
        self.index.clear_hits();
        self.partial_search = false;
        self.notice.clear();
        self.inspected = None;
        self.cursor = None;
        self.scroll_to_cursor = true;
        self.due = (!self.filter.query.trim().is_empty()).then_some(now + DEBOUNCE);
        self.update_results();
        self.cursor = self.due.map(|_| 0);
    }

    pub(super) fn loading(&self) -> bool {
        self.metadata.is_some() || self.matches.is_some() || self.due.is_some()
    }

    fn incomplete(&self) -> bool {
        self.partial_history || self.partial_search
    }

    pub(super) fn reset_requests(&mut self) {
        self.activity_snapshot = None;
        self.metadata = None;
        self.matches = None;
        self.refresh = false;
        self.notice.clear();
        self.due = None;
        self.index.clear_hits();
        self.partial_search = false;
        // Activity belongs to the old worker. Preserve a pending search
        // target for the new attachment, but never carry its running flags.
        self.running_sessions.clear();
        self.running_poll_at = None;
        self.index.clear_running();
        self.rebuild();
    }

    pub(super) fn disconnected(&mut self) {
        self.reset_requests();
        self.reveal = None;
    }

    fn publish(&mut self, request: &Request, page: &Value) {
        if request.query.is_empty() {
            self.partial_history = request.partial;
            if let Some(items) = page["sessions"].as_array() {
                for item in items {
                    let Some(id) = item["session_id"].as_str() else {
                        continue;
                    };
                    if item.get("running").and_then(Value::as_bool) == Some(false) {
                        self.running_sessions.remove(id);
                    }
                }
            }
        } else {
            self.partial_search = request.partial;
        }
        let links = page["sessions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| Some((row["session_id"].as_str()?, row["continued_from"].as_str()?)));
        if self.marks.inherit_all(links).is_err() {
            self.unavailable = true;
        }
        self.index.merge(page, &request.query, false);
        if request.query.is_empty() {
            self.rebuild();
        } else {
            self.update_results();
        }
    }
}

impl Desktop {
    pub(super) fn can_return_to_results(&self) -> bool {
        let current = if self.session.is_empty() {
            &self.scratch
        } else {
            &self.session
        };
        self.panel.is_none()
            && self.scope.pending.is_none()
            && self.opening.is_none()
            && !self.library.filter.query.trim().is_empty()
            && self.library.inspected.as_ref() == Some(current)
    }

    pub(super) fn return_to_results(&mut self) {
        if self.can_return_to_results() {
            self.open_library();
        }
    }

    fn can_retry_library(&self) -> bool {
        self.panel == Some(Panel::History)
            && self.online
            && !self.library.unavailable
            && !self.library.loading()
            && (self.library.incomplete() || !self.library.notice.is_empty())
    }

    fn retry_library(&mut self) {
        if self.can_retry_library() {
            self.library.focus_search();
            self.refresh_sessions();
        }
    }

    pub(super) fn open_library(&mut self) {
        if self.library.filter.query.is_empty() {
            self.library.cursor = None;
        }
        self.library.scroll_to_cursor = true;
        self.panel = Some(Panel::History);
        self.library.focus = true;
        self.library.selection = None;
        self.refresh_sessions();
    }

    /// One metadata and one search request at most. A burst of completed
    /// turns invalidates the first page once rather than queuing an RPC per row.
    pub(super) fn refresh_sessions(&mut self) {
        self.request_sessions(None);
    }

    fn request_sessions(&mut self, activity_snapshot: Option<String>) {
        if !self.online {
            return;
        }
        if self.library.metadata.is_some() {
            self.library.refresh = true;
            return;
        }
        self.library.refresh = false;
        if activity_snapshot.is_none() && self.library.marks.reload().is_err() {
            self.library.unavailable = true;
        }
        self.library.notice.clear();
        self.library.generation = self.library.generation.wrapping_add(1);
        self.fetch_page(Request {
            activity_snapshot,
            ..Default::default()
        });
        if !self.library.filter.query.trim().is_empty() {
            self.library.due = Some(0.);
        }
    }

    fn fetch_page(&mut self, mut request: Request) {
        if self.scope.expected.is_some() {
            // Resume from the first page after the snapshot, even on a refusal.
            self.library.refresh = true;
            return;
        }
        let mut params = json!({"query":request.query, "offset":request.rows.len(),
            "limit":PAGE, "snapshot":request.snapshot});
        if let Some(snapshot) = &request.activity_snapshot {
            params["if_activity_snapshot"] = json!(snapshot);
        }
        match self.bridge.request("library", params) {
            Ok(id) => {
                request.id = id;
                let slot = if request.query.is_empty() {
                    &mut self.library.metadata
                } else {
                    &mut self.library.matches
                };
                *slot = Some(request);
            }
            Err(message) => self.library.notice = message,
        }
    }

    pub(super) fn poll_library(&mut self, ctx: &Context) {
        if self.scope.expected.is_some() {
            return;
        }
        if self.library.refresh && self.library.metadata.is_none() {
            self.refresh_sessions();
        }
        // The close decision also needs current activity on narrow windows
        // where neither the sidebar list nor the history panel is drawn.
        self.poll_running_library(ctx);
        if !self.online
            || self.panel != Some(Panel::History)
            || self.library.matches.is_some()
            || self.library.metadata.is_some()
        {
            return;
        }
        if let Some(at) = self.library.due {
            let time = ctx.input(|i| i.time);
            if time < at {
                ctx.request_repaint_after(Duration::from_secs_f64(at - time));
                return;
            }
            self.library.due = None;
            let query = self.library.filter.query.trim().to_owned();
            if !query.is_empty() {
                self.fetch_page(Request {
                    query,
                    generation: self.library.generation,
                    ..Default::default()
                });
            }
        }
    }

    pub(super) fn library_reply(&mut self, id: u64, result: Result<Value, String>) {
        let lib = &mut self.library;
        let meta = lib.metadata.as_ref().is_some_and(|p| p.id == id);
        let mut request = if meta {
            let request = lib.metadata.take().unwrap();
            if lib.refresh {
                self.refresh_sessions();
                return;
            }
            request
        } else if lib.matches.as_ref().is_some_and(|p| p.id == id) {
            let request = lib.matches.take().unwrap();
            if request.generation != lib.generation || request.query != lib.filter.query.trim() {
                return;
            }
            request
        } else {
            return;
        };
        let page = match result {
            Ok(page) => page,
            Err(message) => {
                lib.notice = message;
                return;
            }
        };
        if request.activity_snapshot.take().is_some() {
            if page["activity_unchanged"] == true {
                return;
            }
            if lib.marks.reload().is_err() {
                lib.unavailable = true;
            }
        }
        if page["stale"] == true {
            if request.retried {
                lib.notice = tr("Some conversations could not be loaded.").to_owned();
            } else {
                self.fetch_page(Request {
                    query: request.query,
                    generation: request.generation,
                    retried: true,
                    ..Default::default()
                });
            }
            return;
        }
        let mut page = match request.stage(page) {
            Ok(Some(page)) => page,
            Ok(None) => {
                self.fetch_page(request);
                return;
            }
            Err(message) => {
                lib.notice = message;
                return;
            }
        };
        // A partial scan can miss growing journals. Keep locally active
        // sessions in this scope without inventing search hits.
        if meta && request.partial {
            if let Some(rows) = page["sessions"].as_array_mut() {
                let attached =
                    self.conversation.busy() && self.conversation.session_id() == self.session;
                let present: HashSet<_> = rows
                    .iter()
                    .filter_map(|row| row["session_id"].as_str())
                    .collect();
                let missing: Vec<_> = lib
                    .running_sessions
                    .iter()
                    .map(String::as_str)
                    .filter(|id| *id != self.session)
                    .chain(attached.then_some(self.session.as_str()))
                    .filter(|id| !present.contains(id))
                    .filter_map(|id| lib.index.running_metadata(id, &self.project))
                    .collect();
                rows.extend(missing);
            }
        }
        lib.publish(&request, &page);
        if meta {
            // A hidden session may finish without another live frame on
            // this attachment. The visible turn owns its own stop state.
            self.stops
                .retain(|sid, _| sid == &self.session || lib.is_running(sid));
            lib.activity_snapshot = request.snapshot.filter(|_| !request.partial);
            let cwd = json!(self.project);
            self.sessions = page["sessions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|item| item["cwd"] == cwd)
                .take(PAGE)
                .cloned()
                .collect();
        }
    }

    fn return_to_root(&self, row: &Row) -> bool {
        !row.id.is_empty()
            && row.id == self.session
            && self.project == row.cwd
            && (self.threads.inspecting() || self.conversation.busy())
            && row.turn_id.is_none()
    }

    pub(super) fn can_open_row(&self, row: &Row) -> bool {
        if row.cwd == self.project {
            self.can_switch_in_scope() || self.return_to_root(row)
        } else {
            self.can_navigate() && !self.library.has_running()
        }
    }

    fn select_result(&mut self, ctx: &Context, row: &Row) {
        if !self.can_open_row(row) {
            self.explain_blocked(row);
            return;
        }
        self.threads.expand_on_attach = None;
        self.library.inspected = (self.panel == Some(Panel::History)
            && !self.library.filter.query.trim().is_empty())
        .then(|| row.id.clone());
        self.library.reveal = row.turn_id.as_ref().map(|turn| Reveal {
            session: row.id.clone(),
            turn: turn.clone(),
            role: row.match_role.clone(),
            journal_n: row.match_journal_n,
        });
        self.resume(ctx, &row.id, row.cwd.clone());
    }

    pub(super) fn reveal_match(&mut self) {
        if let Some(hit) = self
            .library
            .reveal
            .take()
            .filter(|hit| hit.session == self.session)
        {
            if self.conversation.session_id() != self.session
                || !self
                    .conversation
                    .reveal_turn(&hit.turn, hit.role.as_deref(), hit.journal_n)
            {
                self.error =
                    tr("This conversation changed. Search again to find the message.").into();
            }
        }
    }
}

//! Project the daemon's transcript without opening local journals or calling providers.
use crate::tr;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

mod delivery;
mod render;
#[cfg(test)]
mod tests;

#[derive(Debug, PartialEq)]
pub struct Branch {
    pub turn: String,
    pub draft: Option<String>,
}

#[derive(Default)]
pub struct Conversation {
    session: String,
    turn: Option<String>,
    turn_start: usize,
    running: bool,
    ended: bool,
    view_only: bool,
    recovery: bool,
    pub(crate) recovery_ui: crate::recovery::Recovery,
    resync: bool,
    pending_gates: HashSet<String>,
    seen: HashSet<String>,
    rows: Vec<Row>,
    branch_points: HashMap<usize, String>,
    turn_starts: Vec<(String, usize)>,
    message_rows: HashMap<u64, usize>,
    reveal: Option<render::Reveal>,
    activities: HashMap<(bool, String), usize>,
    streaming: Option<usize>,
    jump: bool,
    summaries: HashMap<String, usize>,
    options: DisplayOptions,
    ink: render::Ink,
}

#[derive(Clone, Copy)]
struct DisplayOptions {
    smooth: bool,
    reasoning: bool,
    expand_tools: bool,
}

impl Default for DisplayOptions {
    fn default() -> Self {
        Self {
            smooth: true,
            reasoning: true,
            expand_tools: false,
        }
    }
}

enum Row {
    User(String),
    Assistant(String),
    Summary { text: String, open: bool },
    Activity(Activity),
    Note(String),
    Error(String),
}

struct Activity {
    label: String,
    target: String,
    status: Status,
    output: String,
    receipt: Option<String>,
    open: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Status {
    Pending,
    Succeeded,
    Failed,
    Refused,
    Skipped,
    Cached,
    Timeout,
    Unverified,
}

impl Status {
    fn from_result(event: &Value, agent: bool) -> Self {
        match field(event, "status") {
            "refused" | "denied" | "deny" | "rejected" => Self::Refused,
            "timeout" | "timed_out" => Self::Timeout,
            "uncertain" | "unverified" => Self::Unverified,
            "cached" | "slate" => Self::Cached,
            "interrupted" | "cancelled" | "not_executed" | "not_started" => Self::Skipped,
            _ if event["executed"] == false => Self::Skipped,
            "failed" | "failure" | "error" => Self::Failed,
            "succeeded" | "completed" | "done" | "ok"
                if (agent && event["report_ok"] != false)
                    || (!agent && event["executed"] == true) =>
            {
                Self::Succeeded
            }
            _ => Self::Unverified,
        }
    }
}

fn field<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn gate_id(event: &Value) -> &str {
    ["gate_id", "ask_id", "approval_id"]
        .iter()
        .find_map(|k| event[*k].as_str())
        .unwrap_or_default()
}

impl Conversation {
    #[cfg(test)]
    pub(crate) fn branch_count(&self) -> usize {
        self.branch_points.len()
    }

    pub fn configure(&mut self, smooth_streaming: bool, show_reasoning: bool, expand_tools: bool) {
        if self.options.expand_tools != expand_tools {
            for row in &mut self.rows {
                if let Row::Activity(item) = row {
                    item.open = expand_tools;
                }
            }
        }
        self.options = DisplayOptions {
            smooth: smooth_streaming,
            reasoning: show_reasoning,
            expand_tools,
        };
    }

    pub fn is_empty(&self) -> bool {
        !self.running
            && !self.blocked()
            && self
                .rows
                .iter()
                .all(|row| matches!(row, Row::Summary { .. }) && !self.options.reasoning)
    }

    pub fn latest_turn(&self) -> Option<&str> {
        self.turn.as_deref()
    }

    /// Schedule one scroll after attaching the session. Journal turn IDs are
    /// opaque. Search can locate a prompt even if branching isn't available.
    pub fn reveal_turn(
        &mut self,
        turn_id: &str,
        role: Option<&str>,
        journal_n: Option<u64>,
    ) -> bool {
        self.reveal = None;
        if turn_id.is_empty() {
            return false;
        }
        let Some(index) = self.turn_starts.iter().position(|(id, _)| id == turn_id) else {
            return false;
        };
        let start = self.turn_starts[index].1;
        let end = self
            .turn_starts
            .get(index + 1)
            .map_or(self.rows.len(), |(_, n)| *n);
        let rows = &self.rows[start..end];
        // Never substitute a nearby prompt for a missing or stale replay row.
        // Positions are local to the attached session and must also agree
        // with the requested turn and role.
        let exact = match journal_n {
            Some(n) => {
                let Some(&row) = self.message_rows.get(&n) else {
                    return false;
                };
                if !(start..end).contains(&row) {
                    return false;
                }
                Some(row - start)
            }
            None => None,
        };
        let prompt = |row: &Row| matches!(row, Row::User(s) if !s.trim().is_empty());
        // The daemon indexes only the final answer, never interim reasoning.
        let answer = || {
            rows.iter()
                .rposition(|r| matches!(r, Row::Assistant(s) if !s.trim().is_empty()))
        };
        let found = match (role, exact) {
            (Some("assistant"), _) => answer().filter(|&i| exact.is_none_or(|n| n == i)),
            (Some("user"), Some(i)) => prompt(&rows[i]).then_some(i),
            (Some("user"), None) => {
                // Older search replies supply only a role. Do not guess
                // which of several prompts matched.
                let mut prompts = rows.iter().enumerate().filter(|(_, row)| prompt(row));
                let first = prompts.next().map(|(i, _)| i);
                first.filter(|_| prompts.next().is_none())
            }
            (None, None) => rows.iter().position(prompt).or_else(answer),
            _ => None,
        };
        let Some(row) = found else { return false };
        self.jump = false;
        self.reveal = Some(render::Reveal::new(start + row));
        true
    }

    pub fn busy(&self) -> bool {
        self.running
    }

    /// A disconnected client has no evidence for the state of pending work.
    /// A fresh attach will reconcile outcomes from the daemon.
    pub fn offline(&mut self) {
        self.running = false;
        self.recovery_ui = Default::default();
        self.resync = !self.session.is_empty();
        self.finish_pending();
    }

    pub fn blocked(&self) -> bool {
        self.blocked_reason().is_some()
    }

    pub(crate) fn can_review_reply(&self) -> bool {
        self.recovery
            && self.recovery_ui.folderless
            && self.recovery_ui.attached
            && !self.session.is_empty()
            && !self.resync
            && !self.view_only
            && !self.running
            && self.pending_gates.is_empty()
    }

    pub fn blocked_reason(&self) -> Option<&'static str> {
        if self.resync {
            Some(tr(
                "Updates were lost. Reconnect to load the latest session state.",
            ))
        } else if self.recovery && !self.recovery_ui.folderless {
            Some(tr("This session needs review. Open it in the terminal and run /recover before continuing."))
        } else if self.view_only {
            Some(tr(
                "This session is view-only. Start a new conversation to send a message.",
            ))
        } else if self.recovery && !self.running {
            Some(self.recovery_ui.reason())
        } else if !self.pending_gates.is_empty() {
            Some(tr(
                "A decision is pending. Resolve it in the terminal or stop this turn.",
            ))
        } else {
            None
        }
    }

    /// Always request a full attach. Replay and live_tail share journal positions.
    /// Sorting by that common cursor places text BEFORE the tool it introduced.
    pub fn attach(&mut self, result: &Value) {
        *self = Self {
            session: field(&result["session"], "session_id").into(),
            view_only: result["view_only"] == true || result["session"]["view_only"] == true,
            options: self.options,
            ..Self::default()
        };
        let mut events: Vec<_> = ["replay", "live_tail"]
            .into_iter()
            .filter_map(|k| result[k].as_array())
            .flatten()
            .collect();
        events.sort_by_key(|event| event["journal_n"].as_u64().unwrap_or(u64::MAX));
        // Snapshot replay and the flattened live tail use distinct event IDs
        // for the same journal position. Prefer the latter when both exist.
        for (i, event) in events.iter().enumerate() {
            if let Some(n) = event["journal_n"].as_u64() {
                if events
                    .get(i + 1)
                    .is_some_and(|next| next["journal_n"].as_u64() == Some(n))
                {
                    continue;
                }
            }
            self.frame(event);
        }
        self.ink = render::Ink::default();
        // A historical suspension may have been settled since it occurred.
        self.recovery_ui = crate::recovery::Recovery::from_snapshot(result, self.latest_turn());
        self.running = result["running"]
            .as_bool()
            .unwrap_or(result["session"]["running"] == true);
        // A live provider request on a running chat is not an interruption.
        self.recovery =
            result["recovery_required"] == true && !(self.recovery_ui.folderless && self.running);
        if !self.running {
            self.finish_pending();
        }
        self.pending_gates = result["pending_gates"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|gate| gate_id(gate).to_owned())
            .collect();
    }

    fn finish_pending(&mut self) {
        self.streaming = None;
        for i in self.activities.values() {
            if let Row::Activity(item) = &mut self.rows[*i] {
                if item.status == Status::Pending {
                    item.status = Status::Unverified;
                }
            }
        }
    }

    pub fn frame(&mut self, event: &Value) {
        if self.session.is_empty() || event["session"].as_str() != Some(&self.session) {
            return;
        }
        let kind = field(event, "event");
        let turn = event["turn_id"].as_str();
        if kind != "turn_start" && self.turn.as_deref().zip(turn).is_some_and(|(t, u)| t != u) {
            return;
        }
        if let Some(id) = event["event_id"].as_str() {
            if !self.seen.insert(id.into()) {
                return;
            }
        }
        let text = field(event, "text");
        match kind {
            "resync_required" => self.resync = true,
            "turn_start" => {
                if turn.is_some() && self.turn.as_deref() == turn {
                    return;
                }
                self.finish_pending();
                self.activities.clear();
                self.summaries.clear();
                self.turn = turn.map(str::to_owned);
                self.turn_start = self.rows.len();
                // Keep anonymous boundaries too, so no search can land in a
                // neighboring turn. Rows retain their positions across commits.
                self.turn_starts
                    .push((turn.unwrap_or_default().into(), self.turn_start));
                self.ended = false;
                self.running = true;
            }
            "approve_request" | "ask_request" => {
                self.pending_gates.insert(gate_id(event).into());
            }
            "approve_response" | "ask_response" => {
                self.pending_gates.remove(gate_id(event));
            }
            "error" => {
                let detail = event["message"]
                    .as_str()
                    .or_else(|| event["error"].as_str())
                    .unwrap_or(tr("The daemon reported an error."));
                self.rows.push(Row::Error(detail.into()));
                if event["terminal"] == true {
                    self.running = false;
                    self.ended = true;
                    self.finish_pending();
                }
            }
            "turn_end" | "turn_suspend" => {
                if kind == "turn_end" {
                    if let Some(id) = self.turn.as_ref().filter(|s| !s.is_empty()) {
                        let rows = &self.rows[self.turn_start..];
                        let prompt = rows.iter().position(|row| matches!(row, Row::User(_)));
                        let reply = rows
                            .iter()
                            .rposition(|row| matches!(row,Row::Assistant(s) if !s.is_empty()));
                        for i in [prompt, reply].into_iter().flatten() {
                            self.branch_points.insert(self.turn_start + i, id.clone());
                        }
                    }
                }
                self.running = false;
                self.ended = true;
                self.finish_pending();
                self.pending_gates.clear();
                if kind == "turn_suspend" {
                    self.recovery = true;
                } else {
                    let reason = field(event, "reason");
                    match reason {
                        "done" => {}
                        "interrupted" | "cancelled" => {
                            self.rows.push(Row::Note(tr("Stopped").into()))
                        }
                        "budget" => self.rows.push(Row::Note(tr("Turn limit reached").into())),
                        "unverified" => self.rows.push(Row::Note(tr("Kepik could not verify the reported result. Check it before relying on it.").into())),
                        _ if matches!(self.rows.last(), Some(Row::Error(_))) => {}
                        "" => self
                            .rows
                            .push(Row::Note(tr("Turn ended without a reason").into())),
                        other => self
                            .rows
                            .push(Row::Error(format!("{} · {other}", tr("Turn ended")))),
                    }
                }
            }
            _ if self.ended => {}
            "user" | "user_accepted" => {
                self.record_message(event, self.rows.len());
                self.rows.push(Row::User(text.into()));
            }
            "provider_request" => self.streaming = None,
            "thinking" | "stream_thinking" => self.summary(event),
            "assistant_delta" | "text" if !text.is_empty() => {
                // A summary may be interleaved with text from the same
                // request. Keep that iteration in one replaceable segment.
                if self.streaming.is_some_and(|i| {
                    self.rows[i + 1..]
                        .iter()
                        .any(|row| !matches!(row, Row::Summary { .. }))
                }) {
                    self.streaming = None;
                }
                if let Some(Row::Assistant(s)) = self.streaming.map(|i| &mut self.rows[i]) {
                    self.ink.arrive(s.len(), text.len());
                    s.push_str(text);
                } else {
                    self.ink.arrive(0, text.len());
                    self.streaming = Some(self.rows.len());
                    self.rows.push(Row::Assistant(text.into()));
                }
            }
            "assistant" if !text.is_empty() => {
                // Journal commits contain only one provider iteration.
                let row = if let Some(i) = self.streaming.take() {
                    self.rows[i] = Row::Assistant(text.into());
                    i
                } else {
                    self.rows.push(Row::Assistant(text.into()));
                    self.rows.len() - 1
                };
                self.record_message(event, row);
            }
            "assistant_committed" if !text.is_empty() => self.commit_turn(text),
            "action" | "tool" | "tool_result" | "result" => self.activity(event, false),
            "subagent_spawn" | "subagent_finish" | "subagent_terminal" => {
                self.activity(event, true)
            }
            "note" if !text.is_empty() => self.rows.push(Row::Note(text.into())),
            _ => {}
        }
    }

    fn record_message(&mut self, event: &Value, row: usize) {
        if let (Some(n), Some(turn)) = (event["journal_n"].as_u64(), event["turn_id"].as_str()) {
            if self.turn.as_deref() == Some(turn) {
                self.message_rows.insert(n, row);
            }
        }
    }

    fn summary(&mut self, event: &Value) {
        // The journal spool nests its payload. Never project raw assistant
        // thinking, signatures or unmarked deltas into the transcript.
        let payload = event.get("payload").unwrap_or(event);
        let id = field(payload, "response_id");
        let text = field(payload, "text");
        if payload["summary"] != true
            || id.trim().is_empty()
            || text.is_empty()
            || self
                .turn
                .as_deref()
                .zip(payload["turn_id"].as_str())
                .is_some_and(|(t, u)| t != u)
        {
            return;
        }
        if let Some(&i) = self.summaries.get(id) {
            if let Row::Summary { text: s, .. } = &mut self.rows[i] {
                s.push_str(text);
            }
        } else if !text.trim().is_empty() {
            self.summaries.insert(id.into(), self.rows.len());
            self.rows.push(Row::Summary {
                text: text.into(),
                open: false,
            });
        }
    }

    /// A live commit covers the *whole* turn, including prose before tool calls.
    /// Keep each segment at its original position when replacing streamed text.
    fn commit_turn(&mut self, text: &str) {
        let mut remaining = text;
        let mut replace_from = self.streaming.take();
        for (index, row) in self.rows.iter().enumerate().skip(self.turn_start) {
            if Some(index) == replace_from {
                break;
            }
            if let Row::Assistant(segment) = row {
                if let Some(rest) = remaining.strip_prefix(segment.as_str()) {
                    remaining = rest;
                } else {
                    replace_from = Some(index);
                    break;
                }
            }
        }
        if let Some(index) = replace_from {
            for row in &mut self.rows[index..] {
                if let Row::Assistant(s) = row {
                    s.clear();
                }
            }
            self.rows[index] = Row::Assistant(remaining.into());
        } else if !remaining.is_empty() {
            self.rows.push(Row::Assistant(remaining.into()));
        }
    }

    fn activity(&mut self, event: &Value, agent: bool) {
        let kind = field(event, "event");
        let id = field(event, if agent { "handle" } else { "call_id" });
        let key = (agent, id.to_owned());
        let index = *self.activities.entry(key).or_insert_with(|| {
            let label = if agent {
                tr("Sub-agent")
            } else {
                event["tool"]
                    .as_str()
                    .or_else(|| event["name"].as_str())
                    .unwrap_or(tr("Tool"))
            };
            let index = self.rows.len();
            self.rows.push(Row::Activity(Activity {
                label: label.into(),
                target: String::new(),
                status: Status::Pending,
                output: String::new(),
                receipt: None,
                open: self.options.expand_tools,
            }));
            index
        });
        let Row::Activity(item) = &mut self.rows[index] else {
            return;
        };
        if matches!(kind, "tool" | "action" | "subagent_spawn") {
            let target = if agent {
                event["task"].as_str().unwrap_or(id)
            } else {
                ["path", "pattern", "cmd", "command", "query"]
                    .iter()
                    .find_map(|k| event["arguments"][*k].as_str())
                    .unwrap_or_default()
            };
            item.target = target.lines().next().unwrap_or_default().into();
            return;
        }
        // Never upgrade a refused or inconclusive result using a later spool copy.
        if matches!(item.status, Status::Refused | Status::Unverified) {
            return;
        }
        item.status = Status::from_result(event, agent);
        if id.is_empty() {
            item.status = Status::Unverified;
        }
        item.output = event["text"]
            .as_str()
            .or_else(|| event["error"].as_str())
            .unwrap_or_default()
            .into();
        item.receipt = event["receipt_id"].as_str().map(str::to_owned).or_else(|| {
            (kind == "tool_result")
                .then(|| event["journal_n"].as_u64().map(|n| format!("ev:{n}")))
                .flatten()
        });
    }
}

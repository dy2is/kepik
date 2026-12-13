//! Project the daemon's transcript without opening local journals or calling providers.
use crate::tr;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

mod render;
#[cfg(test)]
mod tests;

#[derive(Default)]
pub struct Conversation {
    session: String,
    turn: Option<String>,
    turn_start: usize,
    running: bool,
    ended: bool,
    view_only: bool,
    recovery: bool,
    resync: bool,
    pending_gates: HashSet<String>,
    seen: HashSet<String>,
    rows: Vec<Row>,
    activities: HashMap<(bool, String), usize>,
    streaming: Option<usize>,
    jump: bool,
}

enum Row {
    User(String),
    Assistant(String),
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
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && !self.running && !self.blocked()
    }

    pub fn busy(&self) -> bool {
        self.running
    }

    /// A disconnected client has no evidence for the state of pending work.
    /// A fresh attach will reconcile outcomes from the daemon.
    pub fn offline(&mut self) {
        self.running = false;
        self.resync = !self.session.is_empty();
        self.finish_pending();
    }

    pub fn blocked(&self) -> bool {
        self.blocked_reason().is_some()
    }

    pub fn blocked_reason(&self) -> Option<&'static str> {
        if self.resync {
            Some(tr(
                "Updates were lost. Reconnect to load the latest session state.",
            ))
        } else if self.recovery {
            Some(tr("This session needs review. Open it in the terminal and run /recover before continuing."))
        } else if self.view_only {
            Some(tr(
                "This session is view-only. Start a new conversation to send a message.",
            ))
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
            ..Self::default()
        };
        let mut events: Vec<_> = ["replay", "live_tail"]
            .into_iter()
            .filter_map(|k| result[k].as_array())
            .flatten()
            .collect();
        events.sort_by_key(|event| event["journal_n"].as_u64().unwrap_or(u64::MAX));
        for event in events {
            self.frame(event);
        }
        // A historical suspension may have been settled since it occurred.
        self.recovery = result["recovery_required"] == true;
        self.running = result["running"]
            .as_bool()
            .unwrap_or(result["session"]["running"] == true);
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
                self.turn = turn.map(str::to_owned);
                self.turn_start = self.rows.len();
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
                    self.finish_pending();
                }
            }
            "turn_end" | "turn_suspend" => {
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
            "user" | "user_accepted" => self.rows.push(Row::User(text.into())),
            "provider_request" => self.streaming = None,
            "assistant_delta" | "text" if !text.is_empty() => {
                if self.streaming.is_some_and(|i| self.rows.len() != i + 1) {
                    self.streaming = None;
                }
                if let Some(Row::Assistant(s)) = self.streaming.map(|i| &mut self.rows[i]) {
                    s.push_str(text);
                } else {
                    self.streaming = Some(self.rows.len());
                    self.rows.push(Row::Assistant(text.into()));
                }
            }
            "assistant" => {
                // Journal commits contain only one provider iteration.
                if let Some(i) = self.streaming.take() {
                    self.rows[i] = Row::Assistant(text.into());
                } else if !text.is_empty() {
                    self.rows.push(Row::Assistant(text.into()));
                }
            }
            "assistant_committed" => self.commit_turn(text),
            "action" | "tool" | "tool_result" | "result" => self.activity(event, false),
            "subagent_spawn" | "subagent_finish" | "subagent_terminal" => {
                self.activity(event, true)
            }
            "note" if !text.is_empty() => self.rows.push(Row::Note(text.into())),
            _ => {}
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
                open: false,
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

use super::*;
use crate::design::Theme;

pub(crate) struct Agent {
    pub name: String,
    pub handle: String,
    pub session: String,
    pub objective: String,
    pub active_tool: String,
    // A read-only viewer does not imply a read-only worker. Older
    // journals may not describe the worker's file access at all.
    can_edit_files: Option<bool>,
    row: usize,
}

impl Agent {
    pub fn file_access_label(&self) -> Option<&'static str> {
        self.can_edit_files.map(|can_edit| {
            if can_edit {
                tr("Agent can edit files")
            } else {
                tr("Agent has read-only file access")
            }
        })
    }

    /// The hover text, with the handle that the row does not show.
    pub fn hint(&self, status: &str) -> String {
        format!(
            "{} · {status}\n{}\n{}",
            self.name, self.objective, self.handle
        )
    }

    pub fn task_description(&self) -> String {
        let task = self.objective.lines().next().unwrap_or_default();
        task.chars().take(180).collect()
    }
}

impl Conversation {
    pub fn child(objective: &str) -> Self {
        Self {
            assignment: (!objective.trim().is_empty()).then(|| objective.to_owned()),
            ..Self::default()
        }
    }

    // The durable cursor advances over spool entries too. The uncommitted
    // text is a replaceable snapshot, never part of the durable rows.
    pub fn thread_page(&mut self, child: &str, page: &Value, done: bool) {
        if self.session.is_empty() {
            self.session = child.into();
        }
        for event in page["replay"].as_array().into_iter().flatten() {
            self.frame(event);
        }
        self.thread_tail.clear();
        self.running = !done;
        if done {
            self.finish_pending();
            if page["recovery_required"] == true {
                self.rows.push(Row::Note(tr("Turn interrupted").into()));
            }
        } else {
            for delta in page["live_tail"].as_array().into_iter().flatten() {
                if delta["session"] == self.session && delta["event"] == "text" {
                    self.thread_tail.push_str(field(delta, "text"));
                }
            }
        }
    }

    pub fn agents(&self) -> &[Agent] {
        &self.agents
    }

    pub fn session_id(&self) -> &str {
        &self.session
    }

    fn agent_status(&self, ordinal: usize) -> Status {
        match &self.rows[self.agents[ordinal].row] {
            Row::Activity(item) => item.status,
            _ => unreachable!("agent links are created on activity rows"),
        }
    }

    pub fn active(&self, ordinal: usize) -> bool {
        self.agent_status(ordinal) == Status::Pending && self.running
    }

    pub fn agent_style(
        &self,
        ordinal: usize,
        t: Theme,
    ) -> (&'static str, &'static str, egui::Color32) {
        self.agent_status(ordinal).style(t)
    }

    // The provider's tool call and the engine's handle describe the same work.
    // Older journals serialized spawns, without recording the call id.
    pub(super) fn link_spawn(&mut self, event: &Value, key: &(bool, String)) {
        if key.1.is_empty()
            || self.activities.contains_key(key)
            || event["event"] != "subagent_spawn"
        {
            return;
        }
        let call = field(event, "call_id");
        if call.is_empty() {
            if let Some(i) = (self.turn_start..self.rows.len()).find(|&i|
                matches!(&self.rows[i], Row::Activity(a) if a.label == "spawn" && a.agent.is_none() && a.status == Status::Pending)
            ) {
                self.activities.insert(key.clone(), i);
            }
        } else {
            let call_key = (false, call.to_owned());
            if let Some(&i) = self.activities.get(&call_key) {
                if matches!(&self.rows[i], Row::Activity(a) if a.label == "spawn" && a.agent.is_none())
                {
                    self.activities.insert(key.clone(), i);
                }
            } else {
                // activity() allocates this row immediately, even when the
                // lifecycle event reaches the UI first.
                self.activities.insert(call_key, self.rows.len());
            }
        }
    }

    pub(super) fn register_agent(&mut self, event: &Value, row: usize) {
        let Row::Activity(item) = &mut self.rows[row] else {
            return;
        };
        let session = event["child_session_id"]
            .as_str()
            .unwrap_or_else(|| field(event, "session_id"));
        let handle = field(event, "handle");
        if item.agent.is_some()
            || session.is_empty()
            || session == self.session
            || handle.is_empty()
        {
            return;
        }
        let ordinal = self.agents.len();
        let name = event["name"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| kepik_types::subagent_name(&self.session, ordinal));
        let objective = ["objective", "task"]
            .iter()
            .filter_map(|k| event[*k].as_str())
            .find(|s| !s.trim().is_empty())
            .unwrap_or(&item.target);
        self.agents.push(Agent {
            name,
            session: session.to_owned(),
            handle: handle.to_owned(),
            objective: objective.to_owned(),
            active_tool: String::new(),
            can_edit_files: match field(event, "mode") {
                "ro" => Some(false),
                "rw" => Some(true),
                _ => None,
            },
            row,
        });
        item.label = "spawn".to_owned();
        item.agent = Some(ordinal);
        if item.status == Status::Started {
            item.status = Status::Pending;
        }
    }

    pub(super) fn progress(&mut self, event: &Value) {
        let Some(&row) = self
            .activities
            .get(&(true, field(event, "handle").to_owned()))
        else {
            return;
        };
        if let Row::Activity(Activity {
            agent: Some(i),
            status: Status::Pending,
            ..
        }) = &self.rows[row]
        {
            let tool = field(event, "active_tool");
            if self.agents[*i].active_tool != tool {
                self.agents[*i].active_tool = tool.to_owned();
                self.layout_cache.invalidate_from(row);
            }
        }
    }

    pub(super) fn exchange(&mut self, event: &Value) {
        let e = event.get("payload").unwrap_or(event);
        if let Some(note) = tools::collected(&self.agents, e) {
            self.rows.push(Row::Note(note));
            return;
        }
        let (from, to, text) = (field(e, "from_name"), field(e, "to_name"), field(e, "text"));
        if !from.is_empty() && !to.is_empty() && !text.trim().is_empty() {
            self.rows.push(Row::Exchange {
                from: from.into(),
                to: to.into(),
                text: text.into(),
            });
        }
    }
}

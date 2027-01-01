//! The reasoning of one model request: what may be shown, for how long the
//! model thought, and whether its block is unfolded.
use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReasoningView {
    /// Open while the model thinks, folded once the answer or a tool starts.
    #[default]
    Auto,
    Open,
    Folded,
}

#[derive(Default)]
pub(super) struct Reasoning {
    pub id: String,
    /// The model's own reasoning, as opposed to a summary of it.
    pub raw: bool,
    pub elapsed_ms: Option<u64>,
    /// Set by a click on this block. It wins over the preference.
    pub choice: Option<bool>,
    pub body: render::Chunks,
}

/// Choices made in one session, by request ID.
#[derive(Default)]
pub(super) struct Folds {
    session: String,
    known: HashMap<String, bool>,
    new: Vec<(String, bool)>,
}

impl Folds {
    pub fn keep(self, session: &str) -> Self {
        if self.session == session {
            self
        } else {
            Self {
                session: session.to_owned(),
                ..Self::default()
            }
        }
    }

    pub fn record(&mut self, id: &str, open: bool) {
        self.known.insert(id.to_owned(), open);
        self.new.push((id.to_owned(), open));
    }
}

/// Below one second there is nothing worth saying.
pub(super) fn duration(ms: Option<u64>) -> Option<String> {
    let seconds = ms? / 1000;
    match (seconds / 60, seconds % 60) {
        (0, 0) => None,
        (0, s) => Some(format!("{s} s")),
        (m, 0) => Some(format!("{m} min")),
        (m, s) => Some(format!("{m} min {s} s")),
    }
}

/// What the header paints, and the name a screen reader gets.
pub(super) struct Title {
    pub text: String,
    /// Painted beside the title. While the model thinks it changes too often
    /// to belong to the accessible name.
    pub time: Option<String>,
    pub name: String,
}

impl Reasoning {
    pub fn title(&self, live: bool) -> Title {
        let time = duration(self.elapsed_ms);
        match (self.raw, live, time) {
            (true, false, Some(time)) => {
                let text = format!("{} {time}", tr("Reasoned for"));
                Title {
                    name: text.clone(),
                    text,
                    time: None,
                }
            }
            (true, _, time) => Title {
                text: tr("Reasoning").into(),
                name: tr("Reasoning").into(),
                time,
            },
            (false, live, time) => {
                let text = tr("Reasoning summary");
                Title {
                    text: text.into(),
                    name: match time.as_ref().filter(|_| !live) {
                        Some(time) => format!("{text} · {time}"),
                        None => text.into(),
                    },
                    time,
                }
            }
        }
    }

    fn opened(&self, view: ReasoningView, live: bool) -> bool {
        self.choice.unwrap_or(match view {
            ReasoningView::Auto => live,
            ReasoningView::Open => true,
            ReasoningView::Folded => false,
        })
    }
}

/// Frames after which the model is no longer thinking. No frame says so.
pub(super) fn ends_reasoning(kind: &str, text: &str) -> bool {
    match kind {
        "assistant" | "assistant_delta" | "assistant_committed" | "text" => !text.is_empty(),
        _ => matches!(
            kind,
            "turn_start"
                | "turn_end"
                | "turn_suspend"
                | "error"
                | "provider_request"
                | "provider_done"
                | "provider_error"
                | "provider_cancelled"
                | "action"
                | "tool"
                | "tool_result"
                | "result"
                | "subagent_spawn"
        ),
    }
}

impl Conversation {
    pub(crate) fn set_reasoning_view(&mut self, view: ReasoningView) {
        if self.options.view == view {
            return;
        }
        self.options.view = view;
        self.ended_reasoning.clear();
        for (i, row) in self.rows.iter_mut().enumerate() {
            if let Row::Summary { open, note, .. } = row {
                *open = note.opened(view, self.thinking == Some(i));
            }
        }
        self.layout_cache.clear();
    }

    /// Hand over the choices saved for `session`, before its rows are built.
    pub(crate) fn restore_folds(&mut self, session: &str, choices: &[(String, bool)]) {
        self.folds = Folds {
            session: session.to_owned(),
            known: choices.iter().cloned().collect(),
            new: Vec::new(),
        };
    }

    /// Choices made since the last call. Only a click adds one.
    pub(crate) fn take_new_folds(&mut self) -> Vec<(String, bool)> {
        std::mem::take(&mut self.folds.new)
    }

    pub(super) fn reasoning(&mut self, event: &Value) {
        // The journal spool nests its payload. Signatures, encrypted items and
        // unmarked thinking never reach the transcript.
        let payload = event.get("payload").unwrap_or(event);
        let id = field(payload, "response_id");
        let text = field(payload, "text");
        let raw = payload["summary"] == false && payload["reasoning"] == "raw";
        if !(raw || payload["summary"] == true)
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
        let elapsed = payload["elapsed_ms"].as_u64();
        let key = (raw, id.to_owned());
        if let Some(&i) = self.summaries.get(&key) {
            let Row::Summary {
                text: s,
                open,
                note,
            } = &mut self.rows[i]
            else {
                return;
            };
            if self.thinking == Some(i) {
                self.reasoning_ink.arrive(s.len(), text.len());
            }
            s.push_str(text);
            note.elapsed_ms = note.elapsed_ms.max(elapsed);
            // A reader further up is not moved, and costs no layout below.
            // The row is measured again when it comes back into view.
            if *open && self.options.reasoning && !self.show_latest {
                self.pinned_rows.insert(i);
            }
        } else if !text.trim().is_empty() {
            self.end_reasoning();
            let i = self.rows.len();
            let live = self.running && !self.ended;
            if live {
                self.thinking = Some(i);
                self.reasoning_ink.arrive(0, text.len());
            }
            let note = Reasoning {
                id: id.to_owned(),
                raw,
                elapsed_ms: elapsed,
                choice: self.folds.known.get(id).copied(),
                ..Default::default()
            };
            self.summaries.insert(key, i);
            self.rows.push(Row::Summary {
                text: text.into(),
                open: note.opened(self.options.view, live),
                note,
            });
        }
    }

    pub(super) fn end_reasoning(&mut self) {
        let Some(i) = self.thinking.take() else {
            return;
        };
        self.pinned_rows.insert(i);
        self.ended_reasoning.push(i);
        self.settle_reasoning();
    }

    /// Fold finished blocks, unless the person has scrolled up. They may be
    /// reading one, so wait until they return to the end.
    pub(super) fn settle_reasoning(&mut self) {
        if self.show_latest {
            return;
        }
        for i in std::mem::take(&mut self.ended_reasoning) {
            if let Some(Row::Summary { open, note, .. }) = self.rows.get_mut(i) {
                *open = note.opened(self.options.view, false);
                self.pinned_rows.insert(i);
            }
        }
    }
}

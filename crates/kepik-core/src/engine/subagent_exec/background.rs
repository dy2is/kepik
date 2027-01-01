//! Children that run beside their parent. All of them are futures polled from
//! the parent's own task, so only the parent writes its journal and emits live
//! events. Nothing here holds the parent back except an explicit wait.
use super::*;
use crate::steering::SharedSteeringPort;
use futures_util::{future::BoxFuture, stream::FuturesUnordered, Stream};
use std::collections::BTreeMap;
use std::future::{poll_fn, Future};
use std::pin::Pin;
use std::task::{Context, Poll};

type Update = (&'static str, Value, EngineEvent);
type Run = BoxFuture<'static, Result<ToolResult, EngineError>>;
type Emit<'a> = dyn FnMut(EngineEvent) + Send + 'a;

/// Characters of report text one collection may add to the parent's context.
/// Reports beyond it stay available for the next call.
const REPORTS_PER_COLLECTION: usize = 80_000;
const MESSAGE_POLL: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(in crate::engine) struct Children {
    runs: FuturesUnordered<Run>,
    updates: Arc<Mutex<Vec<Update>>>,
    /// `None` while the child runs.
    reports: BTreeMap<String, Option<ToolResult>>,
    delivered: BTreeSet<String>,
    writers: BTreeMap<String, String>,
    failure: Option<EngineError>,
    stop: TurnCancellation,
    pub(in crate::engine) deadline: Option<tokio::time::Instant>,
    pub(in crate::engine) pool: Option<super::super::budget::ChildRequests>,
}

/// Resolves once a user message can be claimed. A port error is left for the
/// next steering seam, which reports it with its own context.
async fn message_waiting(port: &SharedSteeringPort) {
    while !matches!(port.has_pending().await, Ok(true)) {
        tokio::time::sleep(MESSAGE_POLL).await;
    }
}

fn handle_of(result: &ToolResult) -> String {
    result.meta["subagent_handle"]
        .as_str()
        .expect("child handle")
        .to_owned()
}

impl Children {
    pub(in crate::engine) fn new(
        pool: Option<super::super::budget::ChildRequests>,
        capacity: Option<u32>,
    ) -> Self {
        Self {
            pool: pool.or_else(|| capacity.map(super::super::budget::ChildRequests::new)),
            ..Default::default()
        }
    }

    /// Reports recorded by an earlier turn. An owed report reaches the parent
    /// like any other; the rest are served only when asked for by id.
    pub(in crate::engine) fn restore(&mut self, reports: Vec<ToolResult>, owed: bool) {
        for mut report in reports {
            crate::tools::redact::serve_tool_result(&mut report);
            let id = handle_of(&report);
            if !owed {
                self.delivered.insert(id.clone());
            }
            self.reports.insert(id, Some(report));
        }
    }

    pub(super) fn launch(&mut self, child: Box<Child>, cancel: TurnCancellation) -> ToolResult {
        let id = child.handle.clone();
        let mut receipt = ToolResult::new(
            &child.envelope,
            ToolStatus::Succeeded,
            true,
            json!({
                "id": id, "name": child.name, "status": "started",
                "next": "Runs in the background. Continue other work. Call wait_agent when you need the report.",
            })
            .to_string(),
        );
        receipt.meta =
            json!({"subagent_handle":id,"child_session_id":child.child_sid,"launched":true});
        if child.engine.effective_effects_scope().admits_name("write") {
            self.writers.insert(id.clone(), child.name.clone());
        }
        self.delivered.remove(&id);
        self.reports.insert(id, None);
        let updates = self.updates.clone();
        let stop = self.stop.clone();
        let deadline = self.deadline;
        self.runs.push(Box::pin(async move {
            let mut publish = move |kind, row, event| {
                updates.lock().unwrap().push((kind, row, event));
                Ok(())
            };
            let mut run = Box::pin(child.run(&stop, &mut publish));
            let expired = async {
                if let Some(at) = deadline {
                    tokio::time::sleep_until(at).await;
                } else {
                    std::future::pending::<()>().await;
                }
            };
            tokio::select! {
                biased;
                _ = cancel.message_cancelled() => stop.request_now(),
                _ = expired => stop.request_now(),
                result = &mut run => return result,
            };
            run.await
        }));
        receipt
    }

    /// Names of the children that may be changing files right now.
    pub(in crate::engine) fn writers(&self) -> Vec<String> {
        self.writers
            .iter()
            .map(|(id, name)| format!("{name} ({id})"))
            .collect()
    }

    fn advance(&mut self, cx: &mut Context<'_>) {
        while let Poll::Ready(Some(result)) = Pin::new(&mut self.runs).poll_next(cx) {
            match result {
                Ok(mut result) => {
                    crate::tools::redact::serve_tool_result(&mut result);
                    let id = handle_of(&result);
                    self.writers.remove(&id);
                    self.reports.insert(id, Some(result));
                }
                Err(error) => {
                    self.failure.get_or_insert(error);
                }
            }
        }
    }

    fn poll(
        &mut self,
        cx: &mut Context<'_>,
        journal: &mut SessionJournal,
        emit: &mut Emit<'_>,
    ) -> Result<(), EngineError> {
        self.advance(cx);
        let updates = std::mem::take(&mut *self.updates.lock().unwrap());
        for (kind, row, event) in updates {
            journal.emit(kind, row)?;
            emit(event);
        }
        self.failure.take().map_or(Ok(()), Err)
    }

    pub(in crate::engine) async fn drive<F: Future>(
        &mut self,
        journal: &mut SessionJournal,
        emit: &mut Emit<'_>,
        future: F,
    ) -> Result<F::Output, EngineError> {
        tokio::pin!(future);
        poll_fn(|cx| {
            self.poll(cx, journal, emit)?;
            future.as_mut().poll(cx).map(Ok)
        })
        .await
    }

    /// Like `drive` for a parent operation that owns the journal. Progress is
    /// recorded at the next `drive`, `wait` or `shutdown`.
    pub(in crate::engine) async fn keep_running<F: Future>(&mut self, future: F) -> F::Output {
        tokio::pin!(future);
        poll_fn(|cx| {
            self.advance(cx);
            future.as_mut().poll(cx)
        })
        .await
    }

    pub(in crate::engine) async fn join(
        &mut self,
        journal: &mut SessionJournal,
        emit: &mut Emit<'_>,
        ids: Option<&[String]>,
    ) -> Result<(), EngineError> {
        poll_fn(|cx| {
            self.poll(cx, journal, emit)?;
            if self.runs.is_empty()
                || ids.is_some_and(|ids| ids.iter().all(|id| self.reports[id].is_some()))
            {
                Poll::Ready(Ok(()))
            } else {
                Poll::Pending
            }
        })
        .await
    }

    pub(in crate::engine) async fn shutdown(
        &mut self,
        journal: &mut SessionJournal,
        emit: &mut Emit<'_>,
    ) -> Result<(), EngineError> {
        self.stop.request_now();
        self.join(journal, emit, None).await
    }

    /// The user withdrew delegation. Hand over what is already finished, then
    /// stop the rest.
    pub(in crate::engine) async fn withdraw(
        &mut self,
        engine: &mut super::super::Engine,
        turn: &str,
        emit: &mut Emit<'_>,
    ) -> Result<(), EngineError> {
        loop {
            let ready: Vec<_> = self
                .outstanding()
                .into_iter()
                .filter(|id| self.reports[id].is_some())
                .collect();
            if ready.is_empty() {
                break;
            }
            self.hand_over(engine, turn, emit, &ready)?;
        }
        self.shutdown(&mut engine.journal, emit).await?;
        self.reports.clear();
        self.delivered.clear();
        Ok(())
    }

    /// Children whose report has not reached the parent, in launch order.
    pub(in crate::engine) fn outstanding(&self) -> Vec<String> {
        let mut ids: Vec<_> = self
            .reports
            .keys()
            .filter(|id| !self.delivered.contains(*id))
            .cloned()
            .collect();
        ids.sort_by_key(|id| (id.len(), id.clone()));
        ids
    }

    fn collect(&mut self, ids: &[String]) -> Value {
        let mut room = REPORTS_PER_COLLECTION;
        let mut ready = vec![];
        let mut pending = vec![];
        let mut more = vec![];
        for id in ids {
            let Some(report) = &self.reports[id] else {
                pending.push(id);
                continue;
            };
            let size = report.text.chars().count();
            if !more.is_empty() || (!ready.is_empty() && size > room) {
                more.push(id);
                continue;
            }
            room = room.saturating_sub(size);
            self.delivered.insert(id.clone());
            ready.push(json!({
                "id": id, "name": report.meta["name"], "status": report.status, "text": report.text,
            }));
        }
        let mut value = json!({"reports":ready,"pending":pending});
        if !more.is_empty() {
            value["more"] = json!(more);
            value["next"] = json!("Call wait_agent again for the finished reports listed in more.");
        }
        value
    }

    fn selection(&self, args: &Value) -> Option<(Vec<String>, Option<Duration>)> {
        if args
            .as_object()?
            .keys()
            .any(|k| !matches!(k.as_str(), "id" | "ids" | "timeout_ms"))
        {
            return None;
        }
        let timeout = match args.get("timeout_ms") {
            Some(n) => Some(Duration::from_millis(
                n.as_u64().filter(|v| (1..=300000).contains(v))?,
            )),
            None => None,
        };
        let ids = match (args.get("id"), args.get("ids")) {
            (Some(id), None) => vec![id.as_str()?.to_owned()],
            (None, Some(ids)) => ids
                .as_array()
                .filter(|ids| !ids.is_empty())?
                .iter()
                .map(|id| id.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()?,
            (None, None) => self.outstanding(),
            _ => return None,
        };
        let mut seen = BTreeSet::new();
        if ids
            .iter()
            .any(|id| !self.reports.contains_key(id) || !seen.insert(id))
        {
            return None;
        }
        Some((ids, timeout))
    }

    pub(in crate::engine) async fn wait(
        &mut self,
        journal: &mut SessionJournal,
        emit: &mut Emit<'_>,
        call: &ToolCall,
        cancel: &TurnCancellation,
        messages: &SharedSteeringPort,
    ) -> Result<ToolResult, EngineError> {
        let envelope = ToolCallEnvelope::from_provider(call, "");
        let Some((ids, timeout)) = self.selection(&call.arguments) else {
            return Ok(ToolResult::rejected(&envelope,ToolErrorKind::Constraint,"Use one known id, distinct ids, or no id for every report not yet collected. timeout_ms must be 1..300000."));
        };
        let timer = async {
            if let Some(duration) = timeout {
                tokio::time::sleep(duration).await
            } else {
                std::future::pending::<()>().await
            }
        };
        let state = tokio::select! {
            biased;
            _ = cancel.message_cancelled() => "cancelled",
            done = self.join(journal,emit,Some(&ids)) => {done?; "ready"},
            _ = message_waiting(messages) => "user_message",
            _ = timer => "timeout",
        };
        let mut value = self.collect(&ids);
        value["state"] = json!(state);
        let status = if state == "cancelled" {
            ToolStatus::Aborted
        } else {
            ToolStatus::Succeeded
        };
        Ok(ToolResult::new(&envelope, status, true, value.to_string()))
    }

    /// Before the final answer, bring in every report the parent never asked
    /// for. Returns false when a user message ended the wait early.
    pub(in crate::engine) async fn deliver(
        &mut self,
        engine: &mut super::super::Engine,
        turn: &str,
        emit: &mut Emit<'_>,
        listen: bool,
    ) -> Result<bool, EngineError> {
        let ids = self.outstanding();
        let messages = engine.steering_port.clone();
        let complete = tokio::select! {
            biased;
            done = self.join(&mut engine.journal, emit, Some(&ids)) => {done?; true},
            _ = message_waiting(&messages), if listen => false,
        };
        self.hand_over(engine, turn, emit, &ids)?;
        Ok(complete)
    }

    /// The journal row keeps the reports for replay into the model's context.
    /// Clients only need to know which ones arrived.
    fn hand_over(
        &mut self,
        engine: &mut super::super::Engine,
        turn: &str,
        emit: &mut Emit<'_>,
        ids: &[String],
    ) -> Result<(), EngineError> {
        let value = self.collect(ids);
        let field = |key: &str| -> Vec<String> {
            value["reports"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|report| report[key].as_str().map(str::to_owned))
                .collect()
        };
        let (ids, names) = (field("id"), field("name"));
        if ids.is_empty() {
            return Ok(());
        }
        let text = value.to_string();
        engine.journal.emit(
            "subagent_message",
            json!({
                "source":"collected","direction":"received","from_name":"wait_agent",
                "ids":ids,"names":names,"text":text,"turn_id":turn,
            }),
        )?;
        emit(EngineEvent::SubagentReports { ids, names });
        engine.messages.push(crate::provider::ChatMessage {
            role: "user".into(),
            content: super::super::subagent_messages::quoted("wait_agent", &text),
            ..Default::default()
        });
        Ok(())
    }
}

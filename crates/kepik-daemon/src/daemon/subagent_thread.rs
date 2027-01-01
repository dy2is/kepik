//! A read-only child transcript on the socket already following the parent.
//! No attach, actor, recovery, gate reconstruction or stream subscription.

use super::*;
use crate::wire::{public_reasoning, set_unverified_outcome};
use kepik_core::journal::JournalEvent;

pub(super) fn is_child(id: &str, meta: &Map<String, Value>) -> bool {
    if meta.get("subagent") == Some(&Value::Bool(true))
        || meta.get("subagent_handle").is_some_and(Value::is_string)
    {
        return true;
    }
    // Before the marker, engine children used the (possibly truncated)
    // parent id, a turn and an ordinal. Ordinary forks also have a parent.
    meta.get("parent")
        .and_then(Value::as_str)
        .is_some_and(|parent| {
            let prefix: String = parent.chars().take(48).collect();
            id.strip_prefix(&prefix)
                .and_then(|tail| tail.strip_prefix("-sub-"))
                .and_then(|tail| tail.rsplit_once('-'))
                .is_some_and(|(turn, ordinal)| !turn.is_empty() && ordinal.parse::<usize>().is_ok())
        })
}

pub(super) fn child_id(row: &JournalEvent) -> Option<&str> {
    if row.kind()? != "subagent_spawn" {
        return None;
    }
    let id = row
        .get("child_session_id")
        .or_else(|| row.get("session_id"))?
        .as_str()?;
    // The operator swarm RPC stores the parent in session_id. It does not
    // grant authority to follow a client-supplied child_session_id.
    (!id.is_empty() && row.get("session_id").is_none_or(|v| v == id)).then_some(id)
}

fn unavailable() -> io::Error {
    invalid("Sub-agent thread unavailable for this conversation.")
}

impl Daemon {
    fn thread_journal(&self, id: &str, previous: Option<Journal>) -> io::Result<Journal> {
        // Do not traverse redirected child directories or journal files.
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(unavailable());
        }
        let dir = self.config.kepik_home.join("sessions").join(id);
        if !dir.symlink_metadata().is_ok_and(|m| m.is_dir())
            || !dir
                .join("events.jsonl")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
        {
            return Err(unavailable());
        }
        // A retained projection is never authority to access a child. Refresh
        // and recheck the complete chain even when the cursor hasn't changed.
        if let Some(mut journal) = previous.filter(|j| j.session_dir() == dir) {
            journal.refresh().map_err(|_| unavailable())?;
            Ok(journal)
        } else {
            self.open_client_journal(id).map_err(|_| unavailable())
        }
    }

    fn child_rows<'a>(
        &self,
        parent: &str,
        rows: &'a [JournalEvent],
        handle: Option<&str>,
        child: Option<&str>,
    ) -> io::Result<(&'a str, Journal, bool)> {
        let mut spawns = rows.iter().enumerate().filter_map(|(index, event)| {
            let id = child_id(event)?;
            let h = event.get("handle")?.as_str()?;
            (id != parent
                && !h.is_empty()
                && child.is_none_or(|c| id == c)
                && handle.is_none_or(|name| h == name))
            .then_some((index, id, h))
        });
        let (mut index, id, h) = spawns.next().ok_or_else(unavailable)?;
        for (next, sid, handle) in spawns {
            if sid != id || handle != h || rows[next].get("resumed") != Some(&Value::Bool(true)) {
                return Err(unavailable());
            }
            index = next;
        }
        let journal = self.thread_journal(id, None)?;
        let events = journal.events();
        let meta = events
            .first()
            .filter(|e| e.kind() == Some("meta"))
            .ok_or_else(unavailable)?;
        if meta.get("parent").and_then(Value::as_str) != Some(parent)
            || meta.get("subagent_handle").is_some_and(|v| v != h)
            || meta.get("subagent").is_some_and(|v| v != true)
        {
            return Err(unavailable());
        }
        let closed = rows[index + 1..].iter().any(|e| {
            e.kind() == Some("turn_end")
                || (e.kind() == Some("subagent_finish")
                    && e.get("handle").and_then(Value::as_str) == Some(h)
                    && e.get("child_session_id").is_none_or(|v| v == id))
        }) || (rows[index].get("resumed") != Some(&Value::Bool(true))
            && events.iter().any(|e| e.kind() == Some("turn_end")));
        Ok((id, journal, closed))
    }

    pub(super) fn subagent_thread(
        &self,
        root: &str,
        params: &Value,
        thread_root: &mut Option<Journal>,
    ) -> io::Result<Value> {
        let parent = session_id_from(params, "subagent_thread")?;
        let handle = params["handle"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(unavailable)?;
        let child = match &params["child_session_id"] {
            Value::Null => None,
            Value::String(s) if !s.is_empty() => Some(s.as_str()),
            _ => return Err(unavailable()),
        };
        let since = match &params["since_event_n"] {
            Value::Null => None,
            n => Some(
                n.as_u64()
                    .ok_or_else(|| invalid("Invalid thread cursor."))?,
            ),
        };
        // At most two delegation levels. Resolve every edge from the attached
        // root before opening its target, including the intermediate parent.
        let root_journal = self.thread_journal(root, thread_root.take())?;
        let intermediate;
        let (rows, ancestor_closed) = if parent == root {
            (root_journal.events(), false)
        } else {
            intermediate = self.child_rows(root, root_journal.events(), None, Some(parent))?;
            (intermediate.1.events(), intermediate.2)
        };
        let (id, journal, closed) = self.child_rows(parent, rows, Some(handle), child)?;
        // Children have no daemon actor. Only the root can distinguish an
        // active delegation from an interrupted turn after daemon restart.
        let recovery_required = !closed
            && !ancestor_closed
            && !self.is_session_running(root)
            && root_journal.turn_is_open();
        let finished = closed || ancestor_closed || recovery_required;
        let events = journal.events();
        let unverified = unverified_mutation_result_sequences(events);
        let replay: Vec<_> = events
            .iter()
            .filter_map(|event| {
                let n = event.n()?;
                if since.is_some_and(|cursor| cursor >= n) {
                    return None;
                }
                transcript_frame(id, event, n, unverified.contains(&n))
            })
            .collect();
        let live_tail = pending_text(id, events, finished);
        let page = json!({
            "parent_session_id":parent, "handle":handle, "session_id":id,
            "session":{"session_id":id, "view_only":true, "running":!finished},
            "finished":finished, "recovery_required":recovery_required,
            "last_event_n":events.last().and_then(JournalEvent::n),
            "replay":replay, "live_tail":live_tail,
        });
        if !finished {
            *thread_root = Some(root_journal);
        }
        Ok(page)
    }
}

fn scalars(fields: &Map<String, Value>, keys: &[&str]) -> Map<String, Value> {
    keys.iter()
        .filter_map(|key| {
            let value = fields.get(*key)?;
            (!value.is_object() && !value.is_array()).then(|| ((*key).to_owned(), value.clone()))
        })
        .collect()
}

fn strings(fields: &Map<String, Value>, key: &str) -> Option<Value> {
    let items = fields.get(key)?.as_array()?;
    Some(items.iter().filter_map(Value::as_str).collect())
}

// Project only the transcript fields used by the inspector. In particular,
// unknown journal kinds, provider payloads and wire framing never pass through.
fn transcript_frame(id: &str, row: &JournalEvent, n: u64, unverified: bool) -> Option<WireEvent> {
    let kind = row.kind()?;
    let fields: &[&str] = match kind {
        "stream_thinking" => return public_reasoning(id, row),
        "turn_start" => &[],
        // A retry replaces the draft of the request before it. The client needs
        // both identities, and the completion that keeps a finished reply.
        "provider_request" | "provider_done" => &["request_id", "context_n"],
        "turn_end" => &["reason"],
        "user" | "assistant" | "note" => &["text", "partial", "interrupted"],
        "error" => &[
            "message",
            "text",
            "provider_code",
            "http_status",
            "stage",
            "classification",
        ],
        "action" => &["call_id", "name", "tool", "action_id"],
        "tool_result" => &[
            "call_id",
            "name",
            "tool",
            "action_id",
            "status",
            "text",
            "executed",
            "error_kind",
            "receipt_id",
            "output_omitted_chars",
            "exit_code",
            "cancelled",
            "timed_out",
        ],
        "subagent_message" => &[
            "group_id",
            "from_handle",
            "to_handle",
            "from_name",
            "to_name",
            "text",
            "direction",
            "source",
        ],
        "subagent_spawn" | "subagent_progress" | "subagent_finish" => &[
            "session_id",
            "child_session_id",
            "handle",
            "name",
            "group_id",
            "call_id",
            "task",
            "objective",
            "deliverable",
            "mode",
            "model",
            "max_steps",
            "max_tokens",
            "timeout_s",
            "status",
            "step_n",
            "tokens_used",
            "active_tool",
            "report_ok",
            "error",
            "result",
        ],
        _ => return None,
    };
    let mut payload = scalars(&row.fields, fields);
    if let Some(turn) = row.get("turn_id").and_then(Value::as_str) {
        payload.insert("turn_id".into(), json!(turn));
    }
    if kind == "subagent_message" && payload.get("source").is_some_and(|s| s == "collected") {
        // Reports handed over without a request: say whose, never their text.
        payload.remove("text");
        for key in ["ids", "names"] {
            payload.extend(strings(&row.fields, key).map(|list| (key.to_owned(), list)));
        }
    }
    if kind == "action" {
        if let Some(args) = row.get("arguments").and_then(Value::as_object) {
            let mut shown = scalars(
                args,
                &[
                    "path",
                    "pattern",
                    "offset",
                    "limit",
                    "cmd",
                    "command",
                    "query",
                    "objective",
                    "task",
                    "id",
                ],
            );
            shown.extend(strings(args, "ids").map(|list| ("ids".to_owned(), list)));
            payload.insert("arguments".into(), Value::Object(shown));
        }
    }
    if kind == "tool_result" {
        if unverified {
            set_unverified_outcome(&mut payload);
        } else if let Some(meta) = row.get("meta").and_then(Value::as_object) {
            let mut receipt = scalars(
                meta,
                &[
                    "exit_code",
                    "timed_out",
                    "timeout_ms",
                    "console_silent",
                    "output_truncated",
                    "preflight_ms",
                    "launch_ms",
                    "supervision_ms",
                    "cancelled",
                    "cancelled_after_action",
                    "supervision_failed",
                    "idempotent_replay",
                    "benign_exit",
                    "postcondition",
                    "postcondition_reason",
                    "untrusted",
                    "console_prefix_bytes",
                    "console_footer_bytes",
                    "subagent_handle",
                    "child_session_id",
                    "launched",
                ],
            );
            if let Some(paths) = meta.get("path_evidence").and_then(Value::as_array) {
                let paths = paths.iter().map(|p| {
                    json!({"changed":p["changed"] == true,"error":(!p["error"].is_null()).then_some(true)})
                }).collect();
                receipt.insert("path_evidence".into(), Value::Array(paths));
            }
            payload.insert("meta".into(), Value::Object(receipt));
        }
    }
    Some(WireEvent::new(id, n, kind, Value::Object(payload)))
}

// This is a replacement snapshot independent of the incremental replay
// cursor. Committing the current assistant iteration retires its deltas.
fn pending_text(id: &str, events: &[JournalEvent], finished: bool) -> Vec<WireEvent> {
    if finished {
        return Vec::new();
    }
    let start = events
        .iter()
        .rposition(|e| {
            matches!(
                e.kind(),
                Some("assistant" | "provider_request" | "turn_start")
            )
        })
        .map_or(0, |i| i + 1);
    events[start..]
        .iter()
        .filter_map(|e| {
            if e.kind()? != "stream_text" || e.get("event")? != "text" {
                return None;
            }
            let text = e.get("payload")?["text"]
                .as_str()
                .filter(|s| !s.is_empty())?;
            let mut frame = WireEvent::new(id, e.n()?, "text", json!({"text": text}));
            frame.turn_id = e.get("turn_id").and_then(Value::as_str).map(str::to_owned);
            Some(frame)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn journal(root: &Path, id: &str, parent: Option<&str>) -> Journal {
        Journal::create_session(root, id, root, parent, "fixture").unwrap()
    }

    fn emit(journal: &mut Journal, kind: &str, payload: Value) {
        journal.emit(kind, payload).unwrap();
    }

    #[tokio::test]
    async fn subagent_thread_stays_attached_and_replays_public_rows_after_restart() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let daemon = Daemon::new(DaemonConfig::loopback(root)).unwrap();
        let mut parent = journal(root, "parent", None);
        let mut child = Journal::new(root, "child").unwrap();
        emit(
            &mut child,
            "meta",
            json!({
                "parent":"parent","subagent":true,"subagent_handle":"a","model":"fixture","cwd":root
            }),
        );
        emit(
            &mut parent,
            "subagent_spawn",
            json!({
                "session_id":"child","child_session_id":"child","handle":"a"
            }),
        );
        let params = json!({"session_id":"parent","child_session_id":"child","handle":"a"});
        let request = || RpcRequest::new("probe", "subagent_thread", params.clone());
        let registration = daemon.connections.register();
        let socket = Some(registration.id);
        let mut projection = None;
        let denied = daemon
            .handle_request_from_socket(request(), socket, None, &mut projection)
            .await;
        assert_eq!(denied.error.unwrap().code, NOT_ATTACHED_CODE);
        registration.attach(Some("parent".into()));
        let initial = daemon
            .handle_request_from_socket(request(), socket, None, &mut projection)
            .await
            .result
            .unwrap();
        assert_eq!(initial["finished"], false);
        assert_eq!(initial["session"]["view_only"], true);
        assert_eq!(initial["replay"], json!([]));
        assert_eq!(projection.as_ref().unwrap().event_count(), 2);
        emit(
            &mut parent,
            "subagent_progress",
            json!({"handle":"a","step_n":1}),
        );
        emit(&mut child, "turn_start", json!({"turn_id":"t"}));
        emit(&mut child, "user", json!({"text":"Task"}));
        emit(
            &mut child,
            "stream_thinking",
            json!({
                "event":"thinking","event_n":1,"payload":{"text":"PRIVATE","response_id":"r"}
            }),
        );
        emit(
            &mut child,
            "thinking",
            json!({"text":"PRIVATE","summary":true}),
        );
        emit(
            &mut child,
            "stream_thinking",
            json!({
                "event":"thinking","event_n":2,"turn_id":"t",
                "payload":{"text":"Summary","summary":true,"response_id":"r","signature":"PRIVATE"}
            }),
        );
        emit(
            &mut child,
            "action",
            json!({
                "tool":"read","call_id":"read1","arguments":{"path":"example.txt","offset":12,"limit":5,"thinking":"PRIVATE"}
            }),
        );
        emit(
            &mut child,
            "tool_result",
            json!({
                "tool":"read","call_id":"read1","text":"Output","status":"succeeded",
                "meta":{"signature":"PRIVATE","path_evidence":[{"changed":true,"signature":"PRIVATE"}]}
            }),
        );
        emit(
            &mut child,
            "subagent_message",
            json!({
                "direction":"received","from_handle":"b","to_handle":"a","text":"Peer note"
            }),
        );
        for (kind, payload) in [
            (
                "action",
                json!({"tool":"wait_agent","call_id":"w","arguments":{"ids":["sub_1",{"x":"PRIVATE"}]}}),
            ),
            (
                "tool_result",
                json!({"tool":"spawn","call_id":"s","status":"succeeded","meta":{"launched":true}}),
            ),
            (
                "subagent_message",
                json!({
                    "source":"collected","direction":"received","ids":["sub_1"],"names":["Joy"],
                    "text":"PRIVATE","reports":[{"text":"PRIVATE"}]
                }),
            ),
        ] {
            emit(&mut child, kind, payload);
        }
        emit(
            &mut child,
            "stream_text",
            json!({
                "event":"text","event_n":3,"turn_id":"t","payload":{"text":"Draft","signature":"PRIVATE"}
            }),
        );
        let before = std::fs::read(child.events_path()).unwrap();
        let page = daemon
            .handle_request_from_socket(request(), socket, None, &mut projection)
            .await
            .result
            .unwrap();
        assert_eq!(page["session_id"], "child");
        assert_eq!(projection.as_ref().unwrap().event_count(), 3);
        assert_eq!(page["parent_session_id"], "parent");
        assert_eq!(page["replay"][2]["event"], "thinking");
        assert_eq!(page["replay"][2]["text"], "Summary");
        assert_eq!(page["replay"][3]["arguments"]["path"], "example.txt");
        assert_eq!(page["replay"][3]["arguments"]["offset"], 12);
        assert_eq!(page["replay"][3]["arguments"]["limit"], 5);
        assert_eq!(page["replay"][4]["text"], "Output");
        assert!(page["replay"][4]["meta"]["path_evidence"][0]["error"].is_null());
        assert_eq!(page["replay"][5]["direction"], "received");
        assert_eq!(page["replay"][5]["text"], "Peer note");
        assert_eq!(page["replay"][6]["arguments"]["ids"], json!(["sub_1"]));
        assert_eq!(page["replay"][7]["meta"]["launched"], true);
        let collected = &page["replay"][8];
        assert_eq!(collected["source"], "collected");
        assert_eq!(collected["direction"], "received");
        assert_eq!(collected["ids"], json!(["sub_1"]));
        assert_eq!(collected["names"], json!(["Joy"]));
        assert!(collected.get("text").is_none());
        assert_eq!(page["live_tail"][0]["text"], "Draft");
        assert_eq!(page["live_tail"][0]["session"], "child");
        assert!(!page.to_string().contains("PRIVATE"));
        assert_eq!(before, std::fs::read(child.events_path()).unwrap());
        assert!(daemon.connections.attached_to(registration.id, "parent"));
        assert_eq!(daemon.connections.count("child"), 0);
        assert!(daemon.session_actors.lock().unwrap().is_empty());
        let mut incremental = params.clone();
        incremental["since_event_n"] = page["last_event_n"].clone();
        let unchanged = daemon
            .subagent_thread("parent", &incremental, &mut projection)
            .unwrap();
        assert_eq!(unchanged["replay"], json!([]));
        assert_eq!(unchanged["live_tail"], page["live_tail"]);
        emit(
            &mut child,
            "assistant",
            json!({
                "text":"Final","thinking":"PRIVATE","thinking_signature":"PRIVATE",
                "provider_artifacts":{"raw":"PRIVATE"},"session":"PRIVATE","event":"PRIVATE"
            }),
        );
        emit(&mut child, "turn_end", json!({"reason":"done"}));
        let restarted = Daemon::new(DaemonConfig::loopback(root)).unwrap();
        let last = restarted
            .subagent_thread("parent", &incremental, &mut None)
            .unwrap();
        assert_eq!(last["finished"], true);
        assert_eq!(last["live_tail"], json!([]));
        assert_eq!(last["replay"].as_array().unwrap().len(), 2);
        assert_eq!(last["replay"][0]["text"], "Final");
        assert_eq!(last["replay"][0]["event"], "assistant");
        let all = restarted
            .subagent_thread("parent", &params, &mut None)
            .unwrap();
        assert!(all["replay"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["session"] == "child"));
        assert!(!all.to_string().contains("PRIVATE"));
        assert!(!all.to_string().contains("Draft"));
    }

    #[test]
    fn thread_replay_names_each_provider_attempt_without_its_payload() {
        for (kind, context) in [
            ("provider_request", Value::Null),
            ("provider_done", json!(4)),
        ] {
            let row = JournalEvent {
                fields: json!({
                    "kind":kind,"turn_id":"t","request_id":"r","context_n":context,
                    "model":"private","route":"private","context_budget":{"private":1}
                })
                .as_object()
                .unwrap()
                .clone(),
            };
            let frame = transcript_frame("child", &row, 9, false).unwrap();
            assert_eq!(
                frame.payload,
                json!({"request_id":"r","context_n":context,"turn_id":"t"})
            );
        }
    }

    #[tokio::test]
    async fn child_page_replays_only_explicitly_marked_reasoning() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let daemon = Daemon::new(DaemonConfig::loopback(root)).unwrap();
        let mut parent = journal(root, "parent", None);
        let mut child = journal(root, "child", Some("parent"));
        emit(
            &mut parent,
            "subagent_spawn",
            json!({
                "session_id":"child","child_session_id":"child","handle":"a"
            }),
        );
        emit(&mut child, "turn_start", json!({"turn_id":"t"}));
        emit(
            &mut child,
            "stream_thinking",
            json!({
                "event":"thinking","event_n":2,"turn_id":"t",
                "payload":{"text":"PRIVATE","summary":false,"response_id":"r"}
            }),
        );
        let cursor = child.events().last().unwrap().n().unwrap();
        emit(
            &mut child,
            "stream_thinking",
            json!({
                "event":"thinking","event_n":17,"turn_id":"t",
                "payload":{"text":"Step","summary":false,"reasoning":"raw","response_id":"r",
                "elapsed_ms":1250,"signature":"PRIVATE","encrypted_content":"PRIVATE"}
            }),
        );
        emit(
            &mut child,
            "assistant",
            json!({
                "text":"Answer","thinking":"PRIVATE","provider_artifacts":["PRIVATE"]
            }),
        );
        emit(&mut child, "turn_end", json!({"reason":"done"}));
        let params = json!({"session_id":"parent","handle":"a"});
        let all = daemon
            .subagent_thread("parent", &params, &mut None)
            .unwrap();
        assert!(!all.to_string().contains("PRIVATE"));
        let mut incremental = params;
        incremental["since_event_n"] = cursor.into();
        let page = daemon
            .subagent_thread("parent", &incremental, &mut None)
            .unwrap();
        assert_eq!(page["replay"].as_array().unwrap().len(), 3);
        assert_eq!(
            page["replay"][0],
            json!({
                "event":"thinking","session":"child","event_id":"e_child_17","event_n":17,
                "journal_n":cursor+1,"wire_revision":1,"turn_id":"t","text":"Step",
                "summary":false,"reasoning":"raw","response_id":"r","elapsed_ms":1250
            })
        );
        assert_eq!(page["replay"][1]["text"], "Answer");
        assert_eq!(page["live_tail"], json!([]));
    }

    #[test]
    fn thread_replay_keeps_service_error_fields_only() {
        let row = JournalEvent {fields: json!({"kind":"error","stage":"setup","classification":"content","http_status":401,"provider_code":"invalid_api_key","source":"private"}).as_object().unwrap().clone()};
        let wire = transcript_frame("child", &row, 9, false).unwrap();
        for field in ["stage", "classification", "http_status", "provider_code"] {
            assert_eq!(wire.payload.get(field), row.get(field));
        }
        assert!(wire.payload.get("source").is_none());
    }

    #[test]
    fn thread_replay_keeps_command_timing_only_on_verified_receipts() {
        let row = JournalEvent {
            fields: json!({
                "kind":"tool_result","tool":"exec","call_id":"c","status":"uncertain",
                "error_kind":"timeout","executed":true,
                "meta":{"timed_out":true,"timeout_ms":560,"cancelled":true,
                    "preflight_ms":12,"launch_ms":44,"supervision_ms":609,
                    "console_silent":true,"output_truncated":false,"output_path":"private",
                    "path_evidence":[]}
            })
            .as_object()
            .unwrap()
            .clone(),
        };
        let report = transcript_frame("child", &row, 9, false).unwrap();
        let meta = &report.payload["meta"];
        for key in [
            "timeout_ms",
            "preflight_ms",
            "launch_ms",
            "supervision_ms",
            "console_silent",
            "output_truncated",
        ] {
            assert_eq!(meta[key], row.fields["meta"][key], "{key}");
        }
        assert!(meta.get("output_path").is_none());
        let disputed = transcript_frame("child", &row, 9, true).unwrap();
        assert!(disputed.payload.get("meta").is_none());
    }

    #[test]
    fn subagent_thread_stops_polling_an_orphan_without_repairing_it() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let mut parent = journal(root, "parent", None);
        let mut child = journal(root, "child", Some("parent"));
        emit(&mut parent, "user", json!({"text":"Task"}));
        emit(
            &mut parent,
            "subagent_spawn",
            json!({"session_id":"child","handle":"a"}),
        );
        emit(&mut child, "user", json!({"text":"Delegated task"}));
        let daemon = Daemon::new(DaemonConfig::loopback(root)).unwrap();
        let args = json!({"session_id":"parent","handle":"a","child_session_id":"child"});
        let mut projection = None;
        let page = daemon
            .subagent_thread("parent", &args, &mut projection)
            .unwrap();
        assert_eq!(page["recovery_required"], true);
        assert_eq!(page["finished"], true);
        assert!(projection.is_none());
        assert!(Journal::open_existing(root, "child")
            .unwrap()
            .turn_is_open());
    }

    #[test]
    fn subagent_thread_checks_both_ends_of_each_edge_and_disambiguates_old_handles() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let daemon = Daemon::new(DaemonConfig::loopback(root)).unwrap();
        let mut parent = journal(root, "parent", None);
        let mut child = journal(root, "child", Some("parent"));
        journal(root, "other", Some("parent"));
        journal(root, "grandchild", Some("child"));
        journal(root, "outsider", None);
        let request = json!({"session_id":"child","handle":"b","child_session_id":"grandchild"});
        let mut projection = None;
        emit(
            &mut child,
            "subagent_spawn",
            json!({"session_id":"grandchild","handle":"b"}),
        );
        assert!(daemon
            .subagent_thread("parent", &request, &mut projection)
            .is_err());
        emit(
            &mut parent,
            "subagent_spawn",
            json!({"session_id":"child","handle":"a"}),
        );
        let legacy = json!({"session_id":"parent","handle":"a"});
        assert_eq!(
            daemon
                .subagent_thread("parent", &legacy, &mut projection)
                .unwrap()["session_id"],
            "child"
        );
        assert_eq!(
            daemon
                .subagent_thread("parent", &request, &mut projection)
                .unwrap()["session_id"],
            "grandchild"
        );
        assert!(daemon
            .subagent_thread("outsider", &request, &mut projection)
            .is_err());
        assert!(projection.is_none());
        emit(
            &mut parent,
            "subagent_finish",
            json!({"handle":"a","status":"aborted"}),
        );
        emit(
            &mut parent,
            "subagent_spawn",
            json!({"session_id":"other","handle":"a"}),
        );
        assert!(daemon
            .subagent_thread("parent", &legacy, &mut projection)
            .is_err());
        let selected = json!({"session_id":"parent","child_session_id":"child","handle":"a"});
        assert_eq!(
            daemon
                .subagent_thread("parent", &selected, &mut projection)
                .unwrap()["finished"],
            true
        );
        emit(
            &mut parent,
            "subagent_spawn",
            json!({"session_id":"outsider","handle":"forged"}),
        );
        emit(
            &mut parent,
            "subagent_spawn",
            json!({
                "session_id":"parent","child_session_id":"other","handle":"operator"
            }),
        );
        for (id, handle) in [
            ("outsider", "forged"),
            ("child", "b"),
            ("other", "operator"),
            ("missing", "a"),
        ] {
            let forged = json!({"session_id":"parent","child_session_id":id,"handle":handle});
            assert!(daemon
                .subagent_thread("parent", &forged, &mut projection)
                .is_err());
        }
        assert!(!root.join("sessions/missing").exists());
    }
}

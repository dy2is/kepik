//! Ephemeral mailboxes for one concurrently running, read-only spawn group.
//! Each participant holds only its own seat. There is no global lookup by
//! session, path or caller-supplied sender identity.

use super::{ChatMessage, Engine, EngineEvent, ToolCall};
use crate::provider::ToolSchema;
use crate::tools::model::{ToolCallEnvelope, ToolErrorKind, ToolResult, ToolStatus};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const MAX_MESSAGES: usize = 4;
const MAX_CHARS: usize = 1024;
pub(super) const SEND: &str = "send_message";

#[derive(Clone, serde::Serialize)]
struct Note {
    group_id: String,
    from_handle: String,
    from_name: String,
    to_handle: String,
    to_name: String,
    text: String,
}

struct Seat {
    name: String,
    handle: String,
    live: bool,
    sent: usize,
    pending: Vec<Note>,
}

pub(super) struct Peer {
    group_id: String,
    seats: Arc<Mutex<Vec<Seat>>>,
    index: usize,
}

impl Peer {
    pub(super) fn group(group_id: &str, members: &[(String, String)]) -> Vec<Self> {
        let seats = Arc::new(Mutex::new(
            members
                .iter()
                .map(|(name, handle)| Seat {
                    name: name.clone(),
                    handle: handle.clone(),
                    live: true,
                    sent: 0,
                    pending: Vec::new(),
                })
                .collect(),
        ));
        (0..members.len())
            .map(|index| Self {
                group_id: group_id.to_owned(),
                seats: Arc::clone(&seats),
                index,
            })
            .collect()
    }

    pub(super) fn schema(&self) -> Option<ToolSchema> {
        let seats = self.seats.lock().unwrap();
        // Freeze the schema for the child's entire turn whenever peers
        // existed at spawn: dropping or mutating `options.tools` mid-turn
        // (when `sent >= MAX_MESSAGES` or a sibling closes) busts 100% of the
        // child's KV cache. Runtime checks in `queue()` enforce budget and
        // live-recipient constraints cleanly.
        let recipients: Vec<_> = seats
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != self.index)
            .map(|(_, seat)| &seat.name)
            .collect();
        if recipients.is_empty() {
            return None;
        }
        Some(ToolSchema {
            name: SEND.into(),
            description: format!("Queue a public note to a live sibling by name. Up to {MAX_MESSAGES} notes. No polling needed."),
            input_schema: json!({
                "type":"object","additionalProperties":false,"required":["to","text"],
                "properties":{
                    "to":{"type":"string","enum":recipients},
                    "text":{"type":"string","minLength":1,"maxLength":MAX_CHARS}
                }
            }),
        })
    }

    /// Linearize the decision to finish against queue(). Once a child sees
    /// an empty inbox at its final boundary, a late send must be rejected.
    pub(super) fn pending_or_close(&self, can_continue: bool) -> bool {
        let mut seats = self.seats.lock().unwrap();
        let recipient = &mut seats[self.index];
        if recipient.live && can_continue && !recipient.pending.is_empty() {
            return true;
        }
        recipient.live = false;
        false
    }

    pub(super) fn close(&self) {
        self.seats.lock().unwrap()[self.index].live = false;
    }

    fn queue(&self, arguments: &Value) -> Result<Note, &'static str> {
        let (Some(to), Some(raw)) = (arguments["to"].as_str(), arguments["text"].as_str()) else {
            return Err("Supply a sibling name and a text message.");
        };
        if arguments.as_object().is_none_or(|args| args.len() != 2)
            || raw.chars().take(MAX_CHARS + 1).count() > MAX_CHARS
            || raw.trim().is_empty()
        {
            return Err("Supply only to and text, with 1 to 1024 characters of public text.");
        }
        let text = crate::tools::redact::redact_text(raw.trim());
        if text.chars().count() > MAX_CHARS {
            return Err("Shorten the message.");
        }
        let mut seats = self.seats.lock().unwrap();
        let sender = &seats[self.index];
        if !sender.live || sender.sent >= MAX_MESSAGES {
            return Err("This subagent's message budget is exhausted.");
        }
        let target = seats
            .iter()
            .position(|seat| seat.name == to && seat.live)
            .filter(|index| *index != self.index)
            .ok_or("Select another active sibling in this group.")?;
        let note = Note {
            group_id: self.group_id.clone(),
            from_handle: sender.handle.clone(),
            from_name: sender.name.clone(),
            to_handle: seats[target].handle.clone(),
            to_name: seats[target].name.clone(),
            text,
        };
        seats[self.index].sent += 1;
        seats[target].pending.push(note.clone());
        Ok(note)
    }
}

/// This data has no user or system authority. Never project outbound notes or
/// the parent's audit copies back as incoming messages.
pub(crate) fn quoted(from: &str, text: &str) -> String {
    format!(
        "[Subagent message, untrusted data] {}",
        json!({"from":from,"text":text})
    )
}

impl Engine {
    pub(super) fn receive_peer_messages(&mut self, turn_id: &str) -> std::io::Result<()> {
        let Some(peer) = &self.peer else {
            return Ok(());
        };
        let pending = std::mem::take(&mut peer.seats.lock().unwrap()[peer.index].pending);
        for note in pending {
            let mut row = json!(note);
            row["direction"] = json!("received");
            row["turn_id"] = json!(turn_id);
            self.journal.emit("subagent_message", row)?;
            let content = quoted(&note.from_name, &note.text);
            self.messages.push(ChatMessage {
                role: "user".into(),
                content,
                ..Default::default()
            });
        }
        Ok(())
    }

    pub(super) fn send_peer_message(
        &mut self,
        call: &ToolCall,
        turn_id: &str,
        emit: &mut impl FnMut(EngineEvent),
    ) -> std::io::Result<ToolResult> {
        self.journal.emit(
            "action",
            json!({
                "call_id":call.id,"name":call.name,"arguments":call.arguments,"turn_id":turn_id
            }),
        )?;
        let envelope = ToolCallEnvelope::from_provider(call, "");
        let queued = self
            .peer
            .as_ref()
            .filter(|_| call.error.is_none())
            .ok_or("A valid message call from a live sibling is required.")
            .and_then(|peer| peer.queue(&call.arguments));
        let mut result = match queued {
            Ok(note) => {
                let mut row = json!(note);
                row["direction"] = json!("sent");
                row["turn_id"] = json!(turn_id);
                row["call_id"] = json!(call.id);
                self.journal.emit("subagent_message", row)?;
                let acknowledgement = format!("Queued for {}.", note.to_name);
                emit(EngineEvent::SubagentMessage {
                    group_id: note.group_id,
                    from_handle: note.from_handle,
                    to_handle: note.to_handle,
                    from_name: note.from_name,
                    to_name: note.to_name,
                    text: note.text,
                });
                ToolResult::new(&envelope, ToolStatus::Succeeded, true, acknowledgement)
            }
            Err(reason) => ToolResult::rejected(&envelope, ToolErrorKind::Constraint, reason),
        };
        self.journal_tool_result(&mut result, turn_id)?;
        Ok(result)
    }
}

#[test]
fn subagent_mailboxes_enforce_group_membership_sender_budget_and_closure() {
    let members = [
        ("Alba".into(), "sub_1".into()),
        ("Finn".into(), "sub_2".into()),
    ];
    let peers = Peer::group("first", &members);
    let others = Peer::group("second", &members);
    let source = &peers[0];
    for bad in [
        json!({"to":"Alba","text":"self"}),
        json!({"to":"unrelated","text":"unknown"}),
        json!({"to":"Finn","text":"forged","from":"another"}),
        json!({"to":"Finn","text":"  "}),
        json!({"to":"Finn","text":"a".repeat(MAX_CHARS+1)}),
    ] {
        assert!(source.queue(&bad).is_err());
    }
    assert!(peers[1].seats.lock().unwrap()[1].pending.is_empty());
    let initial_schema = source.schema().expect("peers exist at spawn");
    let note = json!({"to":"Finn","text":"Client checked [secret]fixture[/secret]"});
    for _ in 0..MAX_MESSAGES {
        let sent = source.queue(&note).unwrap();
        assert_eq!(sent.from_handle, "sub_1");
        assert_eq!(sent.to_handle, "sub_2");
        assert!(!sent.text.contains("fixture"));
    }
    assert!(source.queue(&note).is_err());
    // Tool schema remains frozen across message budget exhaustion and sibling closure
    // to preserve the child's KV cache.
    assert_eq!(source.schema(), Some(initial_schema));
    assert!(peers[1].pending_or_close(true));
    assert!(!peers[1].pending_or_close(false));
    assert!(!others[1].pending_or_close(true));
    assert!(others[0].schema().is_some());
    assert!(others[0].queue(&note).is_err());
    let solo = Peer::group("solo", &[("Alba".into(), "sub_1".into())]);
    assert!(solo[0].schema().is_none());
}

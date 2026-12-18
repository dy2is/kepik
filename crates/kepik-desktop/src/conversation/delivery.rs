//! A successful chat RPC can report uncertain delivery. Only the durable
//! acceptance for this session allows the composer to release its draft.
use super::{Conversation, Value};

impl Conversation {
    pub(crate) fn accept_delivery(&mut self, session: &str, reply: &Value) -> bool {
        let Some(n) = reply["accepted_event_n"].as_u64() else {
            return false;
        };
        let row = format!("e_journal_{session}_{n}");
        if session.is_empty()
            || self.session != session
            || reply["session_id"] != session
            || reply["delivery"] != "accepted"
            || reply["accepted"] != true
            || reply["accepted_event_id"] != row
        {
            return false;
        }
        // The socket may send the receipt one frame before turn_start. Keep
        // navigation locked across that gap. If the event has already been
        // displayed, its turn may even have finished before the receipt.
        if !self.seen.contains(&row) {
            self.running = true;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        bridge::fixture::{pair, Peer},
        Context, Desktop, Notice,
    };
    use serde_json::{json, Value};

    fn send() -> (Context, Desktop, Peer, u64) {
        let ctx = Context::default();
        let (bridge, mut peer) = pair();
        let mut app = Desktop::with_bridge(&ctx, None, bridge, Default::default());
        app.online = true;
        app.accept_snapshot(&snapshot(), None, false);
        app.draft = "keep my words".into();
        app.submit();
        let (id, method, params) = peer.next().unwrap();
        assert_eq!(method, "chat");
        assert_eq!(params["text"], app.draft);
        (ctx, app, peer, id)
    }

    #[test]
    fn play_only_targets_a_stopped_turn_with_an_empty_draft() {
        for reason in ["error", "interrupted", "done"] {
            let ctx = Context::default();
            let (bridge, mut peer) = pair();
            let mut app = Desktop::with_bridge(&ctx, None, bridge, Default::default());
            app.online = true;
            let mut state = snapshot();
            state["replay"] = json!([{"event":"turn_start","session":"here","turn_id":"old"},{"event":"turn_end","session":"here","turn_id":"old","reason":reason}]);
            app.accept_snapshot(&state, None, false);
            assert_eq!(app.ready_to_send(), reason != "done");
            if reason != "done" {
                app.draft = "draft".into();
                assert!(app.play_target().is_none());
                app.draft.clear();
                app.submit();
                let (_, method, params) = peer.next().unwrap();
                assert_eq!(method, "chat");
                assert_eq!(
                    params,
                    json!({"session_id":"here","text":"","continue_turn":true,"turn_id":"old"})
                );
            }
        }
    }

    fn snapshot() -> Value {
        json!({"session":{"session_id":"here","folderless":true,"cwd":"","model":"fixture"},"attached":true,
               "running":false,"recovery_required":false,"replay":[],"live_tail":[]})
    }

    fn accepted() -> Value {
        json!({"session_id":"here","accepted":true,"delivery":"accepted",
               "accepted_event_n":27,"accepted_event_id":"e_journal_here_27"})
    }

    fn turn(peer: &Peer) {
        peer.push(Notice::Frame(
            json!({"event":"turn_start","session":"here","turn_id":"t"}),
        ));
        peer.push(Notice::Frame(
            json!({"event":"user","session":"here","turn_id":"t",
            "event_id":"e_journal_here_27","text":"keep my words"}),
        ));
        peer.push(Notice::Frame(
            json!({"event":"turn_end","session":"here","turn_id":"t","reason":"done"}),
        ));
    }

    #[test]
    fn only_a_matching_durable_acceptance_can_release_the_draft() {
        for (field, value) in [
            ("session_id", json!("elsewhere")),
            ("accepted", Value::Null),
            ("accepted_event_id", json!("e_journal_elsewhere_27")),
            ("accepted_event_n", json!(31)),
            ("delivery", json!("indeterminate")),
        ] {
            let (ctx, mut app, mut peer, id) = send();
            let mut receipt = accepted();
            receipt[field] = value;
            peer.reply(id, "chat", Ok(receipt));
            app.receive(&ctx);
            assert_eq!(app.draft, "keep my words", "{field}");
            assert!(app.submitting.is_none() && !app.error.is_empty());
            assert!(peer.next().is_none());
        }
    }

    #[test]
    fn the_gap_before_live_events_cannot_retire_the_responding_daemon() {
        for receipt_first in [true, false] {
            let (ctx, mut app, peer, id) = send();
            if receipt_first {
                peer.reply(id, "chat", Ok(accepted()));
                app.receive(&ctx);
                assert!(app.draft.is_empty());
                assert!(app.locked() && app.conversation.busy());
                app.new_conversation(&ctx);
                assert_eq!(app.session, "here");
                turn(&peer);
            } else {
                turn(&peer);
                app.receive(&ctx);
                assert!(app.locked());
                peer.reply(id, "chat", Ok(accepted()));
            }
            app.receive(&ctx);
            assert!(app.draft.is_empty() && app.error.is_empty());
            assert!(!app.locked());
        }
    }

    #[test]
    fn lost_turn_events_reload_the_thread_without_resending() {
        let (ctx, mut app, mut peer, id) = send();
        peer.reply(id, "chat", Ok(accepted()));
        app.receive(&ctx);
        app.draft = "second question".into();
        peer.push(Notice::Frame(
            json!({"event":"resync_required","session":"other"}),
        ));
        app.receive(&ctx);
        assert!(app.opening.is_none());
        peer.push(Notice::Frame(
            json!({"event":"resync_required","session":"here"}),
        ));
        app.receive(&ctx);
        let mut reload = None;
        while let Some((id, method, params)) = peer.next() {
            if method == "library" {
                continue;
            }
            assert_eq!(method, "attach");
            assert_eq!(params["session_id"], "here");
            assert!(reload.replace(id).is_none());
        }
        peer.reply(reload.unwrap(), "attach", Ok(snapshot()));
        app.receive(&ctx);
        assert_eq!(app.draft, "second question");
        assert!(!app.locked() && !app.conversation.blocked());
        while let Some((_, method, _)) = peer.next() {
            assert_eq!(method, "library");
        }
    }
}

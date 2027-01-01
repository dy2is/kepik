//! Session-scoped reasoning. Metadata and actual request construction use
//! the same model/route allowlist. No credentials or endpoint reads here.
use super::*;
use kepik_core::provider::chat_reasoning::ReasoningLevel;

impl Daemon {
    pub(crate) fn reasoning_state(&self, sid: &str, meta: &Map<String, Value>) -> Value {
        self.describe_reasoning(sid, meta)
    }

    pub(crate) fn add_model_state(&self, result: &mut Value, sid: &str, meta: &Map<String, Value>) {
        let reasoning = self.reasoning_state(sid, meta);
        if let Some(composer) = result.get_mut("composer").and_then(Value::as_object_mut) {
            let model = reasoning["model"].as_str().unwrap_or_default();
            composer.insert(
                "inputs".into(),
                self.session_model(meta, model).describe_inputs(),
            );
            composer.remove("planned_effort");
            if reasoning["effort"].as_str().is_some_and(|s| s != "off") {
                composer.insert("planned_effort".into(), reasoning["effort"].clone());
            }
        }
        result["reasoning"] = reasoning;
    }

    pub(super) async fn reasoning_request(&self, params: &Value) -> io::Result<Value> {
        let sid = session_id_from(params, "reasoning")?;
        let journal = self.open_client_journal(sid)?;
        let Some(effort) = params.get("effort") else {
            let meta = journal.meta();
            self.detect_model_facts(sid, &meta, true);
            let mut state = self.reasoning_state(sid, &meta);
            let model = meta
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or_default();
            state["composer"] =
                json!({"inputs": self.session_model(&meta, model).describe_inputs()});
            state["row"] =
                self.projected_row(state["provider"].as_str().unwrap_or_default(), model);
            return Ok(state);
        };
        let effort = effort
            .as_str()
            .filter(|s| matches!(*s, "default" | "off") || ReasoningLevel::parse(s).is_some())
            .ok_or_else(|| invalid("Invalid reasoning effort."))?;
        for _ in 0..2 {
            let actor = self.ensure_session_actor(sid)?;
            let (response, rx) = oneshot::channel();
            if actor
                .tx
                .send(SessionActorCommand::SetEffort {
                    effort: effort.into(),
                    response,
                })
                .await
                .is_err()
            {
                self.remove_actor_if_generation(sid, actor.generation);
                continue;
            }
            return rx.await.map_err(|_| invalid("Session actor stopped."))?;
        }
        Err(invalid("Session actor unavailable."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn session_effort_is_durable_isolated_and_validated() {
        let state = tempfile::tempdir().unwrap();
        let daemon = Daemon::new(DaemonConfig::loopback(state.path())).unwrap();
        let work = tempfile::tempdir().unwrap();
        for sid in ["alice", "bob"] {
            let reply = daemon
                .handle_request(RpcRequest::new(
                    "new",
                    "new",
                    json!({"session_id":sid,"model":"gpt-6.2-sol","cwd":work.path()}),
                ))
                .await;
            assert!(reply.error.is_none());
            let mut journal = daemon.open_client_journal(sid).unwrap();
            journal
                .emit("meta", json!({"connection":"chatgpt"}))
                .unwrap();
        }
        let params = json!({"session_id":"alice","effort":"max"});
        let req = RpcRequest::new("choose", "reasoning", params.clone());
        assert_eq!(
            daemon.mutation_target_session(&req),
            Some(Ok("alice".to_owned()))
        );
        let reply = daemon.handle_request(req).await.result.unwrap();
        assert_eq!(reply["effort"], "max");
        assert_eq!(
            reply["levels"],
            json!(["low", "medium", "high", "xhigh", "max"])
        );
        for bad in [json!("bogus"), json!(false), Value::Null] {
            assert!(daemon
                .reasoning_request(&json!({"session_id":"alice","effort":bad}))
                .await
                .is_err());
        }
        let restarted = Daemon::new(DaemonConfig::loopback(state.path())).unwrap();
        let attached = restarted.attach(&json!({"session_id":"alice"})).unwrap();
        assert_eq!(attached["reasoning"], reply);
        assert_eq!(attached["composer"]["planned_effort"], "max");
        let bob = json!({"session_id":"bob"});
        assert_eq!(
            restarted.reasoning_request(&bob).await.unwrap()["override"],
            "default"
        );
        let mut journal = restarted.open_client_journal("bob").unwrap();
        journal.emit("meta", json!({"model":"gpt-5.4"})).unwrap();
        assert!(restarted
            .reasoning_request(&json!({"session_id":"bob","effort":"max"}))
            .await
            .is_err());
        journal
            .emit("meta", json!({"model":"not-verified"}))
            .unwrap();
        assert_eq!(
            restarted.reasoning_request(&bob).await.unwrap()["supported"],
            false
        );
        assert!(restarted
            .reasoning_request(&json!({"session_id":"bob","effort":"high"}))
            .await
            .is_err());
    }
}

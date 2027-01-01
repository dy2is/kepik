//! Provider management for the standalone Android client. Reading and changing
//! the Desktop vault requires explicit opt-in on a trusted daemon. Paired
//! launchers always retain their own control token requirement.

use super::{session_cwd_matches, subagent_thread, Daemon};
use crate::config::require_real_model;
use crate::presets;
use crate::wire::{invalid, session_id_from, summary_from_journal};
use kepik_core::Journal;
use serde_json::{json, Value};
use std::io;

impl Daemon {
    pub(super) async fn providers_request(&self, p: &Value) -> io::Result<Value> {
        if let Some(control) = self.settings.control.as_deref() {
            if Some(control) != p["control"].as_str() {
                return Err(invalid("Use kepik launch to manage accounts and limits."));
            }
        } else if !self.settings.mobile_providers {
            return Err(invalid(
                "Start the PC daemon with KEPIK_MOBILE_PROVIDERS=1 to manage providers.",
            ));
        }

        let op = p["op"].as_str();
        if op == Some("status") {
            return Ok(self.mobile_provider_snapshot(self.settings.account_info()));
        }

        let _guard = self
            .settings
            .serial
            .try_lock()
            .map_err(|_| invalid("A connection request is still in progress."))?;
        let id = match p.get("provider") {
            Some(Value::String(id)) => id.as_str(),
            None if matches!(op, Some("preview_provider" | "save_provider")) => "",
            _ => return Err(invalid("Choose a connection.")),
        };
        // Android replaces its entire snapshot after connecting or changing
        // accounts. Include the default route in every such response.
        let info = match op {
            Some("preview_provider") => return self.settings.preview_custom(p, id).await,
            Some("save_provider") => self.save_provider(p)?,
            Some("set_model_override") => self.set_model_override(p)?,
            Some("remove_provider") => self.settings.remove_custom(p, id)?,
            Some("save_key" | "connect" | "start" | "switch_model") if id == "zai" => {
                return Err(invalid(presets::RETIRED_ZAI));
            }
            Some(
                action @ ("save_key" | "forget_key" | "select_account" | "remove_account"
                | "auto_switch"),
            ) => self.settings.account_action(p, id, action).await?,
            Some("connect") if id.is_empty() => {
                let mut info = self.mobile_provider_snapshot(self.settings.account_info());
                if info["default_available"] != true {
                    return Err(invalid("Default connection unavailable."));
                }
                let mut catalog = self
                    .model_catalog
                    .models_result(&self.config, vec![self.configured_default_model()])
                    .await;
                self.project_default_models(&mut catalog);
                info["models"] = catalog["models"].take();
                info["reasoning_configurable"] = catalog["reasoning_configurable"].take();
                if let Some(detail) = catalog["detail"].as_str() {
                    info["notice"] = json!(detail);
                    info["partial"] = json!(true);
                }
                return Ok(info);
            }
            Some("connect") => self.connect_provider_models(p, id, false).await?,
            Some("start") => return self.providers_start_session(p, id),
            Some("switch_model") => return self.providers_switch_model(p, id).await,
            _ => return Err(invalid("Unknown providers action.")),
        };
        Ok(self.mobile_provider_snapshot(info))
    }

    fn mobile_provider_snapshot(&self, info: Value) -> Value {
        let mut info = self.with_default_provider(info);
        // `providers` does not expose `compatible_template`, so never advertise
        // importing the daemon's default compatible endpoint to mobile clients.
        info["can_import"] = json!(false);
        info
    }

    fn providers_start_session(&self, p: &Value, id: &str) -> io::Result<Value> {
        if self.config.deepthink_controller_enabled() {
            return Err(invalid("Provider sessions require the standard chat loop."));
        }
        let model = p["model"]
            .as_str()
            .ok_or_else(|| invalid("Choose a model."))?;
        require_real_model(Some(model))?;
        if !id.is_empty() && !self.has_cached_catalog_model(id, model)? {
            return Err(invalid("Select the provider again to refresh its models."));
        }

        let sid = format!("s_{}", uuid::Uuid::new_v4().simple());
        let (journal, is_managed) = if self.config.folderless {
            if p.get("cwd").is_some_and(|v| !v.is_null()) {
                return Err(invalid("A paired chat requires a null workspace."));
            }
            std::fs::create_dir(self.config.kepik_home.join("sessions").join(&sid))?;
            let mut journal = Journal::new(&self.config.kepik_home, &sid)?;
            let mut meta = json!({
                "cwd": Value::Null,
                "folderless": true,
                "parent": Value::Null,
                "model": model,
            });
            if !id.is_empty() {
                meta["connection"] = json!(id);
            }
            if let Some(facts) = self.facts_snapshot(id, model) {
                meta["model_facts"] = facts;
            }
            journal.emit("meta", meta)?;
            (journal, false)
        } else {
            let (cwd_path, is_managed) = self.resolve_session_workspace(p)?;
            let mut journal =
                Journal::create_session(&self.config.kepik_home, &sid, &cwd_path, None, model)?;
            if !id.is_empty() || is_managed {
                let mut update = serde_json::Map::new();
                if let Some(facts) = self.facts_snapshot(id, model) {
                    update.insert("model_facts".into(), facts);
                }
                if !id.is_empty() {
                    update.insert("connection".into(), json!(id));
                }
                if is_managed {
                    update.insert("managed_space".into(), json!(true));
                }
                journal.emit("meta", Value::Object(update))?;
            }
            (journal, is_managed)
        };

        let summary = summary_from_journal(&sid, &journal, &journal.meta());
        self.sessions
            .write()
            .expect("daemon session registry lock poisoned")
            .insert(sid.clone(), summary.clone());

        let mut session_val = json!(summary);
        session_val["folderless"] = json!(self.config.folderless);
        session_val["managed_space"] = json!(is_managed);
        Ok(json!({
            "session": session_val,
            "session_id": sid,
            "model": model,
            "provider": id,
            "managed_space": is_managed,
        }))
    }

    async fn providers_switch_model(&self, p: &Value, id: &str) -> io::Result<Value> {
        if self.config.deepthink_controller_enabled() {
            return Err(invalid("Provider sessions require the standard chat loop."));
        }
        let model = p["model"]
            .as_str()
            .ok_or_else(|| invalid("Choose a model."))?;
        if id.is_empty() {
            if self
                .model_catalog
                .resolve_endpoint(&self.config)
                .base_url
                .is_empty()
                && self.config.first_party_route().is_none()
            {
                return Err(invalid("Default connection unavailable."));
            }
        } else if !self.has_cached_catalog_model(id, model)? {
            return Err(invalid("Select the provider again to refresh its models."));
        }
        require_real_model(Some(model))?;

        let sid = session_id_from(p, "switch_model")?;
        let journal = self.open_client_journal(sid)?;
        let meta = journal.meta();
        if subagent_thread::is_child(sid, &meta) {
            return Err(invalid("Select a conversation."));
        }
        if self.config.folderless {
            if p.get("cwd").is_some_and(|v| !v.is_null()) {
                return Err(invalid("Select a conversation in this folder."));
            }
        } else if let Some(req_cwd) = p
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            if !meta
                .get("cwd")
                .and_then(Value::as_str)
                .is_some_and(|cwd| session_cwd_matches(cwd, req_cwd))
            {
                return Err(invalid("Select a conversation in this folder."));
            }
        }

        self.switch_provider_model(sid, meta, id, model).await
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_route_fixture_tests::{read_request, write_response};
    use super::super::settings::Settings;
    use super::super::Daemon;
    use crate::config::DaemonConfig;
    use kepik_types::RpcRequest;
    use serde_json::{json, Value};
    use std::sync::Arc;
    use tokio::net::TcpListener;

    fn mobile(home: &std::path::Path) -> Daemon {
        let mut d = Daemon::new(DaemonConfig::loopback(home)).unwrap();
        d.settings = Arc::new(Settings::with_mobile_providers(home, None, true));
        d
    }

    #[tokio::test]
    async fn providers_require_mobile_opt_in_and_never_bypass_paired_control() {
        let root = tempfile::tempdir().unwrap();
        let isolated = Daemon::new(DaemonConfig::loopback(root.path())).unwrap();
        for params in [
            json!({"op":"status"}),
            json!({"op":"save_key","provider":"openai","key":"synthetic-key"}),
            json!({"op":"connect","provider":"chatgpt"}),
        ] {
            let denied = isolated.providers_request(&params).await.unwrap_err();
            assert!(denied.to_string().contains("KEPIK_MOBILE_PROVIDERS=1"));
        }
        let unpaired = mobile(root.path());
        let res = unpaired
            .handle_request(RpcRequest::new("1", "providers", json!({"op": "status"})))
            .await;
        assert!(res.error.is_none(), "{res:?}");
        let result = res.result.unwrap();
        assert!(result["presets"].is_array());
        assert_eq!(result["custom_providers"], true);
        assert!(result.get("default_available").is_some());

        let mut paired = Daemon::new(DaemonConfig::loopback(root.path())).unwrap();
        paired.settings = Arc::new(Settings::with_mobile_providers(
            root.path(),
            Some("test-ui".into()),
            true,
        ));
        let denied = paired
            .handle_request(RpcRequest::new("2", "providers", json!({"op": "status"})))
            .await;
        assert!(denied.error.is_some());
        let allowed = paired
            .handle_request(RpcRequest::new(
                "3",
                "providers",
                json!({"op": "status", "control": "test-ui"}),
            ))
            .await;
        assert!(allowed.error.is_none(), "{allowed:?}");
    }

    #[tokio::test]
    async fn providers_default_catalog_and_account_updates_keep_the_default_route() {
        let root = tempfile::tempdir().unwrap();
        let mut d = mobile(root.path());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        d.config.provider_base_url = format!("http://{}", listener.local_addr().unwrap());
        d.config.provider_api_key = "synthetic-default-key".into();
        let server = tokio::spawn(async move {
            let (mut socket, _) =
                read_request(&listener, "GET /v1/models", "synthetic-default-key").await;
            write_response(
                &mut socket,
                "application/json",
                r#"{"data":[{"id":"local-default"}]}"#,
            )
            .await;
        });
        let default = d
            .providers_request(&json!({"op":"connect","provider":""}))
            .await
            .unwrap();
        assert_eq!(default["models"][0]["id"], "local-default");
        server.await.unwrap();
        let saved = d
            .providers_request(
                &json!({"op":"save_key","provider":"openrouter","key":"synthetic-other-key"}),
            )
            .await
            .unwrap();
        assert_eq!(saved["router"], true);
        let forgotten = d
            .providers_request(&json!({"op":"forget_key","provider":"openrouter"}))
            .await
            .unwrap();
        assert_eq!(forgotten["router"], false);
        for snapshot in [default, saved, forgotten] {
            assert_eq!(snapshot["default_available"], true);
            assert!(snapshot["default_model"].is_string());
            assert_eq!(snapshot["can_import"], false);
            let public = snapshot.to_string();
            assert!(!public.contains("synthetic-default-key"));
            assert!(!public.contains("synthetic-other-key"));
            assert!(!public.contains(&d.config.provider_base_url));
        }
    }

    #[tokio::test]
    async fn providers_start_allocates_managed_space_and_default_provider() {
        let root = tempfile::tempdir().unwrap();
        let d = mobile(root.path());
        let started = d
            .handle_request(RpcRequest::new(
                "1",
                "providers",
                json!({"op": "start", "provider": "", "model": "fixture-default"}),
            ))
            .await;
        assert!(started.error.is_none(), "{started:?}");
        let result = started.result.unwrap();
        assert_eq!(result["managed_space"], true);
        assert_eq!(result["model"], "fixture-default");
        assert_eq!(result["session"]["managed_space"], true);
        let sid = result["session_id"].as_str().unwrap();
        let cwd = result["session"]["cwd"].as_str().unwrap();
        assert!(std::path::Path::new(cwd).is_dir());
        assert!(cwd.replace('\\', "/").contains("/conversations/"));
        let journal = d.open_client_journal(sid).unwrap();
        assert!(!journal.meta().contains_key("connection"));
        assert_eq!(journal.meta()["managed_space"], true);
    }

    #[tokio::test]
    async fn providers_preview_save_connect_switch_and_remove_custom_provider() {
        let root = tempfile::tempdir().unwrap();
        let d = mobile(root.path());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        // Both preview and connect perform discovery. Pin every request and
        // its credential, including the per-model detail requests.
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut socket, _) =
                    read_request(&listener, "GET /v1/models", "fixture-key").await;
                write_response(
                    &mut socket,
                    "application/json",
                    r#"{"data":[{"id":"local-alpha"},{"id":"local-beta"}]}"#,
                )
                .await;
                for model in ["local-alpha", "local-beta"] {
                    let path = format!("GET /v1/models/{model}");
                    let (mut socket, _) = read_request(&listener, &path, "fixture-key").await;
                    let card = json!({"id":model,"context_length":4096});
                    write_response(&mut socket, "application/json", &card.to_string()).await;
                }
            }
        });

        let preview = d
            .providers_request(&json!({
                "op": "preview_provider",
                "base_url": base_url,
                "key": "fixture-key",
                "label": "Local Mock"
            }))
            .await
            .unwrap();
        let preview_id = preview["preview_id"].as_str().unwrap().to_owned();
        assert_eq!(preview["preview_models"][0]["id"], "local-alpha");

        assert_eq!(preview["preview_models"][0]["context_length"], 4096);
        let saved_custom = d
            .providers_request(&json!({
                "op": "save_provider",
                "preview_id": preview_id,
                "key": "fixture-key"
            }))
            .await
            .unwrap();
        assert!(!saved_custom.to_string().contains("fixture-key"));
        let cid = saved_custom["saved_provider"].as_str().unwrap().to_owned();
        let connected = d
            .providers_request(&json!({"op": "connect", "provider": cid}))
            .await
            .unwrap();
        assert_eq!(connected["models"][1]["id"], "local-beta");
        assert_eq!(connected["models"][1]["context_length"], 4096);
        assert!(connected["default_available"].is_boolean());
        assert!(!connected.to_string().contains("fixture-key"));
        server.await.unwrap();

        let started = d
            .providers_request(&json!({
                "op": "start",
                "provider": cid,
                "model": "local-alpha"
            }))
            .await
            .unwrap();
        assert_eq!(started["managed_space"], true);
        let sid = started["session_id"].as_str().unwrap().to_owned();

        let switched = d
            .providers_request(&json!({
                "op": "switch_model",
                "session_id": sid,
                "provider": cid,
                "model": "local-beta"
            }))
            .await
            .unwrap();
        assert_eq!(switched["accepted"], true);
        assert_eq!(switched["model"], "local-beta");
        assert_eq!(switched["custom_provider_id"], cid);
        assert_eq!(switched["provider"], cid);

        let revision = connected["presets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == cid)
            .unwrap()["revision"]
            .clone();
        let removed = d
            .providers_request(&json!({
                "op": "remove_provider",
                "provider": cid,
                "revision": revision
            }))
            .await
            .unwrap();
        assert_eq!(removed["removed_provider"], cid);
    }

    #[tokio::test]
    async fn providers_switches_models_on_the_selected_subscription() {
        let root = tempfile::tempdir().unwrap();
        let d = mobile(root.path());
        d.settings.fixture_key("go", "fixture-go-key");
        d.providers_request(&json!({"op": "connect", "provider": "go", "model": "glm-5"}))
            .await
            .unwrap();
        let go_started = d
            .providers_request(&json!({"op": "start", "provider": "go", "model": "glm-5"}))
            .await
            .unwrap();
        let go_sid = go_started["session_id"].as_str().unwrap();
        d.providers_request(&json!({"op": "connect", "provider": "go", "model": "glm-5.4"}))
            .await
            .unwrap();
        let switched = d
            .providers_request(&json!({
                "op": "switch_model",
                "session_id": go_sid,
                "provider": "go",
                "model": "glm-5.4"
            }))
            .await
            .unwrap();
        assert_eq!(switched["model"], "glm-5.4");
        assert_eq!(switched["connection_name"], "OpenCode Go");
    }

    #[tokio::test]
    async fn providers_start_rejects_retired_zai_and_unlisted_models() {
        let root = tempfile::tempdir().unwrap();
        let d = mobile(root.path());
        for malformed in [
            json!({"op":"start","model":"fixture"}),
            json!({"op":"start","provider":false,"model":"fixture"}),
        ] {
            assert!(d.providers_request(&malformed).await.is_err());
        }
        assert!(d
            .providers_request(&json!({"op": "start", "provider": "zai", "model": "glm-5.4"}))
            .await
            .is_err());
        assert!(d
            .providers_request(&json!({"op": "start", "provider": "openai", "model": "gpt-5"}))
            .await
            .is_err());
        let _: Value = d.providers_request(&json!({"op": "status"})).await.unwrap();
    }

    #[tokio::test]
    async fn mobile_providers_flag_accepts_truthy_values_and_hides_can_import() {
        use super::super::settings::parse_mobile_providers_flag;

        for truthy in ["1", "true", "TRUE", " True ", "yes", "YES", "on", " ON "] {
            assert!(
                parse_mobile_providers_flag(Some(truthy)),
                "expected {truthy:?} to enable KEPIK_MOBILE_PROVIDERS"
            );
        }
        for falsy in [
            None,
            Some(""),
            Some("0"),
            Some("false"),
            Some("no"),
            Some("off"),
            Some("2"),
        ] {
            assert!(
                !parse_mobile_providers_flag(falsy),
                "expected {falsy:?} to disable KEPIK_MOBILE_PROVIDERS"
            );
        }

        let root = tempfile::tempdir().unwrap();
        for flag in ["true", "1"] {
            let mut d = Daemon::new(DaemonConfig::loopback(root.path())).unwrap();
            d.config.provider_base_url = "https://example.test/v1".into();
            d.config.provider_api_key = "synthetic-default-key".into();
            d.settings = Arc::new(Settings::with_mobile_providers(
                root.path(),
                None,
                parse_mobile_providers_flag(Some(flag)),
            ));

            let res = d
                .handle_request(RpcRequest::new("1", "providers", json!({"op": "status"})))
                .await;
            assert!(res.error.is_none(), "flag={flag}: {res:?}");
            let result = res.result.unwrap();
            assert_eq!(result["default_available"], true);
            assert_eq!(result["can_import"], false);

            // Desktop settings helper keeps can_import=true untouched.
            let desktop_info = d.with_default_provider(d.settings.account_info());
            assert_eq!(desktop_info["can_import"], true);
        }
    }
}

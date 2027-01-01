//! Facts about the model of one conversation: what the service reports, what
//! the person set, and what Kepik can send on this connection.
use super::*;
use kepik_core::provider::chat_reasoning::{ReasoningControl, ReasoningField, ReasoningLevel};
use kepik_core::provider::gemini::documented_levels;
use kepik_core::provider::InputPolicy;
use std::collections::BTreeSet;
use std::time::Duration;

const KINDS: [&str; 4] = ["vision", "video", "audio", "file"];
const SAVED: [&str; 10] = [
    "vision",
    "video",
    "audio",
    "file",
    "tools",
    "reasoning",
    "reasoning_levels",
    "reasoning_default",
    "reasoning_field",
    "reasoning_origin",
];
const DETECTION_INTERVAL: Duration = Duration::from_secs(300);
/// Waits after a read that failed. The last one repeats.
const DETECTION_RETRIES: [Duration; 3] = [
    Duration::from_secs(15),
    Duration::from_secs(60),
    DETECTION_INTERVAL,
];
const SAVED_FACTS_FRESH_SECS: u64 = 24 * 60 * 60;

/// Background reads of one account's model list.
#[derive(Default)]
pub(super) struct Detection {
    running: bool,
    failures: usize,
    next: Option<Instant>,
    /// Conversations to tell when the facts arrive.
    waiting: BTreeSet<String>,
}

/// Kinds of attachment a turn may carry as real content.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::daemon) struct ModelInputs {
    /// The person said this model cannot read images.
    pub images_refused: bool,
    pub send: InputPolicy,
}

pub(in crate::daemon) struct SessionModel {
    protocol: Option<ProviderProtocol>,
    stateless: bool,
    provider: String,
    own: overrides::ModelOverride,
    /// The person's choices over the service's facts.
    row: Value,
    /// The loaded model list names this model.
    listed: bool,
    /// The conversation keeps facts read less than a day ago.
    saved_recently: bool,
}

impl SessionModel {
    pub fn reasoning(&self) -> Option<ReasoningControl> {
        let control = ReasoningControl::from_row(&self.row);
        match self.protocol? {
            ProviderProtocol::OpenAi => control,
            ProviderProtocol::Gemini => control?.for_gemini(),
            _ => None,
        }
    }

    fn sendable(&self) -> InputPolicy {
        self.protocol.map_or(
            InputPolicy {
                vision: false,
                audio: false,
                video: false,
                file: false,
            },
            |protocol| InputPolicy::sendable(protocol, self.stateless),
        )
    }

    pub fn inputs(&self) -> ModelInputs {
        let can = self.sendable();
        // Images keep going out unless the person said No: a service can
        // list its own model wrongly. Other kinds need a clear yes.
        let yes = |name: &str| self.row[name] == true;
        let images_refused = self.own.fact("vision") == Some(false);
        ModelInputs {
            images_refused,
            send: InputPolicy {
                vision: !images_refused,
                audio: can.audio && yes("audio"),
                video: can.video && yes("video"),
                file: can.file && yes("file"),
            },
        }
    }

    pub fn describe_inputs(&self) -> Value {
        let can = self.sendable();
        let sendable = [can.vision, can.video, can.audio, can.file];
        Value::Object(
            KINDS
                .iter()
                .zip(sendable)
                .map(|(name, sendable)| {
                    let value = self.row[*name].as_bool();
                    let source = if self.own.fact(name).is_some() {
                        Some("person")
                    } else {
                        value.map(|_| "service")
                    };
                    let fact = json!({"value":value,"source":source,"sendable":sendable});
                    ((*name).to_owned(), fact)
                })
                .collect(),
        )
    }
}

impl Settings {
    pub(super) fn overrides(&self) -> Arc<overrides::Table> {
        self.own_facts.lock().unwrap().read(&self.home)
    }

    /// A model list as clients see it. The cached list keeps the service's
    /// own facts.
    pub(in crate::daemon) fn project_models(&self, provider: &str, models: &[Value]) -> Value {
        self.project_rows(provider, models, |_| provider == "google")
    }

    /// `gemini` tells which models of this connection use Google's own API.
    fn project_rows(
        &self,
        provider: &str,
        models: &[Value],
        gemini: impl Fn(&str) -> bool,
    ) -> Value {
        let mut rows = custom::public_models(models);
        let table = self.overrides();
        let models = table.get(overrides::slot(provider));
        let native = matches!(provider, "chatgpt" | "openai" | "anthropic");
        for row in rows.as_array_mut().into_iter().flatten() {
            if native {
                row["reasoning_configurable"] = json!(false);
            }
            let id = row["id"].as_str().unwrap_or_default().to_owned();
            let own = models.and_then(|models| models.get(&id));
            project_row(row, &id, own, gemini(&id));
        }
        rows
    }
}

/// The person's choices over the facts of one model. Google does not list
/// levels: they come from its documentation, by exact ID.
fn project_row(row: &mut Value, model: &str, own: Option<&overrides::ModelOverride>, gemini: bool) {
    if gemini {
        row["reasoning_protocol"] = json!("gemini");
        if let Some(control) = documented_levels(model) {
            control.describe(row);
        }
    }
    let Some(own) = own else { return };
    own.project(row);
    if gemini && own.sets_reasoning() {
        let control = ReasoningControl::from_row(row).and_then(ReasoningControl::for_gemini);
        overrides::clear_levels(row);
        if let Some(control) = control {
            control.describe(row);
        }
    }
}

/// Levels Google's field cannot carry are refused, not dropped in silence.
fn check_gemini_levels(change: &Value) -> io::Result<()> {
    if !change["reasoning_field"].is_null() {
        return Err(invalid(
            "Gemini has only one request field for its reasoning level.",
        ));
    }
    let levels = change["reasoning_levels"].as_array();
    let accepted = |level: &Value| {
        level
            .as_str()
            .and_then(ReasoningLevel::parse)
            .is_some_and(|level| ReasoningField::ThinkingLevel.accepts(level))
    };
    if levels.is_some_and(|levels| !levels.iter().all(accepted)) {
        return Err(invalid(
            "Gemini accepts the levels minimal, low, medium, high and xhigh.",
        ));
    }
    Ok(())
}

impl Daemon {
    /// The request protocol of a connection and whether OpenAI serves it
    /// directly. No credential is read here.
    fn connection_protocol(&self, id: &str, model: &str) -> (Option<ProviderProtocol>, bool) {
        match id {
            "" => match self.config.first_party_route() {
                Some(route) => (Some(route.protocol()), true),
                None => (ProviderClient::default_protocol(model).ok(), false),
            },
            "chatgpt" | "openai" => (Some(ProviderProtocol::OpenAiResponses), true),
            "anthropic" => (Some(ProviderProtocol::Anthropic), false),
            "google" => (Some(ProviderProtocol::Gemini), false),
            _ if self.is_chat_connection(id) => (Some(ProviderProtocol::OpenAi), false),
            _ => (None, false),
        }
    }

    pub(super) fn is_chat_connection(&self, id: &str) -> bool {
        id != "zai"
            && (matches!(id, "openrouter" | "compatible")
                || custom::is_id(id)
                || presets::find(id).is_some())
    }

    /// Connections where the person can set the levels of a model.
    pub(super) fn takes_levels(&self, id: &str) -> bool {
        id == "google" || self.is_chat_connection(id)
    }

    /// What the loaded model list says. `None` when the list is not loaded or
    /// does not name this exact model.
    fn reported_row(&self, id: &str, model: &str) -> Option<Value> {
        if id.is_empty() {
            let endpoint = self.model_catalog.resolve_endpoint(&self.config);
            let mut row = self.model_catalog.reported_facts(&endpoint, model)?;
            row["id"] = json!(model);
            return Some(row);
        }
        let id = overrides::slot(id);
        let pool = self.provider_pool(id).ok()?;
        let cache = self.settings.catalog.lock().unwrap();
        active_catalog(&cache, id, &pool)?
            .models
            .iter()
            .find(|row| row["id"] == model)
            .cloned()
    }

    pub(in crate::daemon) fn projected_row(&self, id: &str, model: &str) -> Value {
        let gemini = self.connection_protocol(id, model).0 == Some(ProviderProtocol::Gemini);
        self.reported_row(id, model)
            .or_else(|| gemini.then(|| json!({"id":model})))
            .map(|row| self.settings.project_rows(id, &[row], |_| gemini)[0].take())
            .unwrap_or_default()
    }

    pub(in crate::daemon) fn project_default_models(&self, result: &mut Value) {
        let Some(rows) = result.get_mut("models").and_then(Value::as_array_mut) else {
            return;
        };
        let endpoint = self.model_catalog.resolve_endpoint(&self.config);
        let mut configurable = false;
        for row in rows.iter_mut() {
            let Some(model) = row["id"].as_str() else {
                continue;
            };
            let protocol = self.connection_protocol("", model).0;
            let chat = protocol == Some(ProviderProtocol::OpenAi);
            let gemini = protocol == Some(ProviderProtocol::Gemini);
            configurable |= chat || gemini;
            if !chat && !gemini {
                row["reasoning_configurable"] = json!(false);
            } else if let Some(Value::Object(facts)) =
                self.model_catalog.reported_facts(&endpoint, model)
            {
                row.as_object_mut().unwrap().extend(facts);
            }
        }
        result["models"] = self.settings.project_rows("", rows, |model| {
            self.connection_protocol("", model).0 == Some(ProviderProtocol::Gemini)
        });
        result["reasoning_configurable"] = json!(configurable);
    }

    /// Facts to keep with a conversation. Model lists only live in memory,
    /// and a saved reasoning level must still work after a restart.
    pub(crate) fn facts_snapshot(&self, id: &str, model: &str) -> Option<Value> {
        let row = self.reported_row(id, model)?;
        let mut facts = json!({"provider":id,"model":model,"at":unix_seconds()});
        for key in SAVED {
            if !row[key].is_null() {
                facts[key] = row[key].clone();
            }
        }
        Some(facts)
    }

    pub(in crate::daemon) fn session_model(
        &self,
        meta: &Map<String, Value>,
        model: &str,
    ) -> SessionModel {
        let provider = meta
            .get("connection")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let saved = meta
            .get("model_facts")
            .filter(|facts| facts["provider"] == provider && facts["model"] == model);
        let saved_recently = saved
            .and_then(|facts| facts["at"].as_u64())
            .is_some_and(|at| unix_seconds().saturating_sub(at) < SAVED_FACTS_FRESH_SECS);
        let reported = self.reported_row(provider, model);
        let listed = reported.is_some();
        let reported = reported.or_else(|| saved.cloned());
        let own = self
            .settings
            .overrides()
            .get(overrides::slot(provider))
            .and_then(|models| models.get(model))
            .cloned();

        let mut row = reported.unwrap_or_else(|| json!({}));
        let (protocol, direct) = self.connection_protocol(provider, model);
        let gemini = protocol == Some(ProviderProtocol::Gemini);
        project_row(&mut row, model, own.as_ref(), gemini);
        SessionModel {
            protocol,
            // Direct Responses connections replay their own encrypted items.
            stateless: direct && protocol == Some(ProviderProtocol::OpenAiResponses),
            provider: provider.to_owned(),
            own: own.unwrap_or_default(),
            row,
            listed,
            saved_recently,
        }
    }

    pub(super) fn fit_route(
        &self,
        mut route: TurnRoute,
        meta: &Map<String, Value>,
        model: &str,
    ) -> TurnRoute {
        let facts = self.session_model(meta, model);
        route.inputs = facts.inputs();
        let mut client = route
            .client
            .with_learned_reasoning(self.settings.learned_reasoning.clone())
            .with_input_policy(route.inputs.send);
        client = client.with_chat_reasoning(model, facts.reasoning());
        if facts.own.fact("tools") == Some(false) {
            client = client.without_tools();
        }
        route.client = client;
        route
    }

    pub(super) fn tools_refused(&self, id: &str, model: &str) -> bool {
        self.settings
            .overrides()
            .get(overrides::slot(id))
            .and_then(|models| models.get(model))
            .is_some_and(|own| own.fact("tools") == Some(false))
    }

    pub(in crate::daemon) fn describe_reasoning(
        &self,
        sid: &str,
        meta: &Map<String, Value>,
    ) -> Value {
        use kepik_core::engine::{session_effort, session_effort_levels};
        let text = |key: &str| meta.get(key).and_then(Value::as_str);
        let model = text("model").unwrap_or_default();
        let selection = text("reasoning_effort").unwrap_or("default");
        let provider = text("connection").unwrap_or_default();
        let (protocol, direct) = self.connection_protocol(provider, model);
        let protocol = protocol.filter(|_| {
            !self.deepthink_controller_routes_chat(|| {
                self.deepthink_adapters.lock().unwrap().is_some()
            })
        });
        let mut state = json!({"session_id":sid,"model":model,"provider":provider,
            "levels":[],"choices":[],"supported":false,"effort":null,"override":selection,
            "field":null,"origin":null,"default":null,
            "configurable":false});
        if let Some(protocol @ (ProviderProtocol::OpenAi | ProviderProtocol::Gemini)) = protocol {
            state["configurable"] = json!(true);
            if protocol == ProviderProtocol::Gemini {
                state["reasoning_protocol"] = json!("gemini");
            }
            let Some(control) = self.session_model(meta, model).reasoning() else {
                return state;
            };
            let chosen = control.select(Some(selection));
            let levels: Vec<_> = control.levels().iter().map(|level| level.name()).collect();
            state["choices"] = std::iter::once("default").chain(levels.clone()).collect();
            state["levels"] = json!(levels);
            state["supported"] = json!(true);
            state["effort"] = json!(chosen.map(|level| level.name()));
            // A level that left the list is not sent. Do not show it as set.
            state["override"] = json!(chosen.map_or("default", |level| level.name()));
            // Gemini leaves no choice of field.
            if protocol == ProviderProtocol::OpenAi {
                state["field"] = json!(control.field().name());
            }
            state["origin"] = json!(control.origin().name());
            state["default"] = json!(control.default_level().map(|level| level.name()));
        } else if let Some(protocol) = protocol {
            let levels = session_effort_levels(model, protocol, direct);
            if !levels.is_empty() {
                let effort = session_effort(model, protocol, direct, Some(selection));
                state["choices"] = ["default", "off"].iter().chain(levels).copied().collect();
                state["levels"] = json!(levels);
                state["supported"] = json!(true);
                state["effort"] = json!(effort.map_or("off", |level| level.wire_name()));
                state["origin"] = json!("verified");
            }
        }
        state
    }

    /// Read the service's model list in the background when a conversation
    /// needs facts nothing here holds, then tell every conversation that
    /// asked meanwhile. Call this before describing the model to a client, so
    /// facts that arrive in between are in the reply or published after it.
    ///
    /// The launch endpoint is contacted only when `asked` for its levels:
    /// opening a conversation or sending a turn makes no extra request there.
    pub(in crate::daemon) fn detect_model_facts(
        &self,
        sid: &str,
        meta: &Map<String, Value>,
        asked: bool,
    ) {
        let Some(model) = meta.get("model").and_then(Value::as_str) else {
            return;
        };
        let facts = self.session_model(meta, model);
        if facts.protocol != Some(ProviderProtocol::OpenAi)
            || facts.listed
            || facts.saved_recently
            || facts.own.sets_reasoning()
            || subagent_thread::is_child(sid, meta)
        {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let daemon = self.clone();
        let sid = sid.to_owned();
        let id = facts.provider;
        if id.is_empty() && !asked {
            return;
        }
        let slot = overrides::slot(&id).to_owned();
        let Ok(pool) = self.provider_pool(&slot) else {
            return;
        };
        let client = match slot.as_str() {
            "openrouter" => Self::router_for(&pool),
            _ => self.compatible_for(&slot, &pool),
        };
        if client.is_err() {
            return;
        }
        let key = (id.clone(), pool.active, pool.revision);
        {
            let mut detections = self.settings.detections.lock().unwrap();
            let detection = detections.entry(key.clone()).or_default();
            detection.waiting.insert(sid);
            if detection.running || detection.next.is_some_and(|at| Instant::now() < at) {
                return;
            }
            detection.running = true;
        }
        runtime.spawn(async move {
            let found = if id.is_empty() {
                let list = daemon.model_catalog.models_result(&daemon.config, vec![]);
                (list.await["source"] == "provider").then(Default::default)
            } else {
                let read = custom::CatalogRead::Open;
                let list = daemon.connect_models(&id, &pool, read).await.ok();
                list.filter(|list| !list.models.is_empty())
            };
            let same = daemon
                .provider_pool(&slot)
                .is_ok_and(|p| p.active == pool.active && p.revision == pool.revision);
            let read = found.is_some();
            if let Some(found) = found.filter(|_| same) {
                daemon.settings.add_detected(&id, &pool, found);
            }
            let waiting = {
                let mut detections = daemon.settings.detections.lock().unwrap();
                let detection = detections.entry(key.clone()).or_default();
                detection.running = false;
                if !same {
                    detections.remove(&key).unwrap_or_default().waiting
                } else if read {
                    detection.failures = 0;
                    detection.next = Some(Instant::now() + DETECTION_INTERVAL);
                    std::mem::take(&mut detection.waiting)
                } else {
                    let wait = detection.failures.min(DETECTION_RETRIES.len() - 1);
                    detection.failures += 1;
                    detection.next = Some(Instant::now() + DETECTION_RETRIES[wait]);
                    return;
                }
            };
            for sid in waiting {
                if same {
                    daemon.publish_detected(&sid, &id);
                } else if let Ok(journal) = daemon.open_client_journal(&sid) {
                    // The account changed during the read. Ask the new one.
                    daemon.detect_model_facts(&sid, &journal.meta(), true);
                }
            }
        });
    }

    fn publish_detected(&self, sid: &str, id: &str) {
        let Ok(meta) = self.open_client_journal(sid).map(|journal| journal.meta()) else {
            return;
        };
        let text = |key: &str| meta.get(key).and_then(Value::as_str).unwrap_or_default();
        if text("connection") == id && self.session_model(&meta, text("model")).listed {
            self.publish_model_state(sid, &meta);
        }
    }

    /// Facts to write now, or `None` when the conversation holds recent ones.
    /// Only Chat connections depend on what the service lists.
    pub(in crate::daemon) fn facts_to_keep(&self, meta: &Map<String, Value>) -> Option<Value> {
        let text = |key: &str| meta.get(key).and_then(Value::as_str).unwrap_or_default();
        let (id, model) = (text("connection"), text("model"));
        let facts = self.session_model(meta, model);
        if facts.protocol != Some(ProviderProtocol::OpenAi) || facts.saved_recently {
            return None;
        }
        self.facts_snapshot(id, model)
    }

    /// The reasoning state as a live event, with what the model can read.
    pub(crate) fn publish_model_state(&self, sid: &str, meta: &Map<String, Value>) {
        let mut state = self.describe_reasoning(sid, meta);
        let model = state["model"].as_str().unwrap_or_default();
        let inputs = self.session_model(meta, model).describe_inputs();
        state["composer"] = json!({"inputs": inputs});
        self.publish_live(WireEvent::live(
            sid,
            self.next_event_n(sid),
            "reasoning",
            state,
        ));
    }

    /// Tell each open conversation on this connection, and on this model when
    /// one is named, that the person changed its settings.
    pub(in crate::daemon) fn publish_model_settings(&self, id: &str, model: Option<&str>) {
        for sid in self.connections.attached_sessions() {
            let Ok(meta) = self.open_client_journal(&sid).map(|journal| journal.meta()) else {
                continue;
            };
            let text = |key: &str| meta.get(key).and_then(Value::as_str).unwrap_or_default();
            if overrides::slot(text("connection")) == overrides::slot(id)
                && model.is_none_or(|model| model == text("model"))
            {
                self.publish_model_state(&sid, &meta);
            }
        }
    }

    pub(in crate::daemon) fn save_provider(&self, p: &Value) -> io::Result<Value> {
        let info = self.settings.save_custom(p)?;
        if let Some(id) = info["saved_provider"].as_str() {
            self.publish_model_settings(id, None);
        }
        Ok(info)
    }

    /// Store what the person says about one model, for any connection.
    pub(in crate::daemon) fn set_model_override(&self, p: &Value) -> io::Result<Value> {
        let id = p["provider"]
            .as_str()
            .ok_or_else(|| invalid("Choose a connection."))?;
        let model = p["model"]
            .as_str()
            .filter(|model| kepik_core::provider::is_valid_catalog_model_id(model))
            .ok_or_else(|| invalid("Check the model ID."))?;
        if custom::is_id(id) {
            custom::definition(&self.settings.accounts.pool(id)?)?;
        } else if !matches!(id, "" | "chatgpt" | "openai" | "anthropic" | "google")
            && !self.is_chat_connection(id)
        {
            return Err(invalid("Unknown provider."));
        }
        let change = &p["override"];
        let (protocol, _) = self.connection_protocol(id, model);
        if protocol == Some(ProviderProtocol::Gemini) {
            check_gemini_levels(change)?;
        } else if protocol != Some(ProviderProtocol::OpenAi)
            && change.as_object().is_some_and(|c| {
                c.iter()
                    .any(|(k, v)| k.starts_with("reasoning") && !v.is_null())
            })
        {
            return Err(invalid(
                "Kepik already knows the reasoning levels of this connection.",
            ));
        }
        overrides::set(
            &self.settings.home,
            id,
            &[(model.to_owned(), change.clone())],
        )?;
        self.publish_model_settings(id, Some(model));
        let mut info = self.settings.account_info();
        info["provider"] = json!(id);
        info["model"] = json!(model);
        if let Some(sid) = p["session_id"].as_str() {
            if let Ok(journal) = self.open_client_journal(sid) {
                let meta = journal.meta();
                let provider = meta
                    .get("connection")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if overrides::slot(provider) == overrides::slot(id)
                    && meta.get("model").and_then(Value::as_str) == Some(model)
                {
                    info["composer"] = json!({});
                    self.add_model_state(&mut info, sid, &meta);
                }
            }
        }
        info["row"] = self.projected_row(id, model);
        if protocol == Some(ProviderProtocol::Gemini) {
            info["reasoning_protocol"] = json!("gemini");
        }
        Ok(info)
    }
}

impl Settings {
    /// A list the person loaded in the meantime is never replaced.
    fn add_detected(&self, id: &str, pool: &Pool, found: kepik_core::provider::DiscoveredModels) {
        if found.models.is_empty() {
            return;
        }
        self.cache_catalog(
            Catalog {
                provider: id.into(),
                active: pool.active,
                revision: pool.revision,
                manual_selection: None,
                models: found.models,
                fallback_windows: BTreeMap::new(),
                detail_endpoint_unsupported: found.detail_endpoint_unsupported,
                created: Instant::now(),
            },
            true,
        );
    }
}

#[cfg(test)]
mod detection_tests;
#[cfg(test)]
mod tests;

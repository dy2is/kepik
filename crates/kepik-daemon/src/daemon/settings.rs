//! Connection authority belongs to the paired launcher. Selecting a model
//! starts a fresh journal and never retargets a previous conversation.
use super::*;
use crate::{presets, vault};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use crate::provider_routes::resolve_first_party_route_os;
use crate::sign_in::{self, Account};
use kepik_core::provider::ProviderProtocol;
use std::sync::atomic::AtomicU32;
use std::time::Instant;

mod library;
use library::is_child;

type Keys = BTreeMap<String, String>;

#[derive(Default)]
pub(super) struct Settings {
    home: PathBuf,
    keys: Mutex<Keys>,
    memory_only: Arc<AtomicBool>,
    pub control: Option<String>,
    steps: AtomicU32,
    router: Mutex<Option<(String, String)>>,
    account: Arc<tokio::sync::Mutex<Option<Account>>>,
    catalog: Mutex<Option<Catalog>>,
    serial: tokio::sync::Mutex<()>,
    library: Arc<Mutex<library::Cache>>,
}
struct Catalog {
    provider: String,
    models: Vec<Value>,
    created: Instant,
}

fn name(id: &str) -> &'static str {
    match id {
        "chatgpt" => "Using ChatGPT plan",
        "openai" => "OpenAI API",
        "anthropic" => "Anthropic API",
        "google" => "Gemini API (text)",
        "zai" => "Z.ai Coding Plan",
        "openrouter" => "OpenRouter credits",
        "compatible" => "Compatible API",
        _ => presets::find(id).map_or("Default", |p| p.label),
    }
}
const RECONNECT: &str = "Open /connect and sign in to this session's ChatGPT account.";
fn direct(
    provider: &str,
    saved: Option<String>,
) -> io::Result<crate::provider_routes::FirstPartyRoute> {
    resolve_first_party_route_os(&|key| match key {
        "KEPIK_PROVIDER" => Some(provider.into()),
        "KEPIK_MODEL" | "KEPIK_PROVIDER_ACCOUNT" => None,
        // The account picker always selects first-party origins.
        k if k.ends_with("_BASE_URL") => None,
        k if Some(k) == presets::key_name(provider) && saved.is_some() => {
            saved.clone().map(Into::into)
        }
        _ => std::env::var_os(key),
    })
    .ok()
    .flatten()
    .ok_or_else(|| {
        invalid(match provider {
            "openai" => "Set OPENAI_API_KEY before launching Kepik.",
            "google" => "Set GEMINI_API_KEY before launching Kepik.",
            "anthropic" => "Set ANTHROPIC_API_KEY before launching Kepik.",
            _ => "Unsupported connection.",
        })
    })
}
impl Settings {
    pub fn new(home: &Path, control: Option<String>) -> Self {
        let mut settings = Self {
            home: home.into(),
            control,
            ..Self::default()
        };
        if settings.control.as_deref().is_none_or(str::is_empty) {
            return settings;
        }
        if vault::exists(home, "keys") {
            match vault::load(home, "keys") {
                Ok(keys) => settings.keys = Mutex::new(keys),
                Err(_) => settings.memory_only.store(true, Ordering::Relaxed),
            }
        }
        if vault::exists(home, "openrouter") {
            match vault::load(home, "openrouter") {
                Ok(data) => settings.router = Mutex::new(Some(data)),
                Err(_) => settings.memory_only.store(true, Ordering::Relaxed),
            }
        }
        if vault::exists(home, "chatgpt") {
            match vault::load::<Account>(home, "chatgpt") {
                Ok(a) => {
                    settings.account = Arc::new(tokio::sync::Mutex::new(Some(a)));
                    if tokio::runtime::Handle::try_current().is_ok() {
                        settings.refresh();
                    }
                }
                Err(_) => settings.memory_only.store(true, Ordering::Relaxed),
            }
        }
        settings
    }
    fn saved(&self, id: &str) -> Option<String> {
        self.keys.lock().unwrap().get(id).cloned()
    }
    fn key(&self, id: &str) -> Option<String> {
        self.saved(id)
            .or_else(|| std::env::var(presets::key_name(id)?).ok())
            .or_else(|| {
                if id == "google" {
                    std::env::var("GOOGLE_API_KEY").ok()
                } else {
                    None
                }
            })
            .filter(|s| !s.trim().is_empty() && presets::key_allowed(id, s).is_ok())
    }
    fn remember(&self, slot: &str, value: &impl serde::Serialize) {
        if vault::save(&self.home, slot, value).is_err() {
            self.memory_only.store(true, Ordering::Relaxed);
        }
    }
    pub fn steps(&self) -> u32 {
        let selected = self.steps.load(Ordering::Relaxed);
        if selected > 0 {
            selected
        } else {
            kepik_core::budget::TurnBudget::from_env()
                .max_steps
                .unwrap_or(120)
        }
    }
    pub fn label(&self, meta: &Map<String, Value>) -> &'static str {
        name(
            meta.get("connection")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        )
    }
    fn account_info(&self) -> Value {
        let mut info = json!({"connected":false,"steps":self.steps()});
        info["presets"] = json!(presets::PRESETS
            .iter()
            .map(presets::Preset::describe)
            .collect::<Vec<_>>());
        info["keys"] = json!(presets::PRESETS
            .iter()
            .map(|p| p.id)
            .chain(["openai", "google", "anthropic"])
            .filter(|id| self.key(id).is_some())
            .collect::<Vec<_>>());
        info["saved"] = json!(self
            .keys
            .lock()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>());
        info["registration"] =
            json!(sign_in::has_registration(&self.home) || vault::exists(&self.home, "chatgpt"));
        info["router_saved"] = json!(vault::exists(&self.home, "openrouter"));
        if self.memory_only.load(Ordering::Relaxed) {
            info["notice"] =
                json!("Vault unavailable. Check saved accounts. New access may be temporary.");
        }
        info["router"] = json!(self.router.lock().unwrap().is_some());
        if let Ok(guard) = self.account.try_lock() {
            if let Some(account) = guard.as_ref().filter(|a| a.valid()) {
                info["connected"] = json!(true);
                info["account"] = json!(account.label);
            }
        }
        info
    }
    fn refresh(&self) {
        let account = Arc::downgrade(&self.account);
        let home = self.home.clone();
        let warning = self.memory_only.clone();
        tokio::spawn(async move {
            loop {
                let Some(slot) = account.upgrade() else {
                    return;
                };
                let delay = match slot.lock().await.as_ref() {
                    Some(a) if !a.valid() => std::time::Duration::ZERO,
                    Some(a) => a.wait(),
                    None => return,
                };
                drop(slot);
                tokio::time::sleep(delay).await;
                let Some(slot) = account.upgrade() else {
                    return;
                };
                let mut guard = slot.lock().await;
                let Some(a) = guard.as_mut() else { return };
                if a.wait() > std::time::Duration::from_secs(10) {
                    continue;
                }
                if a.renew().await.is_err() {
                    a.access.clear();
                    return;
                }
                if vault::save(&home, "chatgpt", a).is_err() {
                    warning.store(true, Ordering::Relaxed);
                }
            }
        });
    }
}
impl Daemon {
    // Prevent a resumed session from switching to a new endpoint or key.
    fn binding(&self, id: &str) -> io::Result<String> {
        use sha2::{Digest, Sha256};
        let (origin, key) = if id == "compatible" {
            let endpoint = self.model_catalog.resolve_endpoint(&self.config);
            (endpoint.base_url, endpoint.api_key)
        } else {
            (
                id.into(),
                self.settings
                    .key(id)
                    .ok_or_else(|| invalid("This key was removed. Use /connect."))?,
            )
        };
        Ok(format!(
            "{:x}",
            Sha256::digest(format!("kepik-v1\0{origin}\0{key}").as_bytes())
        ))
    }
    fn router_client(&self, expected: Option<&str>) -> io::Result<ProviderClient> {
        let guard = self.settings.router.lock().unwrap();
        let (_, key) = guard
            .as_ref()
            .filter(|(binding, _)| expected.is_none_or(|id| id == binding))
            .ok_or_else(|| invalid("This OpenRouter connection ended. Open /connect."))?;
        ProviderClient::with_direct_protocol(
            "https://openrouter.ai/api",
            key,
            ProviderProtocol::OpenAi,
        )
        .map_err(|_| invalid("OpenRouter connection unavailable."))
    }

    fn compatible_client(&self, id: &str) -> io::Result<ProviderClient> {
        let (base, key) = if id == "zai" {
            return Err(invalid(presets::RETIRED_ZAI));
        } else if let Some(preset) = presets::find(id) {
            let key = self
                .settings
                .key(id)
                .ok_or_else(|| invalid("Enter a key for this provider."))?;
            (preset.origin.to_owned(), key)
        } else {
            if self.config.first_party_route().is_some() {
                return Err(invalid(
                    "Unset KEPIK_PROVIDER before selecting a compatible endpoint.",
                ));
            }
            let endpoint = self.model_catalog.resolve_endpoint(&self.config);
            (endpoint.base_url, endpoint.api_key)
        };
        ProviderClient::with_direct_protocol(base, key, ProviderProtocol::OpenAi)
            .map_err(|_| invalid("Check KEPIK_BASE_URL and the compatible endpoint configuration."))
    }

    async fn connect_models(&self, id: &str) -> io::Result<Vec<Value>> {
        let unavailable =
            |_| invalid("Cannot load this provider's models. Check access and connectivity.");
        match id {
            "chatgpt" => {
                let mut account = self.settings.account.lock().await;
                if !account.as_ref().is_some_and(Account::valid) {
                    let login = if let Some(mut old) = account.take() {
                        if old.renew().await.is_ok() {
                            old
                        } else {
                            sign_in::login(&self.config.kepik_home).await?
                        }
                    } else {
                        sign_in::login(&self.config.kepik_home).await?
                    };
                    self.settings.remember("chatgpt", &login);
                    *account = Some(login);
                    self.settings.refresh();
                }
                let access = account.as_ref().unwrap().access.clone();
                drop(account);
                sign_in::models(&access).await
            }
            "openrouter" => {
                let linked = self.settings.router.lock().unwrap().is_some();
                if !linked {
                    let key = sign_in::openrouter().await?;
                    let data = (uuid::Uuid::new_v4().simple().to_string(), key);
                    self.settings.remember("openrouter", &data);
                    *self.settings.router.lock().unwrap() = Some(data);
                }
                let client = self.router_client(None)?;
                let models = client.list_models().await.map_err(unavailable)?;
                Ok(models.into_iter().map(|m| json!({"id":m.id})).collect())
            }
            "zai" => Err(invalid(presets::RETIRED_ZAI)),
            _ if id == "compatible" || presets::find(id).is_some() => {
                let client = self.compatible_client(id)?;
                if let Some(plan) = presets::plan(id).filter(|p| !p.models.is_empty()) {
                    return Ok(plan
                        .models
                        .iter()
                        .map(|model| json!({"id":model}))
                        .collect());
                }
                if id == "zai-api" {
                    return Ok(vec![json!({"id":"glm-5.4"})]);
                }
                // Go publishes a public catalog outside the inference protocol path.
                // Keep the credential out of this request.
                let catalog = if id == "go" {
                    ProviderClient::with_direct_protocol(
                        "https://opencode.ai/inference/go",
                        "",
                        ProviderProtocol::OpenAi,
                    )
                    .map_err(unavailable)?
                } else {
                    client
                };
                let list = catalog.list_models().await.map_err(unavailable)?;
                Ok(list.into_iter().map(|m| json!({"id":m.id})).collect())
            }
            "openai" | "anthropic" | "google" => {
                let client = direct(id, self.settings.saved(id))?
                    .build_client()
                    .map_err(unavailable)?;
                let list = client.list_native_models().await.map_err(unavailable)?;
                Ok(list
                    .into_iter()
                    .map(|m| json!({"id":m.id,"label":m.label}))
                    .collect())
            }
            _ => Err(invalid("Unknown provider.")),
        }
    }

    pub(super) async fn settings_request(&self, p: &Value) -> io::Result<Value> {
        let control = self.settings.control.as_deref().filter(|c| !c.is_empty());
        if control.is_none() || control != p["control"].as_str() {
            return Err(invalid("Use kepik launch to manage accounts and limits."));
        }
        if p["op"] == "library" {
            return self.library(p).await;
        }
        if p["op"] == "project_scope" {
            // Only the paired launcher can inspect the opened project path.
            // The public capabilities RPC keeps its staged-workspace contract.
            let files = self.selected_project(p)?;
            return Ok(json!({"effects_workspace": files.workspace_root()}));
        }
        if self.config.folderless && (p.get("cwd") != Some(&Value::Null) || p["op"] == "reference")
        {
            return Err(invalid("No folder is attached to this chat."));
        }
        // Only the paired client can request prompt previews, scoped to its folder.
        // Never put prompt text in the shared session registry or journal metadata.
        if p["op"] == "history" {
            let cwd = if self.config.folderless {
                ""
            } else {
                p["cwd"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| invalid("No workspace."))?
            };
            let mut recent = Vec::new();
            for mut session in self
                .sessions()
                .into_iter()
                .filter(|s| session_cwd_matches(&s.cwd, cwd))
            {
                let Ok(events) = self
                    .open_client_journal(&session.session_id)
                    .and_then(|j| j.read_all())
                else {
                    continue;
                };
                let Some(prompt) = events
                    .iter()
                    .find(|e| e.kind() == Some("user"))
                    .and_then(|e| e.get("text"))
                    .and_then(Value::as_str)
                else {
                    continue;
                };
                if session.title.is_empty() || session.title == session.session_id {
                    session.title = prompt
                        .trim()
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(96)
                        .collect();
                }
                let ts = events
                    .last()
                    .and_then(|e| e.get("ts"))
                    .and_then(Value::as_f64)
                    .unwrap_or_default();
                let branched = events.iter().any(|e| {
                    e.kind() == Some("meta") && e.get("parent").is_some_and(Value::is_string)
                });
                let mut entry = json!(session);
                entry["folderless"] = json!(self.config.folderless);
                if branched {
                    entry["branched"] = json!(true);
                }
                recent.push((ts, entry));
            }
            recent.sort_by(|a, b| b.0.total_cmp(&a.0));
            return Ok(json!({"sessions":recent.into_iter().map(|(_,s)|s).collect::<Vec<_>>()}));
        }
        let _guard = self
            .settings
            .serial
            .try_lock()
            .map_err(|_| invalid("A connection request is still in progress."))?;
        let id = p["provider"].as_str().unwrap_or_default();
        match p["op"].as_str() {
            Some("continue_in_project") => self.continue_in_project(p),
            Some("save_key" | "connect" | "start" | "switch_model") if id == "zai" => {
                Err(invalid(presets::RETIRED_ZAI))
            }
            Some("save_key" | "forget_key") if presets::key_name(id).is_some() || id == "zai" => {
                let mut keys = self.settings.keys.lock().unwrap().clone();
                if keys.is_empty()
                    && vault::exists(&self.settings.home, "keys")
                    && self.settings.memory_only.load(Ordering::Relaxed)
                {
                    return Err(invalid("Unlock your Windows profile to manage saved keys."));
                }
                let save = p["op"] == "save_key";
                if save {
                    let key = p["key"]
                        .as_str()
                        .filter(|s| {
                            !s.is_empty()
                                && s.len() <= 4096
                                && s.bytes().all(|c| c.is_ascii_graphic())
                        })
                        .ok_or_else(|| invalid("Invalid key. Paste one line only."))?;
                    presets::key_allowed(id, key).map_err(invalid)?;
                    keys.insert(id.to_owned(), key.to_owned());
                    self.settings.remember("keys", &keys);
                } else {
                    keys.remove(id);
                    if keys.is_empty() {
                        vault::clear(&self.settings.home, "keys")?;
                    } else {
                        vault::save(&self.settings.home, "keys", &keys)?;
                    }
                }
                *self.settings.keys.lock().unwrap() = keys;
                *self.settings.catalog.lock().unwrap() = None;
                let mut info = self.settings.account_info();
                if info["notice"].is_null() {
                    info["notice"] = json!(if save {
                        "Key encrypted for your Windows account. Select Models to continue."
                    } else {
                        "Saved key removed. Environment keys are unchanged."
                    });
                }
                Ok(info)
            }
            Some("status") => {
                let mut status = self.settings.account_info();
                status["default_model"] = json!(self.configured_default_model());
                status["default_available"] = json!(!self
                    .model_catalog
                    .resolve_endpoint(&self.config)
                    .base_url
                    .is_empty());
                Ok(status)
            }
            Some("steps") => {
                let steps = p["steps"]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|n| *n > 0)
                    .ok_or_else(|| invalid("Choose a positive step limit."))?;
                self.settings.steps.store(steps, Ordering::Relaxed);
                let mut info = self.settings.account_info();
                info["notice"] = json!("Saved for new turns until the daemon stops.");
                Ok(info)
            }
            Some("connect") if id == "usage" => {
                sign_in::browser("https://chatgpt.com/settings/usage")?;
                Ok(self.settings.account_info())
            }
            Some("connect") if id == "forget_router" => {
                vault::clear(&self.settings.home, "openrouter")?;
                *self.settings.router.lock().unwrap() = None;
                *self.settings.catalog.lock().unwrap() = None;
                let mut info = self.settings.account_info();
                info["notice"] =
                    json!("Disconnected locally. Revoke the key at openrouter.ai/settings/keys.");
                Ok(info)
            }
            Some("connect") if id == "logout" => {
                let account = self.settings.account.lock().await.take();
                vault::clear(&self.settings.home, "chatgpt")?;
                sign_in::forget_registration(&self.config.kepik_home)?;
                *self.settings.catalog.lock().unwrap() = None;
                let mut info = self.settings.account_info();
                info["notice"] = json!(if let Some(a) = account {
                    if a.revoke().await.is_ok() {
                        "Signed out of ChatGPT."
                    } else {
                        "Signed out locally. Revoke in ChatGPT settings."
                    }
                } else {
                    "Already signed out."
                });
                Ok(info)
            }
            Some("connect") => {
                *self.settings.catalog.lock().unwrap() = None;
                let models = if let Some(model) = p["model"]
                    .as_str()
                    .filter(|_| presets::find(id).is_some() || id == "compatible")
                {
                    require_real_model(Some(model))?;
                    self.compatible_client(id)?;
                    vec![json!({"id":model})]
                } else {
                    self.connect_models(id).await?
                };
                if models.is_empty() {
                    return Err(invalid("No models available for this account."));
                }
                let mut info = self.settings.account_info();
                info["models"] = json!(models);
                if info["notice"].is_null() {
                    info["notice"] = if let Some(plan) = presets::plan(id) {
                        json!(format!("{} Access depends on your plan.", plan.billing))
                    } else {
                        json!(format!(
                            "{}   Select a model to start a fresh session.",
                            name(id)
                        ))
                    };
                }
                *self.settings.catalog.lock().unwrap() = Some(Catalog {
                    provider: id.into(),
                    models,
                    created: Instant::now(),
                });
                Ok(info)
            }
            Some("repeat") => {
                if self.config.deepthink_controller_enabled() {
                    return Err(invalid("Provider sessions require the standard chat loop."));
                }
                let previous = p["session_id"]
                    .as_str()
                    .ok_or_else(|| invalid("Select a conversation."))?;
                let prior = self.open_client_journal(previous)?.meta();
                if !self.config.folderless {
                    let cwd = p["cwd"].as_str().ok_or_else(|| invalid("No workspace."))?;
                    self.config.project_files_for(Path::new(cwd))?;
                    if !prior
                        .get("cwd")
                        .and_then(Value::as_str)
                        .is_some_and(|s| session_cwd_matches(s, cwd))
                    {
                        return Err(invalid("Select a conversation in this folder."));
                    }
                }
                let model = require_real_model(prior.get("model").and_then(Value::as_str))?;
                let id = prior
                    .get("connection")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid("Select a connection in Settings."))?;
                self.selected_client(previous, &prior, model)?;
                let meta = json!({"cwd":prior["cwd"],"parent":null,"model":model,"connection":id,
                    "connection_identity":prior.get("connection_identity")});
                self.start_paired_session(meta)
            }
            Some(op @ ("start" | "switch_model")) => {
                if self.config.deepthink_controller_enabled() {
                    return Err(invalid("Provider sessions require the standard chat loop."));
                }
                let model = p["model"]
                    .as_str()
                    .ok_or_else(|| invalid("Choose a model."))?;
                let switching = op == "switch_model";
                if switching && !p["provider"].is_string() {
                    return Err(invalid("Choose a connection."));
                }
                if switching && id.is_empty() {
                    if self
                        .model_catalog
                        .resolve_endpoint(&self.config)
                        .base_url
                        .is_empty()
                    {
                        return Err(invalid("Default connection unavailable."));
                    }
                } else {
                    let valid = self
                        .settings
                        .catalog
                        .lock()
                        .unwrap()
                        .as_ref()
                        .is_some_and(|c| {
                            c.provider == id
                                && c.created.elapsed() < std::time::Duration::from_secs(300)
                                && c.models.iter().any(|entry| entry["id"] == model)
                        });
                    if !valid {
                        return Err(invalid("Select the provider again to refresh its models."));
                    }
                }
                let path = if self.config.folderless {
                    None
                } else {
                    let cwd = p["cwd"].as_str().ok_or_else(|| invalid("No workspace."))?;
                    let path = Path::new(cwd);
                    let files = self.config.project_files_for(path)?;
                    let path = files.map_or(path, FsTool::workspace_root);
                    if !path.is_dir() {
                        return Err(invalid("Workspace unavailable."));
                    }
                    Some(path)
                };
                require_real_model(Some(model))?;
                let mut meta = json!({"cwd":path,"parent":null,"model":model,"connection":id});
                if presets::key_name(id).is_some() || id == "compatible" {
                    meta["connection_identity"] = json!(self.binding(id)?);
                }
                if id == "openrouter" {
                    let guard = self.settings.router.lock().unwrap();
                    let (binding, _) = guard
                        .as_ref()
                        .ok_or_else(|| invalid("Connect to OpenRouter first."))?;
                    meta["connection_identity"] = json!(binding);
                }
                if id == "chatgpt" {
                    let guard = self.settings.account.lock().await;
                    let a = guard
                        .as_ref()
                        .filter(|a| a.valid())
                        .ok_or_else(|| invalid(RECONNECT))?;
                    meta["connection_identity"] = json!(a.identity);
                }
                let identity = meta["connection_identity"].clone();
                if switching {
                    let sid = session_id_from(p, "switch_model")?;
                    let journal = self.open_client_journal(sid)?;
                    let mut meta = journal.meta();
                    if is_child(sid, &meta)
                        || path.is_some_and(|root| {
                            !meta.get("cwd").and_then(Value::as_str).is_some_and(|cwd| {
                                session_cwd_matches(cwd, &root.to_string_lossy())
                            })
                        })
                        || (path.is_none() && p.get("cwd") != Some(&Value::Null))
                    {
                        return Err(invalid("Select a conversation in this folder."));
                    }
                    if id.is_empty() {
                        meta.remove("connection");
                    } else {
                        meta.insert("connection".into(), json!(id));
                    }
                    if identity.is_null() {
                        meta.remove("connection_identity");
                    } else {
                        meta.insert("connection_identity".into(), identity.clone());
                    }
                    self.selected_client(sid, &meta, model)?;
                    let mut result = self
                        .send_model_choice(sid, model.into(), Some((id.into(), identity)))
                        .await?;
                    result["connection_name"] = json!(name(id));
                    return Ok(result);
                }
                self.start_paired_session(meta)
            }
            _ => Err(invalid("Unknown settings action.")),
        }
    }

    fn selected_project(&self, p: &Value) -> io::Result<&FsTool> {
        let cwd = p["cwd"]
            .as_str()
            .map(Path::new)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| invalid("Choose a project folder."))?;
        let files = self
            .config
            .project_files_for(cwd)?
            .ok_or_else(|| invalid("Choose a project folder."))?;
        if files.workspace_root().as_os_str() != cwd.as_os_str() {
            return Err(invalid("The selected folder changed. Choose it again."));
        }
        Ok(files)
    }

    fn continue_in_project(&self, p: &Value) -> io::Result<Value> {
        let files = self.selected_project(p)?;
        let id = p["session_id"]
            .as_str()
            .ok_or_else(|| invalid("Choose a conversation."))?;
        // This is the only cross-scope open for continuing a chat. Never
        // retarget the original journal or trust a client-supplied root.
        let mut source = Journal::open_existing(&self.config.kepik_home, id)?;
        let _lease = source.try_acquire_turn_lease()?;
        source.refresh()?;
        let meta = source.meta();
        if !source.is_folderless()? || is_child(id, &meta) {
            return Err(invalid("Select a conversation without a project."));
        }
        let model = require_real_model(meta.get("model").and_then(Value::as_str))?;
        // A new daemon cannot inherit an in-memory credential. Check the
        // binding before publishing a continuation or retiring the old bridge.
        // This only builds a client. No provider request is made.
        self.selected_client(id, &meta, model)?;
        if source.turn_is_open()
            || source.pending_restore_intent()?.is_some()
            || !source.warnings().is_empty()
            || recover_events(&source.read_all()?)?.requires_operator_review()
        {
            return Err(invalid("Finish or review the current turn first."));
        }
        let sid = format!("s_{}", uuid::Uuid::new_v4().simple());
        let child = source.continue_in_project(&sid, files)?;
        let summary = summary_from_journal(&sid, &child, &child.meta());
        self.sessions.write().unwrap().insert(sid.clone(), summary);
        Ok(json!({"session_id":sid,"source_session_id":id}))
    }

    fn start_paired_session(&self, mut meta: Value) -> io::Result<Value> {
        if self.config.folderless {
            meta["folderless"] = json!(true);
            meta["cwd"] = Value::Null;
        }
        let sid = format!("s_{}", uuid::Uuid::new_v4().simple());
        std::fs::create_dir(self.config.kepik_home.join("sessions").join(&sid))?;
        let mut journal = Journal::new(&self.config.kepik_home, &sid)?;
        journal.emit("meta", meta)?;
        let summary = summary_from_journal(&sid, &journal, &journal.meta());
        self.sessions.write().unwrap().insert(sid.clone(), summary);
        Ok(json!({"session_id":sid}))
    }

    pub(super) fn selected_client(
        &self,
        sid: &str,
        meta: &Map<String, Value>,
        model: &str,
    ) -> io::Result<Option<ProviderClient>> {
        let error = |_| invalid("Provider configuration is invalid.");
        if let Some(id) = meta
            .get("connection")
            .and_then(Value::as_str)
            .filter(|id| presets::key_name(id).is_some() || *id == "compatible")
        {
            if meta.get("connection_identity").and_then(Value::as_str)
                != Some(self.binding(id)?.as_str())
            {
                return Err(invalid(
                    "The provider or key changed. Start a fresh session with /connect.",
                ));
            }
        }
        let (client, responses) = match meta.get("connection") {
            None => {
                let Some(route) = self.config.first_party_route() else {
                    return Ok(None);
                };
                route.admit_model(model)?;
                (
                    route.build_client().map_err(error)?,
                    route.protocol() == ProviderProtocol::OpenAiResponses,
                )
            }
            Some(value) => match value
                .as_str()
                .ok_or_else(|| invalid("Invalid connection."))?
            {
                "chatgpt" => {
                    let guard = self
                        .settings
                        .account
                        .try_lock()
                        .map_err(|_| invalid("ChatGPT is connecting. Try again shortly."))?;
                    let a = guard
                        .as_ref()
                        .filter(|a| a.valid())
                        .ok_or_else(|| invalid(RECONNECT))?;
                    if meta.get("connection_identity").and_then(Value::as_str)
                        != Some(a.identity.as_str())
                    {
                        return Err(invalid(RECONNECT));
                    }
                    (
                        ProviderClient::with_direct_protocol(
                            "https://api.openai.com",
                            a.access.clone(),
                            ProviderProtocol::OpenAiResponses,
                        )
                        .map_err(error)?,
                        true,
                    )
                }
                id @ ("openai" | "google" | "anthropic") => {
                    let route = direct(id, self.settings.saved(id))?;
                    route.admit_model(model)?;
                    (route.build_client().map_err(error)?, id == "openai")
                }
                "openrouter" => {
                    let binding = meta
                        .get("connection_identity")
                        .and_then(Value::as_str)
                        .ok_or_else(|| invalid("Missing account binding."))?;
                    (self.router_client(Some(binding))?, false)
                }
                "zai" => return Err(invalid(presets::RETIRED_ZAI)),
                "go" => (
                    self.compatible_client("go")?
                        .with_opencode_go_session(sid)
                        .map_err(error)?,
                    false,
                ),
                id if id == "compatible" || presets::find(id).is_some() => {
                    (self.compatible_client(id)?, false)
                }
                _ => return Err(invalid("Unknown connection. Open /connect.")),
            },
        };
        Ok(Some(if responses {
            // The engine owns one live Responses exchange. A daemon-wide
            // cache would survive rewinds and reuse journal positions.
            client.with_stateless_tools(Default::default())
        } else {
            client
        }))
    }
}

#[cfg(test)]
mod folderless_tests;
#[cfg(test)]
mod plan_tests;
#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn paired(root: &Path) -> Daemon {
        let mut daemon = Daemon::new(DaemonConfig::loopback(root)).unwrap();
        daemon.settings = Arc::new(Settings::new(root, Some("test-ui".into())));
        daemon
    }
    #[tokio::test]
    async fn project_history_only_previews_matching_paired_conversations() {
        let root = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let d = paired(root.path());
        let mut j = Journal::new(root.path(), "s_preview").unwrap();
        j.emit("meta", json!({"cwd":cwd.path(),"model":"fixture"}))
            .unwrap();
        let mut p = json!({"control":"test-ui","op":"history","cwd":cwd.path()});
        assert_eq!(d.settings_request(&p).await.unwrap()["sessions"], json!([]));
        j.emit("user", json!({"text":"First question\nSecond line"}))
            .unwrap();
        assert_eq!(
            d.settings_request(&p).await.unwrap()["sessions"][0]["title"],
            "First question"
        );
        assert_eq!(d.sessions()[0].title, "s_preview");
        p["cwd"] = json!(root.path());
        assert_eq!(d.settings_request(&p).await.unwrap()["sessions"], json!([]));
        p["cwd"] = json!(cwd.path());
        p["control"] = json!("unpaired");
        assert!(d.settings_request(&p).await.is_err());
    }
    #[tokio::test]
    async fn settings_requires_paired_client() {
        let root = tempfile::tempdir().unwrap();
        let d = paired(root.path());
        assert!(d.settings_request(&json!({"op":"status"})).await.is_err());
        assert!(d
            .settings_request(&json!({"op":"steps","control":"wrong","steps":50}))
            .await
            .is_err());
        assert!(d
            .settings_request(&json!({"op":"steps","control":"test-ui","steps":0}))
            .await
            .is_err());
        let reply = d
            .settings_request(&json!({"op":"steps","control":"test-ui","steps":300}))
            .await
            .unwrap();
        assert_eq!(reply["steps"], 300);
    }
    #[tokio::test]
    async fn paired_model_switch_keeps_history_scope_and_rejects_unlisted_choices() {
        for folderless in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let cwd = tempfile::tempdir().unwrap();
            let mut cfg = DaemonConfig::loopback(root.path());
            cfg.folderless = folderless;
            let mut d = Daemon::new(cfg).unwrap();
            d.settings = Arc::new(Settings::new(root.path(), Some("test-ui".into())));
            d.settings
                .keys
                .lock()
                .unwrap()
                .insert("go".into(), "fixture-key".into());
            let path = (!folderless).then_some(cwd.path());
            let created=d.start_paired_session(json!({"connection":"go","model":"previous","cwd":path,"connection_identity":d.binding("go").unwrap()})).unwrap();
            let sid = created["session_id"].as_str().unwrap();
            let mut j = d.open_client_journal(sid).unwrap();
            j.emit("turn_start", json!({"turn_id":"t"})).unwrap();
            j.emit("user", json!({"text":"First question"})).unwrap();
            j.emit("assistant", json!({"text":"First answer"})).unwrap();
            j.emit("turn_end", json!({"turn_id":"t","reason":"done"}))
                .unwrap();
            let n = j.event_count();
            let mut p = json!({"op":"connect","control":"test-ui","provider":"go","model":"fixture","session_id":sid,"cwd":path});
            d.settings_request(&p).await.unwrap();
            p["op"] = json!("switch_model");
            p["model"] = json!("unlisted");
            assert!(d.settings_request(&p).await.is_err());
            p["model"] = json!("fixture");
            p["control"] = json!("wrong");
            assert!(d.settings_request(&p).await.is_err());
            p["control"] = json!("test-ui");
            let lease = j.try_acquire_turn_lease().unwrap();
            assert!(d.settings_request(&p).await.is_err());
            drop(lease);
            let accepted = d.settings_request(&p).await.unwrap();
            assert_eq!(accepted["session_id"], sid);
            assert_eq!(accepted["accepted"], true);
            let after = d.open_client_journal(sid).unwrap();
            assert_eq!(after.event_count(), n + 1);
            assert_eq!(after.meta()["model"], "fixture");
            assert_eq!(after.meta()["connection"], "go");
            assert_eq!(after.is_folderless().unwrap(), folderless);
            assert_eq!(
                after.read_all().unwrap()[2].get("text").unwrap(),
                "First question"
            );
            assert_eq!(d.sessions().len(), 1);
        }
    }

    #[tokio::test]
    async fn settings_never_follows_a_replaced_provider_key() {
        let root = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let d = paired(root.path());
        d.settings
            .keys
            .lock()
            .unwrap()
            .insert("go".into(), "first-fixture".into());
        d.settings_request(
            &json!({"control":"test-ui","op":"connect","provider":"go","model":"fixture"}),
        )
        .await
        .unwrap();
        let reply=d.settings_request(&json!({"control":"test-ui","op":"start","provider":"go","model":"fixture","cwd":cwd.path()})).await.unwrap();
        let sid = reply["session_id"].as_str().unwrap();
        let meta = d.open_client_journal(sid).unwrap().meta();
        assert!(d.selected_client(sid, &meta, "fixture").unwrap().is_some());
        let again = json!({"control":"test-ui","op":"repeat","session_id":sid,"cwd":cwd.path()});
        let next = d.settings_request(&again).await.unwrap();
        assert_ne!(next["session_id"], sid);
        let fresh = d
            .open_client_journal(next["session_id"].as_str().unwrap())
            .unwrap();
        assert_eq!(
            fresh.meta()["connection_identity"],
            meta["connection_identity"]
        );
        assert_eq!(fresh.read_all().unwrap().len(), 1);
        let mut elsewhere = again.clone();
        elsewhere["cwd"] = json!(root.path());
        assert!(d.settings_request(&elsewhere).await.is_err());
        d.settings
            .keys
            .lock()
            .unwrap()
            .insert("go".into(), "second-fixture".into());
        assert!(d.selected_client(sid, &meta, "fixture").is_err());
        assert!(d.settings_request(&again).await.is_err());
    }
    #[tokio::test]
    async fn settings_pins_catalog_and_identity() {
        let root = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let d = paired(root.path());
        *d.settings.account.lock().await = Some(Account::fixture());
        *d.settings.catalog.lock().unwrap() = Some(Catalog {
            provider: "chatgpt".into(),
            models: vec![json!({"id":"fixture-model"})],
            created: Instant::now(),
        });
        let mut p = json!({"op":"start","control":"test-ui","provider":"chatgpt","model":"unlisted","cwd":cwd.path()});
        assert!(d.settings_request(&p).await.is_err());
        p["model"] = json!("fixture-model");
        let reply = d.settings_request(&p).await.unwrap();
        let sid = reply["session_id"].as_str().unwrap();
        let meta = d.open_client_journal(sid).unwrap().meta();
        assert_eq!(meta["connection"], "chatgpt");
        assert!(!json!(meta).to_string().contains("fixture-access"));
        assert!(d
            .selected_client(sid, &meta, "fixture-model")
            .unwrap()
            .is_some());
        d.settings.account.lock().await.as_mut().unwrap().identity = "different".into();
        assert!(d.selected_client(sid, &meta, "fixture-model").is_err());
        assert!(!d
            .settings
            .account_info()
            .to_string()
            .contains("fixture-access"));
    }
    #[tokio::test]
    #[ignore = "requires Windows DPAPI or WSL interop"]
    async fn settings_restore_and_forget_after_restart() {
        let root = tempfile::tempdir().unwrap();
        let request = json!({"control":"test-ui","op":"save_key","provider":"go","key":"synthetic-fixture-key"});
        let d = paired(root.path());
        let result = d.settings_request(&request).await.unwrap();
        assert!(!result.to_string().contains("synthetic-fixture-key"));
        d.settings.remember("chatgpt", &Account::fixture());
        d.settings
            .remember("openrouter", &("binding", "fixture-router"));
        drop(d);
        let d = paired(root.path());
        assert_eq!(
            d.settings.saved("go").as_deref(),
            Some("synthetic-fixture-key")
        );
        assert!(d.settings.account.lock().await.as_ref().unwrap().valid());
        assert!(d.router_client(Some("binding")).is_ok());
        assert!(d.router_client(Some("other")).is_err());
        d.settings_request(&json!({"op":"forget_key","provider":"go","control":"test-ui"}))
            .await
            .unwrap();
        drop(d);
        assert!(paired(root.path()).settings.saved("go").is_none());
    }
}

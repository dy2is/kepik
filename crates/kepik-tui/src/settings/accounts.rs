//! Account menus mirror daemon status. Only a confirmed RPC changes the active
//! account, the credit pause, or the provider's automatic switching policy.
use super::{Action, Entry, KeyCode, Row, Settings, CONNECTIONS};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

mod custom;
mod effort;
use custom::Choice;
pub(super) use custom::Field;

const SWITCH_REQUIREMENTS: &str = "Connect two accounts and choose the active one first.";

#[derive(Debug, Clone, Deserialize)]
struct Account {
    id: String,
    label: String,
    active: bool,
    connected: bool,
    exhausted: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct Profile {
    accounts: Vec<Account>,
    auto_switch: bool,
}

impl Profile {
    fn ready(&self) -> Option<&Account> {
        self.accounts
            .iter()
            .find(|a| a.active && a.connected && !a.exhausted)
    }

    fn can_enable(&self) -> bool {
        self.accounts.iter().any(|a| a.active && a.connected)
            && self
                .accounts
                .iter()
                .filter(|a| a.connected)
                .nth(1)
                .is_some()
    }
}

#[derive(Debug, Default, Clone)]
enum Page {
    #[default]
    Providers,
    Provider,
    Account(String),
    Confirm(String),
    Models,
    Effort,
    Setup,
    Review,
    Details(String),
    RemoveProvider,
}

#[derive(Debug, Default, Clone)]
pub(super) struct Accounts {
    // Missing on an older daemon. An empty map still supports named accounts.
    profiles: Option<BTreeMap<String, Profile>>,
    page: Page,
    back: Vec<(Page, usize, String)>,
    custom: custom::Directory,
    effort: Option<effort::Picker>,
}

impl Accounts {
    pub(super) fn reset_page(&mut self) {
        self.custom.reset();
        self.page = Page::Providers;
        self.back.clear();
    }

    pub(super) fn directory(&self) -> bool {
        matches!(self.page, Page::Providers)
    }

    pub(super) fn searchable(&self) -> bool {
        matches!(
            self.page,
            Page::Providers | Page::Provider | Page::Models | Page::Review
        )
    }

    fn profile(&self, provider: &str) -> Option<&Profile> {
        self.profiles.as_ref()?.get(provider)
    }
}

// Keep display text separate from actions. Opaque account IDs are never
// interpreted as provider names or exposed in the search field.
pub(super) enum Target {
    Custom(Choice),
    None,
    Provider(String),
    Model(String),
    Effort(String),
    Configure,
    Account(String),
    Models,
    Usage,
    Add,
    AutoSwitch,
    Select,
    Reconnect,
    Disconnect,
    Confirm,
    Cancel,
    Legacy(&'static str),
}

impl Target {
    pub(super) fn search_id(&self) -> &str {
        match self {
            Self::Provider(id) | Self::Model(id) | Self::Custom(Choice::Details(id)) => id,
            _ => "",
        }
    }
}

impl Settings {
    fn enter_page(&mut self, next: Page) {
        self.accounts.back.push((
            std::mem::replace(&mut self.accounts.page, next),
            std::mem::take(&mut self.index),
            std::mem::take(&mut self.query),
        ));
        self.message.clear();
    }

    pub(super) fn go_back(&mut self) -> bool {
        let Some((page, index, query)) = self.accounts.back.pop() else {
            return false;
        };
        if matches!(self.accounts.page, Page::Setup) {
            self.accounts.custom.reset();
        }
        if matches!(self.accounts.page, Page::Details(_)) {
            self.discard_edits();
        } else {
            self.models.clear();
        }
        self.accounts.page = page;
        self.query = query;
        self.index = index.min(self.rows().len().saturating_sub(1));
        self.message.clear();
        true
    }

    pub(super) fn enter_models(&mut self) {
        if matches!(self.accounts.page, Page::Models) {
            return;
        }
        let notice = std::mem::take(&mut self.message);
        self.enter_page(Page::Models);
        self.message = notice;
    }

    pub(super) fn before_saving_key(&mut self) {
        if self.accounts.directory() && self.accounts.profiles.is_some() {
            self.enter_page(Page::Provider);
        }
    }

    pub(super) fn update_accounts(&mut self, result: &Value) {
        self.custom_status(result);
        if let Some(providers) = result["profiles"].as_object() {
            let count = self
                .accounts
                .profile(&self.provider)
                .map_or(0, |p| p.accounts.len());
            self.accounts.profiles = Some(
                providers
                    .iter()
                    .filter_map(|(id, value)| {
                        let profile = serde_json::from_value(value.clone()).ok()?;
                        Some((id.clone(), profile))
                    })
                    .collect(),
            );
            // A filter such as "add" must not hide a newly activated account.
            if matches!(self.accounts.page, Page::Provider)
                && self
                    .accounts
                    .profile(&self.provider)
                    .is_some_and(|p| p.accounts.len() > count)
            {
                self.query.clear();
                self.index = 0;
            }
        }
        // A successful change returns a complete status. The selected ID may
        // now be absent or have a different position in the provider list.
        if matches!(self.accounts.page, Page::Account(_) | Page::Confirm(_)) {
            let notice = std::mem::take(&mut self.message);
            while matches!(self.accounts.page, Page::Account(_) | Page::Confirm(_)) {
                if !self.go_back() {
                    break;
                }
            }
            self.query.clear();
            self.index = 0;
            self.message = notice;
        }
    }

    fn selected_account(&self) -> Option<&Account> {
        let (Page::Account(id) | Page::Confirm(id)) = &self.accounts.page else {
            return None;
        };
        self.accounts
            .profile(&self.provider)?
            .accounts
            .iter()
            .find(|a| a.id == *id)
    }

    pub(super) fn page_title(&self) -> &str {
        match &self.accounts.page {
            Page::Setup => "Custom provider",
            Page::Review => "Review models",
            Page::Details(_) => "Model details",
            Page::Effort => "Reasoning",
            Page::RemoveProvider => "Remove provider",
            Page::Providers => "Settings",
            Page::Models => "Choose a model",
            Page::Provider => CONNECTIONS
                .iter()
                .find(|(id, _, _)| *id == self.provider)
                .map(|(_, label, _)| *label)
                .or_else(|| {
                    self.providers.iter().find(|p| p["id"] == self.provider)?["label"].as_str()
                })
                .unwrap_or(&self.provider),
            Page::Account(_) | Page::Confirm(_) => self
                .selected_account()
                .map_or("Account", |a| a.label.as_str()),
        }
    }

    pub(super) fn account_prompt(&self) -> &str {
        match &self.accounts.page {
            Page::Setup => "Chat Completions · Enter to edit",
            Page::Review => "Enter for details. Review before saving.",
            Page::Details(_) if self.has_editor() => {
                "Enter to edit. Yes cannot add support the service lacks."
            }
            Page::Details(_) => "Model information. Update the daemon to edit.",
            Page::Effort => "Choose the level for this conversation.",
            Page::RemoveProvider => "This also removes all saved keys.",
            Page::Models if self.custom_provider().is_some() => {
                "Type to filter · F5 reload · F6 details"
            }
            Page::Models => "Type to filter · F6 model details",
            Page::Account(_) | Page::Confirm(_) => &self.provider,
            _ => "Type to filter",
        }
    }

    pub(super) fn title_context(&self) -> &str {
        match self.accounts.page {
            Page::Setup | Page::Review | Page::Details(_) | Page::RemoveProvider => "",
            Page::Providers => &self.active,
            Page::Effort => self.effort_model(),
            Page::Provider => self
                .accounts
                .profile(&self.provider)
                .and_then(Profile::ready)
                .map_or("", |account| &account.label),
            Page::Models => self
                .custom_provider()
                .and_then(|p| p["label"].as_str())
                .unwrap_or(&self.provider),
            Page::Account(_) => "Manage account",
            Page::Confirm(_) => "Confirm this change",
        }
    }

    pub(super) fn account_hint(&self) -> &'static str {
        match self.accounts.page {
            Page::Setup => "Preview uses the address shown. Esc cancels.",
            Page::Review => "Review the catalog, then choose Save provider.",
            Page::Details(_) if self.has_draft() => {
                "Enter changes a choice. Save the provider to keep it."
            }
            Page::Details(_) if self.has_editor() => {
                "Enter changes a choice and saves it. Esc goes back."
            }
            Page::Details(_) => "Esc goes back.",
            Page::Effort => "Enter to choose. Esc closes the picker.",
            Page::RemoveProvider => "Old conversations will need a new connection.",
            Page::Models if self.custom_provider().is_some() => {
                "Checks for changes every minute. Enter starts a session."
            }
            Page::Models => "Start a fresh session with this model. Esc goes back.",
            Page::Providers => "Choose a provider. Model selection starts a fresh session.",
            Page::Provider => "Select an account to manage it. Esc returns to providers.",
            Page::Account(_) | Page::Confirm(_) => "Changes apply to this account only.",
        }
    }

    fn browser(provider: &str) -> bool {
        matches!(provider, "chatgpt" | "openrouter")
    }

    fn available(&self, id: &str) -> bool {
        if let Some(profile) = self.accounts.profile(id).filter(|p| !p.accounts.is_empty()) {
            // Connecting without an active account could otherwise start a
            // new authorization instead of using an existing account.
            return profile.ready().is_some();
        }
        match id {
            "chatgpt" => self.linked,
            "openrouter" => self.router,
            "compatible" => true,
            _ if self
                .providers
                .iter()
                .any(|p| p["id"] == id && p["custom"] == true && p["anonymous"] == true) =>
            {
                true
            }
            _ => self.keys.iter().any(|key| key == id),
        }
    }

    fn provider_row(&self, id: &str, label: &str, hint: &str) -> Row {
        let profile = self.accounts.profile(id).filter(|p| !p.accounts.is_empty());
        let hint = if let Some(p) = profile {
            p.ready()
                .map_or("Select an account to continue.", |a| a.label.as_str())
        } else if id == "chatgpt" && self.linked {
            &self.account
        } else if id == "openrouter" && self.router {
            "Uses your authorized OpenRouter credits."
        } else {
            hint
        };
        let value = if Self::browser(id) || profile.is_some() {
            "Manage"
        } else if self.saved.iter().any(|key| key == id) {
            "Saved"
        } else if self.available(id) {
            "Models"
        } else {
            "Add key"
        };
        Row::new(label, hint, value).to(Target::Provider(id.into()))
    }

    fn provider_rows(&self) -> Vec<Row> {
        let mut rows: Vec<_> = CONNECTIONS
            .iter()
            .map(|(id, label, hint)| self.provider_row(id, label, hint))
            .collect();
        if self.accounts.custom.supported {
            rows.insert(
                0,
                Row::new(
                    "Add custom provider",
                    "Preview models before saving a Chat Completions server.",
                    "Add",
                )
                .to(Target::Custom(Choice::New)),
            );
        }
        for p in &self.providers {
            let Some(id) = p["id"].as_str() else { continue };
            if CONNECTIONS.iter().any(|(built_in, _, _)| *built_in == id) || id == "zai" {
                continue;
            }
            let env = p["env"].as_str().unwrap_or("");
            let hint = match p["billing"].as_str() {
                Some(billing) => format!("{billing}   {env}"),
                None => format!("{env}   {}", p["origin"].as_str().unwrap_or("")),
            };
            rows.push(self.provider_row(id, p["label"].as_str().unwrap_or(id), &hint));
        }
        if self.saved.iter().any(|id| id == "zai") {
            rows.push(
                Row::new(
                    "Z.ai Coding Plan",
                    "Unavailable in Kepik. Remove the saved key.",
                    "Forget",
                )
                .to(Target::Provider("zai".into())),
            );
        }
        rows
    }

    fn profile_rows(&self) -> Vec<Row> {
        let id = self.provider.as_str();
        let mut rows = vec![];
        if self.available(id) {
            rows.push(
                Row::new("Models", "Choose a model for a fresh session.", "Open")
                    .to(Target::Models),
            );
        }
        if self.custom_provider().is_some() {
            rows.push(
                Row::new(
                    "Edit provider",
                    "Preview changes to the address, catalog and model IDs.",
                    "Edit",
                )
                .to(Target::Custom(Choice::Edit)),
            );
            rows.push(
                Row::new(
                    "Remove provider",
                    "Remove the provider and all of its saved keys.",
                    "Review",
                )
                .to(Target::Custom(Choice::Remove)),
            );
        }
        if id == "compatible" && self.accounts.custom.import {
            rows.push(
                Row::new(
                    "Set up saved accounts",
                    "Use this address with separate saved keys.",
                    "Add",
                )
                .to(Target::Custom(Choice::Import)),
            );
            return rows;
        }
        let usage = || {
            Row::new(
                "Manage usage",
                "Open ChatGPT usage settings in your browser.",
                "Open",
            )
            .to(Target::Usage)
        };
        if self.accounts.profiles.is_none() {
            if !self.available(id) {
                rows.push(
                    Row::new("Sign in", "Finish sign-in in your browser.", "Open")
                        .to(Target::Models),
                );
            }
            if id == "chatgpt" {
                rows.push(usage());
            }
            if id == "chatgpt" && (self.linked || self.registration) {
                rows.push(
                    Row::new("Sign out", "Disconnect and revoke the session.", "Sign out")
                        .to(Target::Legacy("logout")),
                );
            } else if id == "openrouter" && (self.router || self.router_saved) {
                rows.push(
                    Row::new(
                        "Disconnect",
                        "Forget the local key. Revoke access on OpenRouter.",
                        "Forget",
                    )
                    .to(Target::Legacy("forget_router")),
                );
            }
            return rows;
        }
        let add = if Self::browser(id) {
            Row::new(
                "Add account",
                "Sign in with another account in your browser.",
                "Open",
            )
        } else {
            Row::new(
                "Add key",
                "Save and activate a new key for this provider.",
                "Add",
            )
        };
        rows.push(add.to(Target::Add));
        if id == "chatgpt" {
            rows.push(usage());
        }
        let Some(profile) = self.accounts.profile(id).filter(|p| !p.accounts.is_empty()) else {
            return rows;
        };
        let switch = if profile.can_enable() || profile.auto_switch {
            Row::switch(
                "Auto-switch accounts",
                if id == "chatgpt" {
                    "ChatGPT usage limit before a reply. Same provider and model."
                } else {
                    "Only on credit exhaustion before a reply. Same provider and model."
                },
                profile.auto_switch,
            )
        } else {
            Row::new("Auto-switch accounts", SWITCH_REQUIREMENTS, "Off")
        };
        rows.push(switch.to(Target::AutoSwitch));
        for account in &profile.accounts {
            let (state, hint) = if !account.connected {
                if id == "chatgpt" {
                    ("Signed out", "Reconnect or remove this account.")
                } else {
                    ("Offline", "Remove this account.")
                }
            } else if account.exhausted && id == "chatgpt" {
                (
                    "Paused",
                    "Check ChatGPT usage before using this account again.",
                )
            } else if account.exhausted {
                (
                    "Paused",
                    "Credit exhausted. Select again after restoring credit.",
                )
            } else if account.active {
                ("Active", "Current account for this provider.")
            } else {
                ("Ready", "Use or manage this account.")
            };
            rows.push(
                Row::new(&account.label, hint, state).to(Target::Account(account.id.clone())),
            );
        }
        rows
    }

    fn member_rows(&self) -> Vec<Row> {
        let Some(account) = self.selected_account() else {
            return vec![
                Row::new("Back", "This account is unavailable.", "Back").to(Target::Cancel)
            ];
        };
        let chatgpt = self.provider == "chatgpt";
        let (label, hint) = if chatgpt && account.connected {
            (
                "Sign out",
                "Keep this account listed so you can reconnect later.",
            )
        } else if self.provider == "openrouter" {
            (
                "Remove account",
                "Forget this local key. Revoke access on OpenRouter.",
            )
        } else if chatgpt {
            (
                "Remove account",
                "Remove this signed-out account from Kepik.",
            )
        } else {
            (
                "Remove account",
                "Forget this saved key. Environment keys are unchanged.",
            )
        };
        if matches!(self.accounts.page, Page::Confirm(_)) {
            return vec![
                Row::new("Cancel", "Keep this account unchanged.", "Back").to(Target::Cancel),
                Row::new(label, hint, "Confirm").to(Target::Confirm),
            ];
        }
        let mut rows = vec![];
        if account.connected && account.exhausted {
            rows.push(
                Row::new(
                    "Resume account",
                    "End the pause and use this account.",
                    "Select",
                )
                .to(Target::Select),
            );
        } else if account.connected && !account.active {
            rows.push(
                Row::new(
                    "Use account",
                    "Select this account for the provider.",
                    "Select",
                )
                .to(Target::Select),
            );
        } else if !account.connected && chatgpt {
            rows.push(
                Row::new(
                    "Reconnect",
                    "Sign back in to this account in your browser.",
                    "Open",
                )
                .to(Target::Reconnect),
            );
        }
        rows.push(Row::new(label, hint, "Review").to(Target::Disconnect));
        rows
    }

    pub(super) fn account_rows(&self) -> Vec<Row> {
        match &self.accounts.page {
            Page::Setup | Page::Review | Page::Details(_) | Page::RemoveProvider => {
                self.custom_rows()
            }
            Page::Providers => self.provider_rows(),
            Page::Provider => self.profile_rows(),
            Page::Account(_) | Page::Confirm(_) => self.member_rows(),
            Page::Models => self.model_rows(false),
            Page::Effort => self.effort_rows(),
        }
    }

    fn open_provider(&mut self, id: &str) -> Action {
        self.provider = id.into();
        if id == "zai" {
            return Action::Request(json!({"op":"forget_key","provider":"zai"}));
        }
        let managed =
            self.accounts.profiles.is_some() && (id != "compatible" || self.accounts.custom.import);
        if Self::browser(id)
            || managed
                && (self
                    .accounts
                    .profile(id)
                    .is_some_and(|p| !p.accounts.is_empty())
                    || self.saved.contains(&self.provider)
                    || self.available(id))
        {
            self.enter_page(Page::Provider);
            // The daemon may have switched after the initial settings snapshot.
            return Action::Request(json!({"op":"status"}));
        }
        if !self.available(id) {
            self.entry = Some(Entry::default());
            return Action::None;
        }
        Action::Request(json!({"op":"connect","provider":id}))
    }

    pub(super) fn account_shortcut(&mut self, key: KeyCode, target: &Target) -> Action {
        if matches!(self.accounts.page, Page::Models) {
            if key == KeyCode::F(5) {
                return self.refresh_models();
            }
            if key == KeyCode::F(6) {
                let id = target.search_id();
                if !id.is_empty() {
                    self.open_details(id);
                }
            }
            return Action::None;
        }
        if key == KeyCode::Delete {
            match target {
                Target::Provider(id) if self.saved.contains(id) => {
                    if self.accounts.profiles.is_some() {
                        return self.open_provider(id);
                    }
                    return Action::Request(json!({"op":"forget_key","provider":id}));
                }
                Target::Account(id) => self.enter_page(Page::Confirm(id.clone())),
                _ => {}
            }
            return Action::None;
        }
        if let Target::Provider(id) = target {
            self.provider.clone_from(id);
        } else if !matches!(self.accounts.page, Page::Provider) {
            return Action::None;
        }
        let id = self.provider.as_str();
        match key {
            KeyCode::F(3) if !Self::browser(id) && !matches!(id, "compatible" | "zai") => {
                self.entry = Some(Entry::default());
            }
            KeyCode::F(4)
                if id == "compatible"
                    || (id != "zai" && self.providers.iter().any(|p| p["id"] == id)) =>
            {
                if self
                    .accounts
                    .profile(id)
                    .is_some_and(|p| !p.accounts.is_empty() && p.ready().is_none())
                {
                    self.message = "Select or resume an account before entering a model ID.".into();
                    return Action::None;
                }
                self.entry = Some(Entry {
                    model: true,
                    ..Entry::default()
                });
            }
            _ => {}
        }
        Action::None
    }

    pub(super) fn activate_account(&mut self, target: &Target) -> Action {
        let provider = self.provider.as_str();
        match target {
            Target::Custom(choice) => return self.custom_action(choice),
            Target::Effort(level) => return Action::Effort(level.clone()),
            Target::Configure => return self.configure_effort(),
            Target::None => {}
            Target::Provider(id) => return self.open_provider(id),
            Target::Account(id) => self.enter_page(Page::Account(id.clone())),
            Target::Model(id) => {
                return Action::Request(json!({"op":"start","provider":provider,"model":id}))
            }
            Target::Models => return Action::Request(json!({"op":"connect","provider":provider})),
            Target::Legacy(id) => return Action::Request(json!({"op":"connect","provider":id})),
            Target::Usage => return Action::Request(json!({"op":"connect","provider":"usage"})),
            Target::Add if Self::browser(provider) => {
                return Action::Request(json!({"op":"add_account","provider":provider}));
            }
            Target::Add => self.entry = Some(Entry::default()),
            Target::AutoSwitch => {
                let Some(profile) = self.accounts.profile(provider) else {
                    return Action::None;
                };
                if profile.auto_switch || profile.can_enable() {
                    return Action::Request(
                        json!({"op":"auto_switch","provider":provider,"enabled":!profile.auto_switch}),
                    );
                }
                self.message = SWITCH_REQUIREMENTS.into();
            }
            Target::Disconnect => {
                if let Some(account) = self.selected_account() {
                    self.enter_page(Page::Confirm(account.id.clone()));
                }
            }
            Target::Select | Target::Reconnect | Target::Confirm => {
                let Some(account) = self.selected_account() else {
                    return Action::None;
                };
                let op = match target {
                    Target::Select => "select_account",
                    Target::Reconnect => "add_account",
                    _ if provider == "chatgpt" && account.connected => "sign_out",
                    _ => "remove_account",
                };
                return Action::Request(
                    json!({"op":op,"provider":provider,"account_id":account.id}),
                );
            }
            Target::Cancel => {
                self.go_back();
            }
        }
        Action::None
    }
}

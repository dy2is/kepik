//! Account identities are opaque to sessions. The paired launcher and explicitly
//! enabled mobile client manage labels, selection and automatic switching.
use super::{invalid, presets, sign_in, vault, Account};
use kepik_core::provider::{AccountChoice, AccountLimit, AccountSelector, ProviderClient};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Credential {
    Key(String),
    ChatGpt(Account),
}

impl Credential {
    fn connected(&self) -> bool {
        match self {
            Self::Key(k) => !k.trim().is_empty(),
            Self::ChatGpt(a) => a.connected(),
        }
    }

    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Key(a), Self::Key(b)) => a == b,
            (Self::ChatGpt(a), Self::ChatGpt(b)) => a.same_registration(b),
            _ => false,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Profile {
    pub id: Uuid,
    pub number: u32,
    pub credential: Credential,
    pub exhausted: bool,
}

impl Profile {
    pub fn account(&self) -> Option<&Account> {
        match &self.credential {
            Credential::ChatGpt(a) => Some(a),
            _ => None,
        }
    }

    pub fn key(&self) -> Option<&str> {
        match &self.credential {
            Credential::Key(k) => Some(k),
            _ => None,
        }
    }

    fn label(&self) -> String {
        match self.account() {
            Some(a) => format!("#{} · {}", self.number, a.label),
            None => format!("#{}", self.number),
        }
    }
}

#[derive(Clone, Serialize, Deserialize, Default)]
pub(super) struct Pool {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<super::custom::Definition>,
    pub accounts: Vec<Profile>,
    pub active: Option<Uuid>,
    last_number: u32,
    pub auto_switch: bool,
    // Invalidates outstanding switch permissions on every manual change.
    pub revision: Uuid,
}

fn stale() -> io::Error {
    invalid("Account changed. Reopen this provider and try again.")
}

impl Pool {
    /// The launch endpoint has no saved account. Give its in-memory catalog
    /// the same identity as the default picker, including the credential.
    /// This pool never enters the vault or a session.
    pub(super) fn compatible(endpoint: &crate::catalog::ProviderEndpoint) -> Self {
        let digest = Sha256::new()
            .chain_update(endpoint.base_url.len().to_le_bytes())
            .chain_update(endpoint.base_url.as_bytes())
            .chain_update(endpoint.api_key.as_bytes())
            .finalize();
        Self {
            revision: Uuid::from_slice(&digest[..16]).expect("16-byte catalog revision"),
            ..Self::default()
        }
    }

    #[cfg(test)]
    fn legacy(credential: Credential) -> Self {
        let mut pool = Self::default();
        pool.add(credential, None).expect("empty account pool");
        pool
    }

    pub fn current(&self) -> Option<&Profile> {
        self.accounts.iter().find(|p| Some(p.id) == self.active)
    }

    pub fn get(&self, id: Uuid) -> io::Result<&Profile> {
        self.accounts.iter().find(|p| p.id == id).ok_or_else(stale)
    }

    fn get_mut(&mut self, id: Uuid) -> io::Result<&mut Profile> {
        self.accounts
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(stale)
    }

    pub fn connected(&self) -> usize {
        self.accounts
            .iter()
            .filter(|p| p.credential.connected())
            .count()
    }

    pub fn changed(&mut self) {
        self.revision = Uuid::new_v4();
        if self.connected() < 2 {
            self.auto_switch = false;
        }
    }

    pub fn public(&self) -> Value {
        let accounts: Vec<_> = self
            .accounts
            .iter()
            .map(|p| {
                json!({
                    "id":p.id, "label":p.label(), "active":Some(p.id)==self.active,
                    "connected":p.credential.connected(), "exhausted":p.exhausted
                })
            })
            .collect();
        json!({"accounts":accounts,"auto_switch":self.auto_switch})
    }

    pub fn add(&mut self, credential: Credential, prior: Option<Uuid>) -> io::Result<()> {
        if let Some(id) = prior {
            let item = self.get_mut(id)?;
            if item.credential.connected() || !item.credential.same(&credential) {
                return Err(stale());
            }
            item.credential = credential;
            return self.select(id);
        }
        if self.accounts.iter().any(|p| p.credential.same(&credential)) {
            return Err(invalid(
                "This account is already saved. Select it from the list.",
            ));
        }
        self.insert(Uuid::new_v4(), credential)
    }

    fn insert(&mut self, id: Uuid, credential: Credential) -> io::Result<()> {
        let number = self
            .last_number
            .checked_add(1)
            .ok_or_else(|| invalid("Account list is full."))?;
        self.accounts.push(Profile {
            id,
            number,
            credential,
            exhausted: false,
        });
        self.last_number = number;
        self.active = Some(id);
        self.changed();
        Ok(())
    }

    pub fn select(&mut self, id: Uuid) -> io::Result<()> {
        let selected = self.get_mut(id)?;
        if !selected.credential.connected() {
            return Err(invalid("Sign in to this account first."));
        }
        selected.exhausted = false;
        self.active = Some(id);
        self.changed();
        Ok(())
    }

    pub fn enable(&mut self, enabled: bool) -> io::Result<()> {
        if enabled && (self.connected() < 2 || self.current().is_none()) {
            return Err(invalid(
                "Connect two accounts and choose the active account first.",
            ));
        }
        self.auto_switch = enabled;
        self.changed();
        Ok(())
    }

    pub fn disconnect(&mut self, id: Uuid, remove: bool) -> io::Result<()> {
        let selected = self.get_mut(id)?;
        if remove {
            if selected.account().is_some_and(Account::connected) {
                return Err(invalid("Sign out of this account before removing it."));
            }
            self.accounts.retain(|p| p.id != id);
        } else {
            let account = selected.account().ok_or_else(stale)?;
            selected.credential = Credential::ChatGpt(account.signed_out());
            selected.exhausted = false;
        }
        if self.active == Some(id) {
            self.active = None;
        }
        self.changed();
        Ok(())
    }
}

type Pools = BTreeMap<String, Pool>;

#[derive(Serialize, Deserialize)]
struct Saved {
    accounts_v2: Pools,
}

// Load old formats in place. The first explicit update replaces the same
// encrypted slot, so a deleted account cannot reappear on a later startup.
#[derive(Deserialize)]
#[serde(untagged)]
enum Stored {
    Current(Saved),
    ChatGpt(Account),
    Keys(BTreeMap<String, String>),
    Router(String),
    LegacyRouter(serde::de::IgnoredAny, String),
}

fn slot(provider: &str) -> &'static str {
    match provider {
        id if super::custom::is_id(id) => "custom",
        "chatgpt" => "chatgpt",
        "openrouter" => "openrouter",
        _ => "keys",
    }
}

fn read(home: &Path, name: &str, revision: [u8; 32]) -> io::Result<Pools> {
    // Two launchers reading the same single-account slot must see one
    // identity, even before either has persisted the upgrade. Scope the
    // identifier to the provider and encrypted bytes, never the secret.
    // The first update saves this ID. Later rotation reads it verbatim.
    let legacy = |provider: &str, credential| {
        let digest = Sha256::new()
            .chain_update(b"kepik.legacy-profile.v1\0")
            .chain_update(revision)
            .chain_update(provider.as_bytes())
            .finalize();
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&digest[..16]);
        let id = uuid::Builder::from_custom_bytes(bytes).into_uuid();
        let mut pool = Pool::default();
        pool.insert(id, credential).expect("empty legacy pool");
        pool
    };
    let pools = match vault::load(home, name)? {
        Stored::Current(saved) => saved.accounts_v2,
        Stored::Keys(keys) if name == "keys" => keys
            .into_iter()
            .map(|(k, v)| {
                let pool = legacy(&k, Credential::Key(v));
                (k, pool)
            })
            .collect(),
        Stored::ChatGpt(a) if name == "chatgpt" => {
            Pools::from([(name.into(), legacy(name, Credential::ChatGpt(a)))])
        }
        Stored::Router(k) | Stored::LegacyRouter(_, k) if name == "openrouter" => {
            Pools::from([(name.into(), legacy(name, Credential::Key(k)))])
        }
        _ => return Err(stale()),
    };
    for (provider, pool) in &pools {
        if slot(provider) != name
            || (name == "custom") != pool.custom.is_some()
            || pool.custom.as_ref().is_some_and(|c| !c.valid())
            || pool
                .accounts
                .iter()
                .any(|p| p.account().is_some() != (name == "chatgpt"))
            || pool.active.is_some() && pool.current().is_none()
        {
            return Err(stale());
        }
    }
    Ok(pools)
}

#[derive(Default)]
struct State {
    pools: Pools,
    revisions: BTreeMap<&'static str, [u8; 32]>,
    temporary: BTreeSet<&'static str>,
    unreadable: BTreeSet<&'static str>,
}

#[derive(Default)]
struct WakeRefresh(Arc<tokio::sync::Notify>);

impl std::ops::Deref for WakeRefresh {
    type Target = Arc<tokio::sync::Notify>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for WakeRefresh {
    fn drop(&mut self) {
        self.0.notify_waiters();
    }
}

#[derive(Default)]
pub(super) struct Accounts {
    home: PathBuf,
    state: Mutex<State>,
    switching: Mutex<()>,
    wake_refresh: WakeRefresh,
}

pub(super) struct Update<'a> {
    store: &'a Accounts,
    provider: &'a str,
    pub pool: Pool,
    _lease: std::fs::File,
}

impl Accounts {
    pub fn new(home: &Path) -> Arc<Self> {
        let store = Arc::new(Self {
            home: home.into(),
            ..Self::default()
        });
        let _ = store.snapshot();
        if tokio::runtime::Handle::try_current().is_ok() {
            store.refresh_loop();
        }
        store
    }

    fn reload(&self, name: &'static str, locked: bool) -> io::Result<()> {
        // A daemon without account access must not open a vault in its working folder.
        if self.home.as_os_str().is_empty() {
            return Ok(());
        }
        let load = || -> io::Result<()> {
            let revision = vault::revision(&self.home, name)?;
            {
                let state = self.state.lock().unwrap();
                if state.revisions.get(name).copied() == revision
                    && !state.unreadable.contains(name)
                {
                    return Ok(());
                }
            }
            let _guard = if locked {
                None
            } else {
                Some(vault::try_lock_bounded(
                    &self.home,
                    name,
                    Duration::from_millis(250),
                )?)
            };
            let current = vault::revision(&self.home, name)?;
            let pools = match current {
                Some(rev) => read(&self.home, name, rev)?,
                None => Pools::new(),
            };
            let mut state = self.state.lock().unwrap();
            state.pools.retain(|p, _| slot(p) != name);
            state.pools.extend(pools);
            state.revisions.remove(name);
            if let Some(rev) = current {
                state.revisions.insert(name, rev);
            }
            state.unreadable.remove(name);
            state.temporary.remove(name);
            Ok(())
        };
        load().inspect_err(|_| {
            self.state.lock().unwrap().unreadable.insert(name);
        })
    }

    pub fn pool(&self, provider: &str) -> io::Result<Pool> {
        self.reload(slot(provider), false)?;
        let pool = self
            .state
            .lock()
            .unwrap()
            .pools
            .get(provider)
            .cloned()
            .unwrap_or_default();
        if provider == "chatgpt" {
            if let Some(id) = pool.active {
                vault::ensure_idle(&self.home, &format!("sign-out-{id}"))?;
            }
        }
        Ok(pool)
    }

    pub fn snapshot(&self) -> (Pools, bool) {
        for name in ["keys", "chatgpt", "openrouter", "custom"] {
            let _ = self.reload(name, false);
        }
        let state = self.state.lock().unwrap();
        let mut pools = state.pools.clone();
        pools.retain(|p, _| !state.unreadable.contains(slot(p)));
        (
            pools,
            !state.temporary.is_empty() || !state.unreadable.is_empty(),
        )
    }

    pub fn edit<'a>(&'a self, provider: &'a str) -> io::Result<Update<'a>> {
        let name = slot(provider);
        let lease = vault::try_lock_bounded(&self.home, name, Duration::from_millis(250))?;
        self.reload(name, true)?;
        let pool = self
            .state
            .lock()
            .unwrap()
            .pools
            .get(provider)
            .cloned()
            .unwrap_or_default();
        Ok(Update {
            store: self,
            provider,
            pool,
            _lease: lease,
        })
    }

    pub async fn add_account(&self, id: &str, prior: Option<Uuid>, legacy: bool) -> io::Result<()> {
        let mut edit = self.edit(id)?;
        let credential = match id {
            "chatgpt" => {
                let previous = prior
                    .map(|id| edit.pool.get(id)?.account().ok_or_else(stale))
                    .transpose()?;
                if previous.is_some_and(Account::connected) {
                    return Err(invalid("This account is already connected."));
                }
                Credential::ChatGpt(
                    sign_in::login(
                        &self.home,
                        previous,
                        legacy && edit.pool.accounts.is_empty(),
                    )
                    .await?,
                )
            }
            "openrouter" if prior.is_none() => Credential::Key(sign_in::openrouter().await?),
            _ => return Err(invalid("Use a supported browser sign-in.")),
        };
        edit.pool.add(credential, prior)?;
        edit.commit()
    }

    pub async fn sign_out(&self, account_id: Option<Uuid>) -> io::Result<&'static str> {
        let mut edit = self.edit("chatgpt")?;
        let Some(id) = account_id.or(edit.pool.active) else {
            return Ok("Already signed out.");
        };
        let account = edit
            .pool
            .get(id)?
            .account()
            .filter(|a| a.connected())
            .ok_or_else(stale)?;
        // Stop new dispatches on the selected grant while revocation is in
        // flight. Other saved accounts keep their own independent sessions.
        let _stopping = vault::try_lock(&self.home, &format!("sign-out-{id}"))?;
        let revoked = account.revoke().await.is_ok();
        edit.pool.disconnect(id, false)?;
        edit.commit()?;
        Ok(if revoked {
            "Signed out of ChatGPT."
        } else {
            "Signed out locally. Revoke access in ChatGPT settings."
        })
    }

    async fn renew(&self, id: Uuid) -> io::Result<()> {
        let mut edit = self.edit("chatgpt")?;
        let item = edit.pool.get_mut(id)?;
        let Credential::ChatGpt(account) = &mut item.credential else {
            return Err(stale());
        };
        if !account.needs_refresh() {
            return Ok(());
        }
        if let Err(e) = account.renew().await {
            if e.kind() == io::ErrorKind::PermissionDenied {
                edit.pool.disconnect(id, false)?;
                edit.commit()?;
            }
            return Err(e);
        }
        edit.commit()
    }

    pub fn renewal_pending(&self) -> bool {
        self.state
            .lock()
            .unwrap()
            .pools
            .get("chatgpt")
            .and_then(Pool::current)
            .is_some_and(|p| {
                !p.exhausted && p.account().is_some_and(|a| a.connected() && !a.valid())
            })
    }

    /// An expired grant at startup may already be rotating in another
    /// launcher. Wait outside the session actor. Never start a browser from
    /// a chat, cancel a live refresh or retry a prompt to solve this race.
    pub async fn await_renewal(&self) -> io::Result<()> {
        if !self.renewal_pending() {
            return Ok(());
        }
        let pool = self.pool("chatgpt")?;
        let expected = pool.active.ok_or_else(stale)?;
        let ready = || -> io::Result<bool> {
            let pool = self.pool("chatgpt")?;
            if pool.active != Some(expected) {
                return Err(stale());
            }
            Ok(pool.get(expected)?.account().is_some_and(Account::valid))
        };
        if ready()? {
            return Ok(());
        }
        self.wake_refresh.0.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                tokio::time::sleep(Duration::from_millis(100)).await;
                if ready()? {
                    return Ok(());
                }
            }
        })
        .await
        .map_err(|_| invalid("ChatGPT is renewing access. Try again shortly."))?
    }

    pub async fn prepare_chatgpt_catalog(&self, allow_browser_login: bool) -> io::Result<()> {
        let pool = self.pool("chatgpt")?;
        match pool.current() {
            Some(p) if p.account().is_some_and(Account::valid) => {}
            Some(_) => self.await_renewal().await?,
            // Check the same snapshot used for the login decision. The last
            // profile can have been removed while the picker was open.
            None if pool.accounts.is_empty() && !allow_browser_login => {
                return Err(invalid(
                    "Connect ChatGPT on Kepik Desktop first, then reopen this provider.",
                ));
            }
            None if pool.accounts.is_empty() => self.add_account("chatgpt", None, true).await?,
            None => return Err(invalid("Choose a ChatGPT account first.")),
        }
        Ok(())
    }

    fn refresh_loop(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let wake = self.wake_refresh.0.clone();
        tokio::spawn(async move {
            while let Some(store) = weak.upgrade() {
                let mut has_connected = false;
                let mut delay = Duration::from_secs(60);
                if let Ok(pool) = store.pool("chatgpt") {
                    for p in pool
                        .current()
                        .into_iter()
                        .chain(pool.accounts.iter().filter(|p| Some(p.id) != pool.active))
                    {
                        let Some(account) = p.account().filter(|a| a.connected()) else {
                            continue;
                        };
                        has_connected = true;
                        if account.needs_refresh() {
                            let _ = store.renew(p.id).await;
                        } else {
                            delay = delay.min(account.wait());
                        }
                    }
                }
                drop(store);
                if has_connected {
                    tokio::select! {
                        _ = tokio::time::sleep(delay) => {},
                        _ = wake.notified() => {},
                    }
                } else {
                    wake.notified().await;
                }
            }
        });
    }

    #[cfg(test)]
    pub fn fixture(&self, provider: &str, secret: Option<Credential>) {
        let mut state = self.state.lock().unwrap();
        if let Some(secret) = secret {
            state.pools.insert(provider.into(), Pool::legacy(secret));
        } else {
            state.pools.remove(provider);
        }
    }
}

impl Update<'_> {
    pub fn commit(self) -> io::Result<()> {
        let id = self.provider;
        self.commit_as(id)
    }

    // A changed custom destination retires the old route and keys in the
    // same vault write. A saved conversation can never silently follow it.
    pub fn commit_as(self, destination: &str) -> io::Result<()> {
        let home = &self.store.home;
        let name = slot(self.provider);
        if destination != self.provider && (name != "custom" || slot(destination) != name) {
            return Err(stale());
        }
        let mut saved = Saved {
            accounts_v2: self
                .store
                .state
                .lock()
                .unwrap()
                .pools
                .iter()
                .filter(|(k, _)| slot(k) == name)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        };
        saved.accounts_v2.remove(self.provider);
        if let Some(definition) = &self.pool.custom {
            if saved.accounts_v2.contains_key(destination)
                || saved
                    .accounts_v2
                    .values()
                    .filter_map(|p| p.custom.as_ref())
                    .any(|c| c.label.to_lowercase() == definition.label.to_lowercase())
            {
                return Err(invalid("Choose a different provider name."));
            }
        }
        if self.pool.custom.is_some() || !self.pool.accounts.is_empty() {
            saved.accounts_v2.insert(destination.into(), self.pool);
        }
        let persisted = if saved.accounts_v2.is_empty() {
            vault::clear(home, name)?;
            true
        } else {
            match vault::save(home, name, &saved) {
                Ok(()) => true,
                // On an unsupported host a new slot can remain session-only.
                // Never overwrite or mask an existing protected account list.
                Err(e) if vault::exists(home, name) || e.kind() == io::ErrorKind::InvalidInput => {
                    return Err(e)
                }
                Err(_) => false,
            }
        };
        let revision = vault::revision(home, name)?;
        let mut state = self.store.state.lock().unwrap();
        state.pools.retain(|k, _| slot(k) != name);
        state.pools.extend(saved.accounts_v2);
        state.revisions.remove(name);
        if let Some(rev) = revision {
            state.revisions.insert(name, rev);
        }
        if persisted {
            state.temporary.remove(name);
        } else {
            state.temporary.insert(name);
        }
        drop(state);
        if name == "chatgpt" {
            self.store.wake_refresh.0.notify_one();
        }
        Ok(())
    }
}

// No URLs or model identifiers come from the fallback. The selected client
// owns both. This binding has authority over a single saved provider pool.
struct Selection {
    store: Arc<Accounts>,
    provider: String,
    model: String,
    revision: Uuid,
    ids: BTreeMap<u32, Uuid>,
}

impl Accounts {
    pub fn bind(
        self: &Arc<Self>,
        client: ProviderClient,
        provider: &str,
        model: &str,
        pool: &Pool,
    ) -> io::Result<ProviderClient> {
        let Some(active) = pool.current() else {
            return Ok(client);
        };
        if active.exhausted {
            return Err(invalid(
                "This account is paused. Select an account in Accounts & models to resume.",
            ));
        }
        let selector = Selection {
            store: self.clone(),
            provider: provider.into(),
            model: model.into(),
            revision: pool.revision,
            ids: pool.accounts.iter().map(|p| (p.number, p.id)).collect(),
        };
        Ok(client.with_account_selector(active.number, Arc::new(selector)))
    }
}

impl Profile {
    fn authorization(&self, provider: &str) -> Option<&str> {
        if self.exhausted {
            return None;
        }
        match (&self.credential, provider) {
            (Credential::ChatGpt(account), "chatgpt") if account.valid() => Some(&account.access),
            (Credential::Key(key), _)
                if !key.trim().is_empty() && presets::key_allowed(provider, key).is_ok() =>
            {
                Some(key)
            }
            _ => None,
        }
    }
}

impl Pool {
    fn advance(&mut self, provider: &str, current: Uuid) -> io::Result<()> {
        if !self.auto_switch || self.active != Some(current) {
            return Err(stale());
        }
        let index = self
            .accounts
            .iter()
            .position(|p| p.id == current)
            .ok_or_else(stale)?;
        self.accounts[index].exhausted = true;
        if let Some(next) = self.accounts[index + 1..]
            .iter()
            .chain(&self.accounts[..index])
            .find(|p| !p.exhausted && p.authorization(provider).is_some())
        {
            self.active = Some(next.id);
        }
        Ok(())
    }
}

impl Selection {
    fn choice(&self, pool: &Pool, current: Uuid) -> AccountChoice {
        let Some(p) = pool.current() else {
            return AccountChoice::Stop;
        };
        if self.ids.get(&p.number) != Some(&p.id) {
            return AccountChoice::Stop;
        }
        if p.id != current
            && (self.revision != pool.revision
                || !pool.auto_switch
                || !pool.get(current).is_ok_and(|prior| prior.exhausted))
        {
            return AccountChoice::Stop;
        }
        match p.authorization(&self.provider) {
            Some(key) => AccountChoice::Use {
                number: p.number,
                api_key: key.to_owned(),
            },
            None => AccountChoice::Stop,
        }
    }

    fn failure(&self, current: Uuid, reason: AccountLimit) -> io::Result<AccountChoice> {
        let allowed = match reason {
            AccountLimit::ChatGptAllowance => self.provider == "chatgpt",
            AccountLimit::OpenRouterCredits => self.provider == "openrouter",
            AccountLimit::CreditBalance => {
                !matches!(self.provider.as_str(), "chatgpt" | "openrouter")
            }
        };
        if !allowed {
            return Ok(AccountChoice::Keep);
        }
        // Parallel children can report the same old refusal. Advance only
        // once, then let all siblings adopt the committed replacement.
        let _transition = self.store.switching.lock().unwrap();
        let mut edit = self.store.edit(&self.provider)?;
        if self.revision != edit.pool.revision || !edit.pool.auto_switch {
            return Ok(AccountChoice::Keep);
        }
        if edit.pool.active != Some(current) {
            return Ok(self.choice(&edit.pool, current));
        }
        edit.pool.advance(&self.provider, current)?;
        let result = self.choice(&edit.pool, current);
        edit.commit()?;
        Ok(result)
    }
}

impl AccountSelector for Selection {
    fn resolve(&self, current: u32, model: &str, reason: Option<AccountLimit>) -> AccountChoice {
        let Some(&id) = self.ids.get(&current) else {
            return AccountChoice::Stop;
        };
        match reason {
            None => {
                let Ok(pool) = self.store.pool(&self.provider) else {
                    return AccountChoice::Stop;
                };
                if self.model != model && pool.active != Some(id) {
                    return AccountChoice::Stop;
                }
                self.choice(&pool, id)
            }
            Some(reason) if self.model == model => {
                self.failure(id, reason).unwrap_or(AccountChoice::Stop)
            }
            Some(_) => AccountChoice::Keep,
        }
    }
}

#[cfg(test)]
mod tests;

//! Browser sign-in for ChatGPT and OpenRouter. The daemon stores grants
//! through the platform vault and never returns them to the UI.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use jsonwebtoken::{decode, decode_header, jwk::JwkSet, Algorithm, DecodingKey, Validation};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::time::timeout;
use uuid::Uuid;

const ISSUER: &str = "https://auth.openai.com";
const RESOURCE: &str = "https://api.openai.com/v1";
const TOKEN: &str = "https://auth.openai.com/api/accounts/oauth/token";
const PLAN: &str = "chatgpt.tokens.use.direct";
const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const REGISTER: &str = "dynamic_agent_client";

fn fail(msg: &'static str) -> io::Error {
    io::Error::other(msg)
}
fn unavailable<T>(_: T) -> io::Error {
    fail("OpenAI is unavailable. Check your connection and try again.")
}
pub(crate) fn browser(link: &str) -> io::Result<()> {
    webbrowser::open(link)
        .map_err(|_| fail("Could not open the system browser. Check the default browser."))
}

#[derive(Serialize, Deserialize)]
struct Registration {
    host: Uuid,
    client: Option<String>,
    identity: Option<String>,
}

impl Registration {
    // The host belongs to the installation. Credentials and the verified
    // subject binding belong to an individual account in the protected vault.
    fn for_account(mut self, previous: Option<&Account>, use_legacy: bool) -> Self {
        if let Some(account) = previous {
            self.identity = account.binding.clone().or_else(|| {
                (self.client.as_ref() == Some(&account.client))
                    .then_some(self.identity)
                    .flatten()
            });
            self.client = Some(account.client.clone());
        } else if !use_legacy {
            self.client = None;
            self.identity = None;
        }
        self
    }

    fn load(home: &Path) -> io::Result<Self> {
        match std::fs::read(home.join("chatgpt-registration.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|_| fail("Cannot read ChatGPT registration.")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self {
                host: Uuid::new_v4(),
                client: None,
                identity: None,
            }),
            Err(_) => Err(fail("Could not open ChatGPT registration.")),
        }
    }
    fn save(&self, home: &Path) -> io::Result<()> {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let tmp = home.join(format!(".registration-{}.tmp", Uuid::new_v4()));
        let mut f = options.open(&tmp)?;
        f.write_all(&serde_json::to_vec(self)?)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(tmp, home.join("chatgpt-registration.json"))
    }
}
fn random() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

struct Attempt {
    state: String,
    nonce: String,
    verifier: String,
    redirect: String,
}
impl Attempt {
    fn new(port: u16) -> Self {
        Self {
            state: random(),
            nonce: random(),
            verifier: random(),
            redirect: format!("http://127.0.0.1:{port}/auth/callback"),
        }
    }
    fn url(&self, reg: &Registration) -> Url {
        let mut url = Url::parse("https://auth.openai.com/api/accounts/authorize").unwrap();
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(self.verifier.as_bytes()));
        url.query_pairs_mut().extend_pairs([
            ("client_id", reg.client.as_deref().unwrap_or(REGISTER)),
            ("ext_agent_host_id", &format!("urn:uuid:{}", reg.host)),
            ("response_type", "code"),
            ("redirect_uri", &self.redirect),
            ("scope", SCOPES),
            ("resource", RESOURCE),
            ("state", &self.state),
            ("nonce", &self.nonce),
            ("code_challenge_method", "S256"),
            ("code_challenge", &challenge),
        ]);
        if reg.client.is_none() {
            url.query_pairs_mut()
                .append_pair("agent_name_hint", "Kepik");
        }
        url
    }
    fn callback(&self, target: &str, prior: Option<&str>) -> io::Result<(String, String)> {
        let invalid = || fail("Invalid sign-in callback. Start sign-in again.");
        let query = target.strip_prefix("/auth/callback?").ok_or_else(invalid)?;
        let mut params = BTreeMap::new();
        for (k, v) in reqwest::Url::parse(&format!("{}?{query}", self.redirect))
            .map_err(|_| invalid())?
            .query_pairs()
        {
            if params.insert(k.into_owned(), v.into_owned()).is_some() {
                return Err(invalid());
            }
        }
        if params.get("state") != Some(&self.state) {
            return Err(invalid());
        }
        if params.contains_key("error") {
            return Err(fail("Sign-in was declined."));
        }
        let client = params
            .remove("client_id")
            .or_else(|| prior.map(str::to_owned))
            .ok_or_else(invalid)?;
        if client.trim().is_empty() || client == REGISTER || prior.is_some_and(|p| p != client) {
            return Err(invalid());
        }
        let code = params
            .remove("code")
            .filter(|c| !c.is_empty())
            .ok_or_else(invalid)?;
        Ok((client, code))
    }
    async fn receive(
        &self,
        listener: &TcpListener,
        prior: Option<&str>,
    ) -> io::Result<(String, String)> {
        loop {
            let (mut socket, _) = listener.accept().await?;
            let mut buf = vec![0; 16384];
            let line = timeout(Duration::from_secs(3), async {
                let mut n = 0;
                while n < buf.len() {
                    let read = socket.read(&mut buf[n..]).await.ok()?;
                    if read == 0 {
                        return None;
                    }
                    n += read;
                    if buf[..n].windows(4).any(|p| p == b"\r\n\r\n") {
                        return Some(n);
                    }
                }
                None
            })
            .await;
            let Ok(Some(n)) = line else { continue };
            let Ok(request) = std::str::from_utf8(&buf[..n]) else {
                continue;
            };
            let Some(target) = request
                .lines()
                .next()
                .and_then(|line| line.strip_prefix("GET "))
                .and_then(|s| s.split_once(' '))
                .map(|(t, _)| t)
            else {
                continue;
            };
            if !target.starts_with("/auth/callback?") {
                continue;
            }
            let result = self.callback(target, prior);
            let _=socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\nReturn to Kepik to check sign-in. You can close this tab.").await;
            return result;
        }
    }
}

#[derive(Deserialize)]
struct Identity {
    sub: String,
    nonce: String,
    email: Option<String>,
}
fn verify(jwt: &str, keys: &JwkSet, client: &str, nonce: &str) -> io::Result<Identity> {
    let invalid = || fail("ChatGPT identity verification failed.");
    let header = decode_header(jwt).map_err(|_| invalid())?;
    if header.alg != Algorithm::RS256 {
        return Err(invalid());
    }
    let jwk = keys
        .find(header.kid.as_deref().ok_or_else(invalid)?)
        .ok_or_else(invalid)?;
    let key = DecodingKey::from_jwk(jwk).map_err(|_| invalid())?;
    let mut validation = Validation::new(Algorithm::RS256);
    validation.set_issuer(&[ISSUER]);
    validation.set_audience(&[client]);
    validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    validation.leeway = 0;
    let id = decode::<Identity>(jwt, &key, &validation)
        .map_err(|_| invalid())?
        .claims;
    if id.nonce != nonce || id.sub.is_empty() {
        return Err(invalid());
    }
    Ok(id)
}

#[derive(Deserialize)]
struct Tokens {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    scope: Option<String>,
    expires_in: u64,
    token_type: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Account {
    pub(crate) label: String,
    pub(crate) access: String,
    refresh: String,
    client: String,
    expires: SystemTime,
    #[serde(default, alias = "identity")]
    binding: Option<String>,
}
impl Account {
    #[cfg(test)]
    pub(crate) fn other_fixture() -> Self {
        Self {
            access: "second-access".into(),
            refresh: "second-refresh".into(),
            client: "second-client".into(),
            binding: Some("second-binding".into()),
            ..Self::fixture()
        }
    }

    pub(crate) fn same_registration(&self, other: &Self) -> bool {
        self.client == other.client
    }
    pub(crate) fn connected(&self) -> bool {
        self.valid() || !self.refresh.is_empty()
    }
    pub(crate) fn signed_out(&self) -> Self {
        Self {
            label: self.label.clone(),
            client: self.client.clone(),
            binding: self.binding.clone(),
            access: String::new(),
            refresh: String::new(),
            expires: SystemTime::UNIX_EPOCH,
        }
    }
    pub(crate) fn needs_refresh(&self) -> bool {
        !self.refresh.is_empty() && (!self.valid() || self.wait() <= Duration::from_secs(10))
    }
    pub(crate) fn valid(&self) -> bool {
        SystemTime::now() < self.expires && !self.access.is_empty()
    }
    pub(crate) fn wait(&self) -> Duration {
        self.expires
            .duration_since(SystemTime::now() + Duration::from_secs(90))
            .unwrap_or_default()
            .max(Duration::from_secs(10))
    }
    fn apply(&mut self, mut tokens: Tokens, initial: bool) -> io::Result<()> {
        if !tokens.token_type.eq_ignore_ascii_case("bearer")
            || tokens.access_token.trim().is_empty()
            || tokens.expires_in == 0
            || tokens.scope.as_ref().map_or(initial, |s| {
                !s.split_ascii_whitespace().any(|scope| scope == PLAN)
            })
        {
            return Err(fail(
                "ChatGPT plan usage was not granted. Check account eligibility and consent.",
            ));
        }
        let expires = SystemTime::now()
            .checked_add(Duration::from_secs(tokens.expires_in))
            .ok_or_else(|| fail("Invalid credential lifetime."))?;
        if let Some(refresh) = tokens.refresh_token.take() {
            self.refresh = refresh;
        }
        self.access = tokens.access_token;
        self.expires = expires;
        Ok(())
    }
    pub(crate) async fn renew(&mut self) -> io::Result<()> {
        if self.refresh.is_empty() {
            return Err(fail("Sign in again."));
        }
        let tokens = token_request(&[
            ("grant_type", "refresh_token"),
            ("client_id", &self.client),
            ("refresh_token", &self.refresh),
            ("resource", RESOURCE),
        ])
        .await?;
        self.apply(tokens, false)
    }
    pub(crate) async fn revoke(&self) -> io::Result<()> {
        if self.refresh.is_empty() {
            return Err(fail("Revoke access in ChatGPT settings."));
        }
        let client = http()?;
        for delay in [0, 1, 2] {
            tokio::time::sleep(Duration::from_secs(delay)).await;
            let response = client
                .post("https://auth.openai.com/api/accounts/oauth/revoke")
                .form(&[
                    ("client_id", self.client.as_str()),
                    ("token", self.refresh.as_str()),
                    ("token_type_hint", "refresh_token"),
                ])
                .timeout(Duration::from_secs(6))
                .send()
                .await;
            match response {
                Ok(r) if r.status() == 200 => return Ok(()),
                Ok(r) if !r.status().is_server_error() => break,
                _ => continue,
            }
        }
        Err(fail(
            "Signed out locally. Revoke access in ChatGPT settings.",
        ))
    }
}
fn http() -> io::Result<Client> {
    Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(unavailable)
}
fn token_error(status: u16, error: &Value, refresh: bool) -> io::Error {
    let code = error["error"]
        .as_str()
        .or_else(|| error["error"]["code"].as_str())
        .or_else(|| error["code"].as_str());
    if refresh
        && matches!(status, 400 | 401 | 403)
        && matches!(
            code,
            Some(
                "invalid_grant"
                    | "invalid_refresh_token"
                    | "token_expired"
                    | "refresh_token_expired"
                    | "refresh_token_invalidated"
                    | "refresh_token_reused"
            )
        )
    {
        return io::Error::new(
            io::ErrorKind::PermissionDenied,
            "ChatGPT authorization expired or was rejected. Sign in again.",
        );
    }
    if !refresh && matches!(status, 400 | 401 | 403) {
        return fail("ChatGPT authorization expired or was rejected. Sign in again.");
    }
    unavailable(())
}

async fn token_request(params: &[(&str, &str)]) -> io::Result<Tokens> {
    let res = http()?
        .post(TOKEN)
        .form(params)
        .send()
        .await
        .map_err(unavailable)?;
    if !res.status().is_success() {
        let status = res.status().as_u16();
        let refresh = params.contains(&("grant_type", "refresh_token"));
        let body = if matches!(status, 400 | 401 | 403) && refresh {
            res.json::<Value>().await.unwrap_or_default()
        } else {
            Value::Null
        };
        return Err(token_error(status, &body, refresh));
    }
    res.json().await.map_err(unavailable)
}

pub(crate) async fn login(
    home: &Path,
    previous: Option<&Account>,
    use_legacy: bool,
) -> io::Result<Account> {
    let host = Registration::load(home)?;
    if !home.join("chatgpt-registration.json").exists() {
        host.save(home)?;
    }
    let registration = host.for_account(previous, use_legacy);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let attempt = Attempt::new(listener.local_addr()?.port());
    browser(attempt.url(&registration).as_str())?;
    let (client, code) = timeout(
        Duration::from_secs(180),
        attempt.receive(&listener, registration.client.as_deref()),
    )
    .await
    .map_err(|_| fail("Sign-in timed out. Try again."))??;
    drop(listener);
    let tokens = token_request(&[
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("client_id", &client),
        ("code_verifier", &attempt.verifier),
        ("redirect_uri", &attempt.redirect),
        ("resource", RESOURCE),
    ])
    .await?;
    let keys = http()?
        .get("https://auth.openai.com/.well-known/jwks.json")
        .send()
        .await
        .map_err(unavailable)?
        .error_for_status()
        .map_err(unavailable)?
        .json::<JwkSet>()
        .await
        .map_err(unavailable)?;
    let identity = verify(
        tokens.id_token.as_deref().unwrap_or_default(),
        &keys,
        &client,
        &attempt.nonce,
    )?;
    let binding = format!(
        "{:x}",
        Sha256::digest(format!("{}\0{}", client, identity.sub).as_bytes())
    );
    if registration
        .identity
        .as_ref()
        .is_some_and(|saved| saved != &binding)
    {
        return Err(fail("Different ChatGPT account. Use Add account instead."));
    }
    let label = identity
        .email
        .filter(|s| s.len() <= 150 && !s.chars().any(char::is_control))
        .unwrap_or_else(|| "ChatGPT account".into());
    let mut account = Account {
        client,
        label,
        access: String::new(),
        refresh: String::new(),
        expires: SystemTime::now(),
        binding: Some(binding),
    };
    account.apply(tokens, true)?;
    Ok(account)
}

fn model_list_error(status: u16) -> io::Error {
    let message = "ChatGPT model list unavailable. Check plan access.";
    if matches!(status, 401 | 403) {
        io::Error::new(io::ErrorKind::PermissionDenied, message)
    } else {
        fail(message)
    }
}

pub(crate) async fn models(access: &str) -> io::Result<Vec<Value>> {
    let mut response = http()?
        .get("https://api.openai.com/v1/models")
        .bearer_auth(access)
        .send()
        .await
        .map_err(unavailable)?;
    if !response.status().is_success() {
        return Err(model_list_error(response.status().as_u16()));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(unavailable)? {
        if bytes.len() + chunk.len() > 1024 * 1024 {
            return Err(fail("Model list too large."));
        }
        bytes.extend(chunk);
    }
    let entries = kepik_core::model_catalog::chatgpt_plan::parse_account_catalog(&bytes)
        .map_err(|_| fail("Unexpected ChatGPT model list."))?;
    Ok(entries
        .into_iter()
        .map(|m| serde_json::json!({"id":m.slug,"label":m.display_name}))
        .collect())
}

pub(crate) async fn openrouter() -> io::Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let attempt = Attempt::new(listener.local_addr()?.port());
    let mut url = Url::parse("https://openrouter.ai/auth").unwrap();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(attempt.verifier.as_bytes()));
    url.query_pairs_mut().extend_pairs([
        ("callback_url", attempt.redirect.as_str()),
        ("state", &attempt.state),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ]);
    browser(url.as_str())?;
    // OpenRouter issues a user-controlled key. Its callback omits client_id.
    let (_, code) = timeout(
        Duration::from_secs(180),
        attempt.receive(&listener, Some("openrouter")),
    )
    .await
    .map_err(|_| fail("OpenRouter sign-in timed out."))??;
    let refused = |_| fail("OpenRouter authorization failed. Try connecting again.");
    let reply = http()?
        .post("https://openrouter.ai/api/v1/auth/keys")
        .json(&serde_json::json!({
            "code":code,"code_verifier":attempt.verifier,"code_challenge_method":"S256"
        }))
        .send()
        .await
        .map_err(refused)?
        .error_for_status()
        .map_err(refused)?
        .json::<Value>()
        .await
        .map_err(refused)?;
    reply["key"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| fail("OpenRouter returned no key."))
}

pub(crate) fn forget_registration(home: &Path, account: &Account) -> io::Result<()> {
    let mut reg = Registration::load(home)?;
    if reg.client.as_ref() != Some(&account.client) {
        return Ok(());
    }
    reg.client = None;
    reg.identity = None;
    reg.save(home)
}

pub(crate) fn has_registration(home: &Path) -> bool {
    Registration::load(home).is_ok_and(|reg| reg.client.is_some())
}

#[cfg(test)]
impl Account {
    pub(crate) fn fixture() -> Self {
        Self {
            label: "Example".into(),
            access: "fixture-access".into(),
            client: "fixture-client".into(),
            refresh: "fixture-refresh".into(),
            expires: SystemTime::now() + Duration::from_secs(3600),
            binding: Some("fixture-binding".into()),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn model_list_rejection_is_distinct_from_a_temporary_outage() {
        for status in [401, 403, 429, 503] {
            let error = model_list_error(status);
            assert_eq!(
                error.kind() == io::ErrorKind::PermissionDenied,
                matches!(status, 401 | 403)
            );
            assert_eq!(
                error.to_string(),
                "ChatGPT model list unavailable. Check plan access."
            );
        }
    }

    #[test]
    fn account_refresh_preserves_sessions_on_transient_and_ambiguous_failures() {
        let invalid = serde_json::json!({"error":"invalid_grant"});
        for status in [302, 408, 429, 500, 502] {
            assert_ne!(
                token_error(status, &invalid, true).kind(),
                io::ErrorKind::PermissionDenied
            );
        }
        for value in [
            Value::Null,
            serde_json::json!({"error":"temporarily_unavailable"}),
            serde_json::json!({"error":{"message":"invalid_grant"}}),
        ] {
            assert_ne!(
                token_error(400, &value, true).kind(),
                io::ErrorKind::PermissionDenied
            );
        }
        assert_ne!(
            token_error(400, &invalid, false).kind(),
            io::ErrorKind::PermissionDenied
        );
        for value in [
            invalid,
            serde_json::json!({"error":{"code":"refresh_token_reused"}}),
        ] {
            assert_eq!(
                token_error(400, &value, true).kind(),
                io::ErrorKind::PermissionDenied
            );
        }
    }
    #[test]
    fn account_registration_migrates_embedded_v1_identity_without_the_auxiliary_file() {
        let home = tempfile::tempdir().unwrap();
        let mut v1 = serde_json::to_value(Account::fixture()).unwrap();
        v1["identity"] = v1.as_object_mut().unwrap().remove("binding").unwrap();
        let prior: Account = serde_json::from_value(v1).unwrap();
        let registration = Registration::load(home.path())
            .unwrap()
            .for_account(Some(&prior.signed_out()), false);
        assert_eq!(registration.identity.as_deref(), Some("fixture-binding"));
        assert_eq!(registration.client.as_deref(), Some("fixture-client"));
    }
    #[test]
    fn account_registration_separates_same_email_and_keeps_only_binding_on_sign_out() {
        let home = tempfile::tempdir().unwrap();
        let original = Account::fixture();
        let second = Account::other_fixture();
        assert_eq!(original.label, second.label);
        assert!(!original.same_registration(&second));
        let mut legacy = Registration::load(home.path()).unwrap();
        let host = legacy.host;
        legacy.client = Some(original.client.clone());
        legacy.identity = original.binding.clone();
        legacy.save(home.path()).unwrap();
        let fresh = Registration::load(home.path())
            .unwrap()
            .for_account(None, false);
        assert!(fresh.client.is_none() && fresh.identity.is_none());
        let start = Attempt::new(4444);
        assert!(start.url(&fresh).as_str().contains(REGISTER));
        assert_eq!(fresh.host, host);
        let signed_out = second.signed_out();
        assert!(!signed_out.valid() && !signed_out.connected());
        let stored = serde_json::to_string(&signed_out).unwrap();
        assert!(!stored.contains("second-access") && !stored.contains("second-refresh"));
        let reconnect = legacy.for_account(Some(&signed_out), false);
        assert_eq!(reconnect.host, host);
        assert_eq!(reconnect.identity, second.binding);
        let url = start.url(&reconnect);
        assert!(url.as_str().contains("client_id=second-client"));
        assert!(!url.as_str().contains("agent_name_hint"));
        let wrong = format!(
            "/auth/callback?state={}&code=abc&client_id=fixture-client",
            start.state
        );
        assert!(start.callback(&wrong, reconnect.client.as_deref()).is_err());
        assert_eq!(
            Registration::load(home.path()).unwrap().client,
            Some(original.client)
        );
    }
    #[test]
    fn login_checks_callback_state_and_client() {
        let a = Attempt::new(12345);
        let target = format!("/auth/callback?state={}&code=example", a.state);
        let issued = format!("{target}&client_id=issued");
        assert!(a.callback(&target, None).is_err());
        assert_eq!(
            a.callback(&issued, None).unwrap(),
            ("issued".into(), "example".into())
        );
        assert!(a.callback(&issued, Some("other")).is_err());
        assert!(a
            .callback(&issued.replace(&a.state, "wrong"), None)
            .is_err());
        assert!(a
            .callback(&format!("{issued}&state={}", a.state), None)
            .is_err());
        assert!(a
            .callback(&format!("{issued}&error=access_denied"), None)
            .is_err());
        assert!(a.callback(&target, Some("issued")).is_ok());
    }
    #[test]
    fn login_preserves_host_and_uses_pkce() {
        let temp = tempfile::tempdir().unwrap();
        let mut reg = Registration::load(temp.path()).unwrap();
        let a = Attempt::new(23456);
        let url = a.url(&reg);
        assert!(!url.as_str().contains(&a.verifier));
        assert!(url.as_str().contains("code_challenge_method=S256"));
        assert!(url.as_str().contains("agent_name_hint=Kepik"));
        reg.client = Some(Account::fixture().client);
        reg.save(temp.path()).unwrap();
        assert!(!a.url(&reg).as_str().contains("agent_name_hint"));
        forget_registration(temp.path(), &Account::other_fixture()).unwrap();
        assert_eq!(Registration::load(temp.path()).unwrap().client, reg.client);
        forget_registration(temp.path(), &Account::fixture()).unwrap();
        let fresh = Registration::load(temp.path()).unwrap();
        assert_eq!(reg.host, fresh.host);
        assert!(fresh.client.is_none());
    }
    #[test]
    fn login_requires_plan_and_rotates_refresh() {
        let mut a = Account::fixture();
        let grant = |scope: Option<&str>| Tokens {
            access_token: "new-access".into(),
            refresh_token: Some("rotated".into()),
            expires_in: 3600,
            id_token: None,
            scope: scope.map(str::to_owned),
            token_type: "Bearer".into(),
        };
        assert!(a.apply(grant(None), true).is_err());
        assert!(a.apply(grant(Some("openid")), true).is_err());
        assert!(a.apply(grant(Some("openid")), false).is_err());
        a.apply(grant(Some(PLAN)), true).unwrap();
        assert_eq!(a.refresh, "rotated");
        assert_eq!(a.access, "new-access");
    }
}

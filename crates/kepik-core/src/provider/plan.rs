//! OpenCode Go expects a client identity and stable conversation ID.
//! Scope both headers to this specific plan and omit local identifiers.
use super::{Client, ProviderClient, ProviderError, ProviderProtocol};
use reqwest::header::{HeaderMap, HeaderValue, USER_AGENT};
use sha2::{Digest, Sha256};

const GO_ORIGIN: &str = "https://opencode.ai/inference/go/openai";

fn headers(session: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        USER_AGENT,
        HeaderValue::from_static(concat!("kepik/", env!("CARGO_PKG_VERSION"))),
    );
    let tag = Sha256::digest(format!("kepik:opencode-go:{session}").as_bytes());
    headers.insert(
        "x-opencode-session",
        format!("{tag:x}").parse().expect("hex"),
    );
    headers
}

impl ProviderClient {
    pub fn with_opencode_go_session(mut self, session: &str) -> Result<Self, ProviderError> {
        if self.base_url != GO_ORIGIN
            || self.protocol != Some(ProviderProtocol::OpenAi)
            || session.is_empty()
        {
            return Err(ProviderError::Configuration(
                "Invalid OpenCode Go session.".into(),
            ));
        }
        self.client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .default_headers(headers(session))
            .build()
            .map_err(ProviderError::transport)?;
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_session_headers_are_stable_opaque_and_origin_bound() {
        let first = headers("s_fixture");
        assert_eq!(first, headers("s_fixture"));
        assert_ne!(first, headers("s_another"));
        assert_eq!(first["x-opencode-session"].len(), 64);
        assert!(first[USER_AGENT].to_str().unwrap().starts_with("kepik/"));
        let client = |origin: &str| {
            ProviderClient::with_protocol(origin, "fixture", ProviderProtocol::OpenAi)
        };
        assert!(client(GO_ORIGIN)
            .with_opencode_go_session("s_fixture")
            .is_ok());
        assert!(client("https://opencode.ai/inference/openai")
            .with_opencode_go_session("s_fixture")
            .is_err());
        assert!(client(GO_ORIGIN).with_opencode_go_session("").is_err());
    }

    #[test]
    fn metered_zai_and_minimax_have_distinct_exact_paths() {
        for (origin, path) in [
            (
                "https://api.z.ai/api/paas/v4",
                "https://api.z.ai/api/paas/v4/chat/completions",
            ),
            (
                "https://api.minimax.io",
                "https://api.minimax.io/v1/chat/completions",
            ),
            (
                "https://api.kimi.ai/coding",
                "https://api.kimi.ai/coding/v1/chat/completions",
            ),
        ] {
            let client = ProviderClient::new(origin, "fixture");
            assert_eq!(client.chat_endpoint("chat/completions"), path);
        }
    }
}

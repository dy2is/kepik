//! The daemon owns account selection. A selection can only replace the
//! bearer on this client. Model, endpoint, transport and tool policy stay put.
use super::{responses_error_code, validate_endpoint, ChatMessage, ProviderClient, ProviderError};
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AccountLimit {
    CreditBalance,
    ChatGptAllowance,
    OpenRouterCredits,
}

/// Free-form messages, a bare 402/429 and a generic quota category do not
/// distinguish insufficient credit from a spend cap, throttling or a policy.
pub(super) fn account_limit(value: &Value, status: Option<u16>) -> Option<AccountLimit> {
    if !matches!(status, None | Some(402 | 429))
        || has_output(value)
        || has_output(&value["response"])
        || (!value["status"].is_null() && value["status"] != "failed")
    {
        return None;
    }
    let error = &value["error"];
    let source = &error["metadata"]["limit_source"];
    if !source.is_null() || !error["metadata"]["reason"].is_null() {
        return (matches!(status, None | Some(402))
            && error["code"] == 402
            && value["code"].is_null()
            && (error["type"].is_null() || error["type"] == "insufficient_credits")
            && source == "openrouter_credits"
            && error["metadata"]["reason"].is_null())
        .then_some(AccountLimit::OpenRouterCredits);
    }
    // A type alone is a category. Require the precise code on the error.
    if value["code"].is_null() && error["code"].is_null() {
        return None;
    }
    let code = responses_error_code(value)?;
    if !error["type"].is_null()
        && error["type"] != code
        && !matches!(
            error["type"].as_str(),
            Some("insufficient_quota" | "usage_limit_error" | "invalid_request_error")
        )
    {
        return None;
    }
    match code {
        "credit_balance_exhausted" => Some(AccountLimit::CreditBalance),
        kepik_types::CHATGPT_USAGE_LIMIT if status != Some(402) => {
            Some(AccountLimit::ChatGptAllowance)
        }
        _ => None,
    }
}

/// Vendor-specific codes only have meaning on the origin that documents
/// them. Never parse prose or treat a generic HTTP status as a balance.
pub(super) fn vendor_balance(url: &reqwest::Url, status: u16, value: &Value) -> bool {
    let error = &value["error"];
    if url.scheme() != "https"
        || url.port().is_some()
        || !value.is_object()
        || has_output(value)
        || has_output(&value["response"])
        || (!value["status"].is_null() && value["status"] != "failed")
        || !error["metadata"].is_null()
        || !value["metadata"].is_null()
        || !value["response"].is_null()
        || !error["details"].is_null()
        || !error["reason"].is_null()
        || !value["reason"].is_null()
    {
        return false;
    }
    let code = if error["code"].is_null() {
        &value["code"]
    } else {
        &error["code"]
    };
    if (!value["code"].is_null() && value["code"] != *code)
        || ![&value["type"], &error["type"]]
            .iter()
            .all(|v| v.is_null() || v.is_string())
    {
        return false;
    }
    let types = |allowed: &[&str]| {
        [&value["type"], &error["type"]]
            .into_iter()
            .filter_map(Value::as_str)
            .all(|s| allowed.contains(&s))
    };
    match (url.host_str(), status) {
        // The structured subcode differentiates an empty wallet from
        // 2300/2309–2313 (spend caps), an unpaid invoice or a missing plan.
        (Some("api.mistral.ai"), 402) => {
            (code == 2308 || code == "2308")
                && types(&["billing_wallet_depleted", "error"])
                && error["status"].is_null()
        }
        (Some("generativelanguage.googleapis.com"), 402) => {
            error["code"] == 402 && error["status"] == "RESOURCE_EXHAUSTED" && types(&["error"])
        }
        (Some("api.deepseek.com"), 402) => {
            error.is_object()
                && matches!(
                    code.as_str(),
                    Some("invalid_request_error" | "insufficient_balance")
                )
                && types(&["invalid_request_error", "insufficient_balance"])
                && error["status"].is_null()
        }
        (Some("api.minimax.io"), 402 | 429) => {
            (code == 1008
                || code == "1008"
                || (code.is_null() && value["base_resp"]["status_code"] == 1008))
                && types(&["insufficient_balance", "error"])
                && error["status"].is_null()
                && (value["base_resp"]["status_code"].is_null()
                    || value["base_resp"]["status_code"] == 1008)
        }
        _ => false,
    }
}

pub(super) fn has_output(value: &Value) -> bool {
    let output = &value["output"];
    let tokens = [
        &value["usage"]["output_tokens"],
        &value["usage"]["completion_tokens"],
        &value["usage"]["output_tokens_details"]["reasoning_tokens"],
        &value["usageMetadata"]["candidatesTokenCount"],
        &value["usageMetadata"]["thoughtsTokenCount"],
    ];
    (!output.is_null() && !output.as_array().is_some_and(Vec::is_empty))
        || tokens.iter().any(|t| !t.is_null() && **t != 0)
        || [
            "delta",
            "item",
            "part",
            "output_text",
            "choices",
            "candidates",
            "content",
        ]
        .iter()
        .any(|k| !value[*k].is_null())
}

pub enum AccountChoice {
    Keep,
    /// The account was removed or cannot be verified. Send nothing.
    Stop,
    Use {
        number: u32,
        api_key: String,
    },
}

pub trait AccountSelector: Send + Sync {
    /// Called both before dispatch (no limit) and after a confirmed refusal
    /// with no output. Never returns an endpoint or a model substitution.
    fn resolve(&self, current: u32, model: &str, limit: Option<AccountLimit>) -> AccountChoice;
}

#[derive(Clone)]
pub(super) struct Binding {
    current: u32,
    attempted: BTreeSet<u32>,
    selector: Arc<dyn AccountSelector>,
}

impl ProviderClient {
    pub fn with_account_selector(
        mut self,
        current: u32,
        selector: Arc<dyn AccountSelector>,
    ) -> Self {
        self.account = Some(Binding {
            current,
            attempted: BTreeSet::from([current]),
            selector,
        });
        self
    }

    pub(crate) fn resolve_account(
        &mut self,
        model: &str,
        prior: &[ChatMessage],
        limit: Option<AccountLimit>,
        allow_change: bool,
    ) -> Result<Option<(u32, u32)>, ProviderError> {
        let Some(binding) = &mut self.account else {
            return Ok(None);
        };
        let stopped = || {
            ProviderError::Configuration(
                "Account unavailable or changed. Select an account in Accounts & models.".into(),
            )
        };
        let (number, api_key) = match binding.selector.resolve(binding.current, model, limit) {
            AccountChoice::Keep => return Ok(None),
            AccountChoice::Stop => return Err(stopped()),
            AccountChoice::Use { number, api_key } => (number, api_key),
        };
        if api_key.is_empty() {
            return Err(stopped());
        }
        validate_endpoint(&self.base_url, &api_key)?;
        let from = binding.current;
        if from == number {
            if limit.is_some() {
                return Err(stopped());
            }
            // Refresh of the same, validated registration.
            self.api_key = api_key;
            return Ok(None);
        }
        if !allow_change || api_key == self.api_key || !binding.attempted.insert(number) {
            return Err(stopped());
        }
        self.api_key = api_key;
        binding.current = number;
        // Never send opaque reasoning, native replay items or signed artifacts
        // issued for another account. Re-index settled public tool exchanges.
        self.begin_provider_turn(model, prior);
        Ok(Some((from, number)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn account_switch_vendor_codes_require_the_exact_origin_and_exclude_caps_and_partial_results() {
        for (host, status, body) in [
            (
                "api.deepseek.com",
                402,
                json!({"error":{"type":"invalid_request_error","code":"invalid_request_error"}}),
            ),
            (
                "api.mistral.ai",
                402,
                json!({"code":2308,"type":"billing_wallet_depleted"}),
            ),
            (
                "generativelanguage.googleapis.com",
                402,
                json!({"error":{"status":"RESOURCE_EXHAUSTED","code":402}}),
            ),
            (
                "api.minimax.io",
                429,
                json!({"base_resp":{"status_code":1008}}),
            ),
        ] {
            let url = reqwest::Url::parse(&format!("https://{host}/v1/chat/completions")).unwrap();
            assert!(vendor_balance(&url, status, &body), "{host}");
            for other in [
                format!("http://{host}"),
                format!("https://{host}:444"),
                format!("https://{host}.other.invalid"),
                "https://api.anthropic.com".into(),
            ] {
                assert!(!vendor_balance(
                    &reqwest::Url::parse(&other).unwrap(),
                    status,
                    &body
                ));
            }
            for extra in [
                json!({"choices":[]}),
                json!({"usage":{"output_tokens":1}}),
                json!({"code":"project_spend_limit_exceeded"}),
                json!({"type":"rate_limit_error"}),
                json!({"response":{"output":[1]}}),
                json!({"metadata":{"reason":"cap"}}),
            ] {
                let mut conflict = body.clone();
                conflict
                    .as_object_mut()
                    .unwrap()
                    .extend(extra.as_object().unwrap().clone());
                assert!(
                    !vendor_balance(&url, status, &conflict),
                    "{host} {conflict}"
                );
            }
            for bad in [
                json!({}),
                json!({"error":{"message":"Insufficient balance"}}),
                json!({"error":{"code":2300}}),
                json!({"type":"billing_spend_limit_api_key","code":2313}),
                json!({"error":{"code":429,"status":"RESOURCE_EXHAUSTED"}}),
            ] {
                assert!(!vendor_balance(&url, status, &bad));
            }
            assert!(!vendor_balance(&url, 403, &body));
        }
    }

    #[test]
    fn account_switch_requires_a_precise_non_conflicting_balance_refusal() {
        let insufficient =
            json!({"error":{"code":"credit_balance_exhausted","type":"insufficient_quota"}});
        assert_eq!(
            account_limit(&insufficient, Some(429)),
            Some(AccountLimit::CreditBalance)
        );
        let plan = json!({"error":{"code":kepik_types::CHATGPT_USAGE_LIMIT}});
        assert_eq!(
            account_limit(&plan, Some(429)),
            Some(AccountLimit::ChatGptAllowance)
        );
        assert_eq!(
            account_limit(&plan, None),
            Some(AccountLimit::ChatGptAllowance)
        );
        for status in [200, 400, 401, 403, 404, 500, 503] {
            assert_eq!(account_limit(&insufficient, Some(status)), None);
            assert_eq!(account_limit(&plan, Some(status)), None);
        }
        let router = json!({"error":{"code":402,"metadata":{"limit_source":"openrouter_credits"}}});
        assert_eq!(
            account_limit(&router, Some(402)),
            Some(AccountLimit::OpenRouterCredits)
        );
        for body in [
            json!({"error":{"code":402}}),
            json!({"error":{"code":402,"type":"rate_limit_error","metadata":{"limit_source":"openrouter_credits"}}}),
            json!({"error":{"code":402,"metadata":{"limit_source":"openrouter_key_limit"}}}),
            json!({"error":{"code":402,"metadata":{"limit_source":"openrouter_credits","reason":"in_flight_budget_exhausted"}}}),
            json!({"error":{"code":402,"metadata":{"reason":"weight_exceeds_budget"}}}),
            json!({"error":{"type":"insufficient_quota"}}),
            json!({"error":{"type":"credit_balance_exhausted"}}),
            json!({"error":{"message":"credit_balance_exhausted"}}),
            json!({"code":"rate_limit_exceeded","error":{"code":"credit_balance_exhausted"}}),
            json!({"error":{"code":"credit_balance_exhausted","type":"rate_limit_error"}}),
            json!({"error":{"code":"credit_balance_exhausted"},"usage":{"output_tokens":2}}),
            json!({"error":{"code":"credit_balance_exhausted"},"usage":{"completion_tokens":1}}),
            json!({"error":{"code":"credit_balance_exhausted"},"usageMetadata":{"candidatesTokenCount":1}}),
            json!({"error":{"code":"credit_balance_exhausted"},"response":{"output":[{"type":"function_call"}]}}),
            json!({"error":{"code":kepik_types::CHATGPT_USAGE_LIMIT},"status":"completed"}),
            json!({"code":"credit_balance_exhausted","output":[{"type":"function_call"}]}),
        ] {
            for status in [Some(402), Some(429), None] {
                assert_eq!(account_limit(&body, status), None, "{body} {status:?}");
            }
        }
        for code in [
            "insufficient_quota",
            "organization_spend_limit_exceeded",
            "api_key_spend_limit_exceeded",
            "organization_usage_limit_exceeded",
            "project_spend_limit_exceeded",
            "usage_limit_reached",
            "subscription_sharing_usage_unavailable",
            "rate_limit_exceeded",
            "invalid_api_key",
            "server_error",
            "unknown",
        ] {
            let error = json!({"error":{"code":code}});
            assert_eq!(account_limit(&error, Some(429)), None, "{code}");
            assert_eq!(account_limit(&error, None), None, "{code}");
        }
    }
}

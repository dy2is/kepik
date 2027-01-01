//! Plain words for the troubles of a model service: the wait before a new
//! attempt, and the error that ends a turn.

use serde_json::Value;

/// Characters of the raw error kept under the plain sentence.
const DETAIL_MAX: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RetryClass {
    Timeout,
    Server,
    RateLimit,
    Transport,
}

/// The wait before the next attempt of the current request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProviderRetry {
    pub(crate) class: RetryClass,
    pub(crate) attempt: u32,
    pub(crate) delay_ms: u64,
}

impl ProviderRetry {
    pub(crate) fn from_wire(payload: &Value) -> Option<Self> {
        let class = match payload["class"].as_str() {
            Some("timeout") => RetryClass::Timeout,
            Some("rate_limit") => RetryClass::RateLimit,
            Some("transport") => RetryClass::Transport,
            // An older daemon only reported this status, without a class.
            None if payload["status"].as_u64() == Some(524) => RetryClass::Timeout,
            _ => RetryClass::Server,
        };
        Some(Self {
            class,
            attempt: u32::try_from(payload["attempt"].as_u64()?)
                .ok()
                .filter(|n| *n > 0)?,
            delay_ms: payload["delay_ms"].as_u64().filter(|ms| *ms >= 1_000)?,
        })
    }

    pub(crate) fn label(self) -> String {
        let cause = match self.class {
            RetryClass::Timeout => "The service is slow to answer",
            RetryClass::Server => "Service busy",
            RetryClass::RateLimit => "Too many requests",
            RetryClass::Transport => "No connection",
        };
        let seconds = self.delay_ms.div_ceil(1000);
        let attempt = match self.attempt {
            1 => String::new(),
            n => format!(" (attempt {n})"),
        };
        format!("{cause}, trying again in {seconds} s{attempt}")
    }
}

const UNAVAILABLE: (&str, &str) = (
    "The service is temporarily unavailable.",
    "Continue here in a moment.",
);
const TOO_MANY: (&str, &str) = (
    "Too many requests.",
    "Wait a little before continuing here.",
);
pub(crate) const DENIED: (&str, &str) = (
    "The service denied access.",
    "Check the active account and its permissions.",
);

/// What happened and what to do about it, for the codes the engine checks.
fn code_words(code: &str) -> Option<(&'static str, &'static str)> {
    Some(match code {
        "server_error"
        | "internal_error"
        | "server_is_overloaded"
        | "service_unavailable_error"
        | "subscription_sharing_usage_unavailable"
        | "subscription_sharing_user_unavailable" => UNAVAILABLE,
        "rate_limit_exceeded" | "rate_limit_error" | "slow_down" => TOO_MANY,
        "invalid_api_key"
        | "authentication_error"
        | "permission_error"
        | "subscription_sharing_invalid_user"
        | "subscription_sharing_user_not_eligible"
        | "chatpass_v2_scope_not_authorized"
        | "chatpass_v2_invalid_authorization_context" => DENIED,
        "model_not_found" => (
            "This model is unavailable for the active account.",
            "Check the selected model.",
        ),
        "context_length_exceeded" => (
            "The model's context is full.",
            "Shorten the input or choose a model with a larger context.",
        ),
        "max_output_tokens" => (
            "The response reached its length limit.",
            "Ask the model to continue here.",
        ),
        "invalid_encrypted_content" => (
            "The model could not reuse its previous state.",
            "Continue with a new message here.",
        ),
        "invalid_request_error"
        | "invalid_prompt"
        | "subscription_sharing_unsupported_capability"
        | "subscription_sharing_route_not_supported" => (
            "The service rejected this request.",
            "Check the model and its options.",
        ),
        "content_filter" => (
            "The service stopped this response.",
            "Its content filter was triggered.",
        ),
        _ => return None,
    })
}

/// Older journal rows wrap the service response in a stream error.
fn legacy_response(raw: &str) -> (Option<u64>, &str) {
    let text = raw
        .split_once(": ")
        .and_then(|(prefix, rest)| {
            (prefix.starts_with("provider stream could not start")
                || prefix.starts_with("provider stream failed")
                || prefix.starts_with("retry ceiling reached for this objective ("))
            .then_some(rest)
        })
        .unwrap_or(raw);
    let Some(rest) = text
        .strip_prefix("provider HTTP ")
        .or_else(|| text.strip_prefix("Responses HTTP "))
    else {
        return (None, text);
    };
    let status = rest.split([' ', ':']).next().and_then(|n| n.parse().ok());
    (status, rest.split_once(':').map_or("", |(_, body)| body))
}

/// Refusals may repeat a credential anywhere in the body. Prefer a denial
/// over conflicting status or code fields and keep only public facts.
fn access_detail(payload: &Value, raw: &str) -> Option<String> {
    let (legacy, body) = legacy_response(raw.trim());
    let body = body.trim_start();
    let parsed = if body.starts_with(['[', '{']) {
        serde_json::from_str::<Value>(body).unwrap_or_default()
    } else {
        Value::Null
    };
    let rows = parsed
        .as_array()
        .map_or(std::slice::from_ref(&parsed), Vec::as_slice);
    let number = |v: &Value| v.as_u64().or_else(|| v.as_str()?.parse().ok());
    let mut status = None;
    let mut access = None;
    for row in std::iter::once(payload).chain(rows) {
        for field in [
            &row["provider_code"],
            &row["code"],
            &row["type"],
            &row["error"]["code"],
            &row["error"]["type"],
        ] {
            if let Some(code) = field.as_str().filter(|s| code_words(s) == Some(DENIED)) {
                access.get_or_insert(code);
            }
        }
        for n in [
            number(&row["http_status"]),
            number(&row["status"]),
            legacy,
            number(&row["code"]),
            number(&row["error"]["status"]),
            number(&row["error"]["code"]),
        ]
        .into_iter()
        .flatten()
        .filter(|n| (100..600).contains(n))
        {
            if status.is_none() || (!matches!(status, Some(401 | 403)) && matches!(n, 401 | 403)) {
                status = Some(n);
            }
        }
    }
    match (status, access) {
        (Some(n), Some(code)) => Some(format!("HTTP {n} · {code}")),
        (Some(n @ (401 | 403)), None) => Some(format!("HTTP {n}")),
        (None, Some(code)) => Some(code.to_owned()),
        _ => None,
    }
}

/// The short sentence for the notice band and the full text for the
/// transcript, or `None` when the error does not come from the service.
pub(crate) fn error_words(payload: &Value, raw: Option<&str>) -> Option<(&'static str, String)> {
    let raw = raw.unwrap_or_default();
    if let Some(detail) = access_detail(payload, raw) {
        let unavailable = detail == "HTTP 403" && payload["provider_code"] == "model_not_found";
        let (headline, advice) = code_words("model_not_found")
            .filter(|_| unavailable)
            .unwrap_or(DENIED);
        return Some((headline, format!("{headline} {advice}\nDetails: {detail}")));
    }
    let code = payload["provider_code"].as_str();
    let transient = payload["terminal"] == false;
    if !transient && code.is_some_and(kepik_types::is_provider_usage_limit) {
        return None;
    }
    // An unknown code never becomes terminal text.
    let known = code.and_then(|code| Some((code, code_words(code)?)));
    let status = payload["http_status"].as_u64();
    let class = payload["classification"].as_str();
    let (headline, advice) = match (known, status, class) {
        (Some((_, words)), _, _) => words,
        (_, _, Some("journal" | "tool" | "engine" | "budget" | "cancelled")) => return None,
        (_, Some(401 | 403), _) => DENIED,
        (_, Some(404), _) => code_words("model_not_found")?,
        (_, Some(429), _) | (_, None, Some("rate_limit")) => TOO_MANY,
        (_, Some(500..=599), _) | (_, None, Some("server")) => UNAVAILABLE,
        (_, _, Some("transport")) => (
            "The connection to the service was lost.",
            "Check the network, then continue here.",
        ),
        (_, _, Some("stall")) => (
            "The service stopped answering.",
            "Continue here in a moment.",
        ),
        (_, Some(_), _) => ("The service returned an error.", ""),
        // Older rows only have the text. A wrong local setting and a message
        // of the daemon itself are not errors of the service.
        _ if transient
            || code.is_some()
            || matches!(class, Some("unknown" | "content"))
            || raw.trim_start().starts_with(['{', '['])
            || (["provider ", "Responses ", "incomplete provider"]
                .iter()
                .any(|start| raw.starts_with(start))
                && !raw.contains("configuration error")) =>
        {
            ("The service returned an error.", "")
        }
        _ => return None,
    };
    let mut text = headline.to_owned();
    if !advice.is_empty() {
        text = format!("{text} {advice}");
    }
    let detail = crate::markdown::sanitize_text(raw).replace('\n', " ");
    let detail = detail.trim();
    let detail = detail
        .strip_prefix(&text)
        .or_else(|| detail.strip_prefix(headline))
        .unwrap_or(detail)
        .trim_start();
    if let Some((code, _)) = known {
        text = format!("{text} ({code})");
    }
    if !detail.is_empty() {
        let short: String = detail.chars().take(DETAIL_MAX).collect();
        let more = if short.len() < detail.len() {
            "..."
        } else {
            ""
        };
        text = format!("{text}\nDetails: {short}{more}");
    }
    Some((headline, text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_wait_says_why_and_never_shows_a_status_code() {
        let label = |payload: Value| ProviderRetry::from_wire(&payload).unwrap().label();
        for (class, words) in [
            ("server", "Service busy, trying again in 4 s"),
            ("rate_limit", "Too many requests, trying again in 4 s"),
            ("transport", "No connection, trying again in 4 s"),
            (
                "timeout",
                "The service is slow to answer, trying again in 4 s",
            ),
            ("future", "Service busy, trying again in 4 s"),
        ] {
            let wait = json!({"class":class,"status":503,"attempt":1,"delay_ms":3_100});
            assert_eq!(label(wait), words);
        }
        let old = json!({"status":524,"attempt":3,"delay_ms":4_000});
        assert_eq!(
            label(old),
            "The service is slow to answer, trying again in 4 s (attempt 3)"
        );
        for broken in [
            json!({"class":"server","attempt":0,"delay_ms":1}),
            json!({"class":"server","attempt":0,"delay_ms":1_000}),
            json!({"class":"transport","attempt":1,"delay_ms":999}),
            json!({"class":"server","attempt":1}),
        ] {
            assert_eq!(ProviderRetry::from_wire(&broken), None);
        }
    }

    #[test]
    fn a_service_error_starts_with_a_plain_sentence() {
        let words = |payload: Value, raw: &str| error_words(&payload, Some(raw));
        for (payload, headline) in [
            (json!({"provider_code":"invalid_api_key"}), DENIED.0),
            (json!({"http_status":403}), DENIED.0),
            (
                json!({"http_status":404}),
                "This model is unavailable for the active account.",
            ),
            (json!({"http_status":429}), TOO_MANY.0),
            (
                json!({"http_status":503,"classification":"server"}),
                UNAVAILABLE.0,
            ),
            (
                json!({"classification":"transport"}),
                "The connection to the service was lost.",
            ),
            (
                json!({"classification":"stall"}),
                "The service stopped answering.",
            ),
            (
                json!({"http_status":400,"classification":"content"}),
                "The service returned an error.",
            ),
            (json!({}), "The service returned an error."),
        ] {
            let (short, text) = words(payload, "provider HTTP 503: raw\ntext").unwrap();
            assert_eq!(short, headline);
            assert!(text.starts_with(headline), "{text}");
            if headline == DENIED.0 {
                assert!(!text.contains("raw text"), "{text}");
            } else {
                assert!(
                    text.ends_with("\nDetails: provider HTTP 503: raw text"),
                    "{text}"
                );
            }
        }
        let (_, text) = words(json!({}), &format!("provider {}", "x".repeat(900))).unwrap();
        assert!(text.chars().count() < 260 && text.ends_with("..."));
        let (_, text) = words(json!({"provider_code":"secret\n"}), "provider failed").unwrap();
        assert!(!text.contains("secret"));
        let raw = r#"{"error":{"message":"busy"}}"#;
        let (headline, text) = words(json!({}), raw).unwrap();
        assert_eq!(headline, "The service returned an error.");
        assert!(text.ends_with(raw));
        let (headline, _) = words(json!({"terminal":false}), "upstream reset").unwrap();
        assert_eq!(headline, "The service returned an error.");
    }

    #[test]
    fn a_refused_model_is_not_explained_as_a_bad_key() {
        let payload = json!({"http_status":403,"provider_code":"model_not_found"});
        let (headline, text) = error_words(&payload, Some("provider HTTP 403: private")).unwrap();
        assert_eq!(
            headline,
            "This model is unavailable for the active account."
        );
        assert!(text.ends_with("Details: HTTP 403") && !text.contains("private"));
    }

    #[test]
    fn service_details_do_not_repeat_the_headline() {
        let payload = json!({"classification":"server"});
        let (headline, advice) = UNAVAILABLE;
        let summary = format!("{headline} {advice}");
        for raw in [headline, summary.as_str()] {
            assert_eq!(error_words(&payload, Some(raw)).unwrap().1, summary);
            let extra = format!("{raw} Request rejected.");
            assert_eq!(
                error_words(&payload, Some(&extra)).unwrap().1,
                format!("{summary}\nDetails: Request rejected.")
            );
        }
    }

    #[test]
    fn errors_of_kepik_itself_are_not_blamed_on_the_service() {
        for (payload, raw) in [
            (json!({}), "session state is unavailable"),
            (json!({}), "provider configuration error: no URL"),
            (json!({"classification":"engine"}), "provider text quoted"),
            (json!({"classification":"journal"}), "disk full"),
        ] {
            assert_eq!(error_words(&payload, Some(raw)), None, "{raw}");
        }
    }
}

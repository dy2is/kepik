//! Regression pins for leak classes the security audit found in
//! `storage::redaction`. Each test names the literal that must not survive.

use kepik_core::storage::redaction::{
    contains_secret_pattern, redact_for_diagnostics, redact_text_serving, redact_value_serving,
};
use serde_json::json;

/// The entropy token charset omitted `/`, so an AWS secret key was split at
/// every `/` into fragments shorter than 32 chars and never examined.
#[test]
fn an_aws_secret_key_is_scrubbed_from_the_serving_view() {
    let text = "aws_secret_access_key=wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
    let out = redact_text_serving(text);
    assert!(
        !out.contains("wJalrXUtnFEMI"),
        "AWS secret key survived the serving redactor: {out}"
    );
}

/// The same literal must also trip the fail-closed detector, otherwise a
/// "refuse if a secret survives" guard passes while the secret is present.
#[test]
fn an_aws_secret_key_is_detected_by_the_guard() {
    let text = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
    assert!(
        contains_secret_pattern(text),
        "the guard did not flag an AWS secret key"
    );
}

/// `sk-` was searched as a bare substring, so ordinary prose was rewritten:
/// `task-force` became `ta[REDACTED]`. Diagnostics must not corrupt messages.
#[test]
fn prose_containing_sk_is_not_mangled() {
    let text = "task-force risk-based disk-usage";
    let out = redact_for_diagnostics(text);
    assert_eq!(
        out, text,
        "the diagnostics redactor mangled ordinary prose: {out}"
    );
}

/// A credential under a key the allowlist does not know is emitted verbatim.
#[test]
fn a_secret_under_a_cookie_key_is_scrubbed() {
    let value = json!({ "cookie": "sessionid=abc123def456" });
    let out = redact_value_serving(&value).to_string();
    assert!(
        !out.contains("abc123def456"),
        "a cookie value survived the serving redactor: {out}"
    );
}

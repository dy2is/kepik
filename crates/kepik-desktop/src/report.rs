//! The one issue draft the window asks the daemon for, after a session failed.
//!
//! The daemon owns the report: it reads the session journal through its own
//! guarded reader, builds the Markdown, redacts it and returns a prefilled
//! issue URL. This module never posts anything, never reads a journal, never
//! builds a URL and never holds a credential. It only decides what one settled
//! `report` reply means for the window, so the decision is testable without a
//! display, a daemon or a browser.
//!
//! Wire contract (frozen):
//!   method: "report", params: { "session_id": "<id>" }
//!   result: { "markdown": <string>, "issue_url": <string> }
//!   failure: an ordinary error frame with no URL anywhere.

use crate::tr;
use serde_json::{json, Value};

/// The frozen daemon method name.
pub(crate) const METHOD: &str = "report";

/// Longest daemon-built URL this window hands to the platform opener. The
/// daemon keeps its prefilled query well below this bound; the limit only
/// keeps a runaway reply from becoming a clickable page.
const URL_MAX: usize = 8192;

/// What one settled `report` response means for the window.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The only case that may open a page.
    Open(String),
    /// The daemon's message, or a local refusal. Never carries a URL.
    Failed(String),
}

/// Parameters for the one report request, or `None` when no session is
/// attached. An empty or blank id is never sent to the daemon.
pub(crate) fn params(session_id: &str) -> Option<Value> {
    (!session_id.trim().is_empty()).then(|| json!({"session_id": session_id}))
}

/// Decide what a settled reply means.
///
/// A failure frame, a missing result and an unusable URL all settle as
/// `Failed`: only a presentable daemon-built link may be opened, and an error
/// reply can never produce one.
pub(crate) fn settle(result: Result<Value, String>) -> Outcome {
    let value = match result {
        Ok(value) => value,
        Err(message) => return Outcome::Failed(message),
    };
    match value
        .get("issue_url")
        .and_then(Value::as_str)
        .and_then(usable)
    {
        Some(url) => Outcome::Open(url.to_owned()),
        None => Outcome::Failed(tr("The daemon returned no usable issue link.").into()),
    }
}

/// Only an absolute http(s) URL without whitespace or control bytes may be
/// opened as the issue page. The window never mislabels arbitrary daemon text
/// as a link, and never hands a local or script URL to the platform opener.
fn usable(url: &str) -> Option<&str> {
    let url = url.trim();
    (!url.is_empty()
        && url.len() <= URL_MAX
        && (url.starts_with("https://") || url.starts_with("http://"))
        && !url
            .chars()
            .any(|character| character.is_control() || character.is_whitespace()))
    .then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ISSUE: &str = "https://github.com/dy2is/kepik/issues/new?title=Crash&body=steps";

    #[test]
    fn the_request_carries_the_attached_session_and_never_an_empty_id() {
        assert_eq!(params(""), None);
        assert_eq!(params("   "), None);
        assert_eq!(
            params("20260101-000000-abcd"),
            Some(json!({"session_id":"20260101-000000-abcd"}))
        );
    }

    #[test]
    fn a_success_opens_exactly_the_daemon_built_url() {
        assert_eq!(
            settle(Ok(json!({"markdown":"# Crash\n\nsteps","issue_url":ISSUE}))),
            Outcome::Open(ISSUE.into())
        );
    }

    #[test]
    fn an_error_reply_surfaces_the_daemon_message_and_yields_no_url() {
        let outcome = settle(Err("report refused: no events".into()));
        assert_eq!(outcome, Outcome::Failed("report refused: no events".into()));
        assert!(
            matches!(outcome, Outcome::Failed(_)),
            "an error reply must never be openable"
        );
    }

    #[test]
    fn a_reply_without_a_usable_url_never_opens_a_page() {
        for value in [
            json!({"markdown":"# Crash"}),
            json!({"markdown":"# Crash","issue_url":""}),
            json!({"markdown":"# Crash","issue_url":"   "}),
            json!({"markdown":"# Crash","issue_url":7}),
            json!({"markdown":"# Crash","issue_url":"javascript:alert(1)"}),
            json!({"markdown":"# Crash","issue_url":"file:///etc/passwd"}),
            json!({"markdown":"# Crash","issue_url":"https://example.test/a b"}),
            json!({"markdown":"# Crash","issue_url":format!("https://example.test/{}","x".repeat(URL_MAX))}),
        ] {
            assert_eq!(
                settle(Ok(value.clone())),
                Outcome::Failed(tr("The daemon returned no usable issue link.").into()),
                "{value}"
            );
        }
    }
}

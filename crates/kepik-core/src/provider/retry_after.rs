//! Preserve provider backpressure for every streaming protocol.
//! Keep raw headers out of errors, journal entries and retry decisions.
use reqwest::header::{HeaderMap, DATE, RETRY_AFTER};
use std::fmt;
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryAfter {
    Wait(Duration),
    Invalid,
}

impl RetryAfter {
    pub(super) fn from_headers(headers: &HeaderMap) -> Option<Self> {
        let mut values = headers.get_all(RETRY_AFTER).iter();
        let first = values.next()?;
        let delay = first
            .to_str()
            .ok()
            .filter(|_| values.next().is_none())
            .and_then(|value| delay(value.trim(), headers));
        Some(delay.map_or(Self::Invalid, Self::Wait))
    }
}

fn delay(value: &str, headers: &HeaderMap) -> Option<Duration> {
    if value.bytes().all(|b| b.is_ascii_digit()) {
        return value.parse().ok().map(Duration::from_secs);
    }
    let deadline = httpdate::parse_http_date(value).ok()?;
    // Prefer the sender's clock for absolute dates. Starting the wait on
    // receipt is conservative even with transit and body processing time.
    let now = headers
        .get(DATE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| httpdate::parse_http_date(v).ok())
        .unwrap_or_else(SystemTime::now);
    Some(deadline.duration_since(now).unwrap_or_default())
}

impl fmt::Display for RetryAfter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wait(delay) => write!(
                f,
                "retry after {} s",
                delay
                    .as_secs()
                    .saturating_add(u64::from(delay.subsec_nanos() > 0))
            ),
            Self::Invalid => f.write_str("invalid Retry-After"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_is_a_single_unsigned_interval_or_http_date() {
        let mut headers = HeaderMap::new();
        assert_eq!(RetryAfter::from_headers(&headers), None);
        headers.insert(DATE, "Sun, 06 Nov 1994 08:49:37 GMT".parse().unwrap());
        for (raw, expected) in [
            ("Sun, 06 Nov 1994 08:49:44 GMT", Some(7)),
            ("Sun, 06 Nov 1994 08:49:36 GMT", Some(0)),
            ("0", Some(0)),
            ("0015", Some(15)),
            ("", None),
            ("+4", None),
            ("1, 2", None),
            ("18446744073709551616", None),
            ("1.5", None),
            ("private_marker", None),
        ] {
            headers.insert(RETRY_AFTER, raw.parse().unwrap());
            let hint = RetryAfter::from_headers(&headers).unwrap();
            assert_eq!(
                hint,
                expected
                    .map(|s| RetryAfter::Wait(Duration::from_secs(s)))
                    .unwrap_or(RetryAfter::Invalid),
                "{raw}"
            );
            assert!(!format!("{hint:?} {hint}").contains("private_marker"));
        }
        headers.insert(RETRY_AFTER, "2".parse().unwrap());
        headers.append(RETRY_AFTER, "2".parse().unwrap());
        assert_eq!(
            RetryAfter::from_headers(&headers),
            Some(RetryAfter::Invalid)
        );
    }
}

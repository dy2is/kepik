//! Public GitHub release metadata only. Never send project, session or account data.
use reqwest::{
    blocking::{Client, Response},
    redirect::Policy,
    StatusCode,
};
use semver::Version;
use serde::Deserialize;
use std::{
    cmp::Ordering,
    io::{self, Read},
    time::Duration,
};

mod package;
#[cfg(windows)]
mod signature;
pub use package::{acquire, can_in_app_update, trusted_build, validate_upgrade, Prepared};

const API: &str = "https://api.github.com/repos/dy2is/kepik/releases";
const REPO: &str = "https://github.com/dy2is/kepik";
const MAX_METADATA: u64 = 8 * 1024 * 1024;
const MAX_NAME_CHARS: usize = 120;
const MAX_NOTES_BYTES: usize = 8 * 1024;
const MAX_PUBLISHED_CHARS: usize = 32;

/// Release channel checked against GitHub Releases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseChannel {
    Stable,
    Preview,
    Nightly,
}

#[derive(Debug, Clone, Deserialize)]
struct Asset {
    name: String,
    size: u64,
    state: String,
    digest: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Record {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

/// Validated GitHub release metadata and downloadable asset manifest.
#[derive(Debug, Clone)]
pub struct Release {
    pub name: String,
    pub notes: String,
    pub published_at: String,
    channel: ReleaseChannel,
    tag: String,
    version: Version,
    preview_build: Option<u64>,
    assets: Vec<Asset>,
}

impl Release {
    pub fn channel(&self) -> ReleaseChannel {
        self.channel
    }

    pub fn tag(&self) -> String {
        self.tag.clone()
    }

    pub fn version(&self) -> &Version {
        &self.version
    }

    pub fn preview_build(&self) -> Option<u64> {
        self.preview_build
    }

    pub fn ordering(&self) -> Ordering {
        compare_version_to_current(self.channel, &self.version, self.preview_build)
    }

    pub fn is_newer(&self) -> bool {
        self.ordering().is_gt()
    }

    pub fn open(&self) -> io::Result<()> {
        webbrowser::open(&format!("{REPO}/releases/tag/{}", self.tag()))
    }

    fn cmp_release(&self, other: &Self) -> Ordering {
        self.version
            .cmp_precedence(&other.version)
            .then_with(|| self.preview_build.cmp(&other.preview_build))
    }
}

/// Keep signed channel comparisons on the package version. Manual Windows
/// previews carry a separate monotonically increasing build identifier.
pub const fn build_version() -> &'static str {
    env!("KEPIK_DISPLAY_VERSION")
}

pub fn version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("workspace version")
}

/// Preview build number compiled into this binary via `KEPIK_PREVIEW_BUILD`, if any.
pub fn current_preview_build() -> Option<u64> {
    option_env!("KEPIK_PREVIEW_BUILD")
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&n| n > 0)
}

pub fn is_nightly() -> bool {
    !version().pre.is_empty()
}

pub(crate) fn compare_version_to_current(
    channel: ReleaseChannel,
    target_version: &Version,
    target_preview_build: Option<u64>,
) -> Ordering {
    compare_versions(
        channel,
        target_version,
        target_preview_build,
        &version(),
        current_preview_build(),
    )
}

fn compare_versions(
    channel: ReleaseChannel,
    target_version: &Version,
    target_preview_build: Option<u64>,
    current_version: &Version,
    current_preview: Option<u64>,
) -> Ordering {
    let base = target_version.cmp_precedence(current_version);
    match channel {
        ReleaseChannel::Preview => base.then_with(|| target_preview_build.cmp(&current_preview)),
        ReleaseChannel::Stable | ReleaseChannel::Nightly => base,
    }
}

fn sanitize_line(raw: Option<&str>, max_chars: usize) -> String {
    let Some(raw) = raw else {
        return String::new();
    };
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    cleaned.trim().chars().take(max_chars).collect()
}

fn sanitize_notes(raw: Option<&str>, max_bytes: usize) -> String {
    let Some(raw) = raw else {
        return String::new();
    };
    let mut out = String::with_capacity(raw.len().min(max_bytes));
    for ch in raw.trim().chars() {
        if ch != '\n' && ch.is_control() {
            continue;
        }
        if out.len() + ch.len_utf8() > max_bytes {
            break;
        }
        out.push(ch);
    }
    out.trim().to_owned()
}

fn parse_preview_tag(tag: &str) -> Option<(Version, u64)> {
    let rest = tag.strip_prefix("preview-")?;
    let (ver_str, build_str) = rest.rsplit_once('.')?;
    let v = Version::parse(ver_str).ok()?;
    if !v.pre.is_empty() || !v.build.is_empty() {
        return None;
    }
    let build = build_str
        .parse::<u64>()
        .ok()
        .filter(|&n| n > 0 && n.to_string() == build_str)?;
    Some((v, build))
}

fn select(record: Record, channel: ReleaseChannel) -> Option<Release> {
    if record.draft {
        return None;
    }
    let (version, preview_build) = match channel {
        ReleaseChannel::Stable => {
            if record.prerelease {
                return None;
            }
            let v = Version::parse(record.tag_name.strip_prefix('v')?).ok()?;
            if !v.pre.is_empty() || !v.build.is_empty() {
                return None;
            }
            (v, None)
        }
        ReleaseChannel::Nightly => {
            if !record.prerelease {
                return None;
            }
            let v = Version::parse(record.tag_name.strip_prefix('v')?).ok()?;
            if !v.build.is_empty() {
                return None;
            }
            let parts: Vec<_> = v.pre.as_str().split('.').collect();
            if parts.len() != 3
                || parts[0] != "nightly"
                || parts[1].len() != 8
                || parts[2].parse::<u64>().is_err()
                || chrono::NaiveDate::parse_from_str(parts[1], "%Y%m%d").is_err()
            {
                return None;
            }
            (v, None)
        }
        ReleaseChannel::Preview => {
            let (v, build) = parse_preview_tag(&record.tag_name)?;
            (v, Some(build))
        }
    };
    Some(Release {
        name: sanitize_line(record.name.as_deref(), MAX_NAME_CHARS),
        notes: sanitize_notes(record.body.as_deref(), MAX_NOTES_BYTES),
        published_at: sanitize_line(record.published_at.as_deref(), MAX_PUBLISHED_CHARS),
        channel,
        tag: record.tag_name,
        version,
        preview_build,
        assets: record.assets,
    })
}

pub(crate) fn client(timeout: u64) -> io::Result<Client> {
    Client::builder()
        .user_agent(concat!("Kepik/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(timeout))
        .https_only(true)
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() < 5
                && attempt.url().scheme() == "https"
                && matches!(
                    attempt.url().host_str(),
                    Some(
                        "github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                    )
                )
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|err| io::Error::other(format!("Failed to initialize HTTP client: {err}")))
}

pub(crate) fn send_error(err: reqwest::Error) -> io::Error {
    if err.is_timeout() {
        io::Error::new(
            io::ErrorKind::TimedOut,
            format!("GitHub request timed out: {err}"),
        )
    } else if err.is_connect() {
        io::Error::new(
            io::ErrorKind::NotConnected,
            format!("Could not connect to GitHub (offline or network unreachable): {err}"),
        )
    } else {
        io::Error::other(format!("GitHub request failed: {err}"))
    }
}

pub(crate) fn status_error(status: StatusCode, rate_limited: bool, context: &str) -> io::Error {
    if rate_limited || status == StatusCode::TOO_MANY_REQUESTS {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{context}: GitHub API rate limit exceeded (HTTP {status}); try again later"),
        )
    } else if status == StatusCode::FORBIDDEN {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{context}: GitHub access forbidden or rate-limited (HTTP 403)"),
        )
    } else if status == StatusCode::NOT_FOUND {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("{context}: resource not found on GitHub (HTTP 404)"),
        )
    } else {
        io::Error::other(format!("{context}: unexpected HTTP {status}"))
    }
}

pub(crate) fn check_response(response: Response, context: &str) -> io::Result<Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let rate_limited = status == StatusCode::TOO_MANY_REQUESTS
        || (status == StatusCode::FORBIDDEN
            && response
                .headers()
                .get("x-ratelimit-remaining")
                .and_then(|v| v.to_str().ok())
                == Some("0"));
    Err(status_error(status, rate_limited, context))
}

fn json<T: serde::de::DeserializeOwned>(response: Response, context: &str) -> io::Result<T> {
    let response = check_response(response, context)?;
    let mut bytes = Vec::new();
    response.take(MAX_METADATA + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_METADATA {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{context}: GitHub release metadata exceeded 8 MiB limit"),
        ));
    }
    serde_json::from_slice(&bytes).map_err(|err| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{context}: invalid GitHub release JSON: {err}"),
        )
    })
}

/// Blocking, called on a dedicated worker. GitHub Latest excludes prereleases.
/// Nightly and Preview use separate listings. Never substitute one channel for another.
pub fn check_channel(channel: ReleaseChannel) -> io::Result<Option<Release>> {
    let client = client(12)?;
    let get = |url: String| {
        client
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .send()
            .map_err(send_error)
    };
    if channel == ReleaseChannel::Stable {
        let r = get(format!("{API}/latest"))?;
        if r.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let record: Record = json(r, "Checking stable release")?;
        return select(record, ReleaseChannel::Stable)
            .map(Some)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Latest GitHub release metadata did not match expected stable tag format",
                )
            });
    }
    for page in 1..=4 {
        let r = get(format!("{API}?per_page=50&page={page}"))?;
        let data: Vec<Record> = json(r, "Checking GitHub releases")?;
        let last = data.len() < 50;
        if let Some(release) = data
            .into_iter()
            .filter_map(|r| select(r, channel))
            .max_by(Release::cmp_release)
        {
            return Ok(Some(release));
        }
        if last {
            return Ok(None);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "Incomplete release listing: no matching release found in the latest 200 releases",
    ))
}

/// Compatibility wrapper for callers that only distinguish stable vs nightly.
pub fn check(nightly: bool) -> io::Result<Option<Release>> {
    check_channel(if nightly {
        ReleaseChannel::Nightly
    } else {
        ReleaseChannel::Stable
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "queries public GitHub releases"]
    fn public_channel_lookup() {
        for channel in [
            ReleaseChannel::Stable,
            ReleaseChannel::Preview,
            ReleaseChannel::Nightly,
        ] {
            let release = check_channel(channel).unwrap();
            println!(
                "channel={channel:?} {:?}",
                release.as_ref().map(Release::tag)
            );
            if let Some(release) = release {
                assert_eq!(release.channel(), channel);
            }
        }
    }

    fn record(tag: &str, pre: bool) -> Record {
        Record {
            tag_name: tag.into(),
            name: None,
            body: None,
            published_at: None,
            prerelease: pre,
            draft: false,
            assets: vec![],
        }
    }

    #[test]
    fn channels_do_not_mix_even_with_inconsistent_metadata() {
        let nightly = "v0.7.0-nightly.20261214.10";
        let preview = "preview-0.6.0.21";
        assert!(select(record(nightly, true), ReleaseChannel::Nightly).is_some());
        assert!(select(record("v0.7.0", false), ReleaseChannel::Stable).is_some());
        assert!(select(record(preview, true), ReleaseChannel::Preview).is_some());
        assert!(select(record(preview, false), ReleaseChannel::Preview).is_some());
        for (tag, pre, channel) in [
            (nightly, true, ReleaseChannel::Stable),
            (nightly, false, ReleaseChannel::Stable),
            (nightly, true, ReleaseChannel::Preview),
            ("v0.7.0", true, ReleaseChannel::Nightly),
            ("v0.7.0", false, ReleaseChannel::Nightly),
            ("v0.7.0", false, ReleaseChannel::Preview),
            ("v0.7.0-nightly.20260230.1", true, ReleaseChannel::Nightly),
            ("v0.7.0-beta.3", true, ReleaseChannel::Nightly),
            (preview, true, ReleaseChannel::Nightly),
            (preview, true, ReleaseChannel::Stable),
            (preview, false, ReleaseChannel::Stable),
            ("v0.7.0+build", false, ReleaseChannel::Stable),
            ("v0.7.0/other", false, ReleaseChannel::Stable),
            ("preview-0.6.0", true, ReleaseChannel::Preview),
            ("preview-0.6.0.0", true, ReleaseChannel::Preview),
            ("preview-0.6.0.01", true, ReleaseChannel::Preview),
            ("preview-0.6.21", true, ReleaseChannel::Preview),
            ("preview-0.6.0-rc1.21", true, ReleaseChannel::Preview),
            ("preview-0.6.0+meta.21", true, ReleaseChannel::Preview),
            ("preview-0.6.0.abc", true, ReleaseChannel::Preview),
            ("preview-0.6.0.-1", true, ReleaseChannel::Preview),
            ("preview-0.6.0.21 ", true, ReleaseChannel::Preview),
        ] {
            assert!(
                select(record(tag, pre), channel).is_none(),
                "{tag} on {channel:?}"
            );
        }
        for channel in [
            ReleaseChannel::Stable,
            ReleaseChannel::Preview,
            ReleaseChannel::Nightly,
        ] {
            let mut draft = record(
                match channel {
                    ReleaseChannel::Stable => "v1.0.0",
                    ReleaseChannel::Preview => "preview-1.0.0.1",
                    ReleaseChannel::Nightly => "v1.0.0-nightly.20261214.1",
                },
                channel != ReleaseChannel::Stable,
            );
            draft.draft = true;
            assert!(select(draft, channel).is_none());
        }
    }

    #[test]
    fn numeric_order_handles_double_digit_runs_and_final_release() {
        let night = |n| {
            select(
                record(&format!("v0.7.0-nightly.20261214.{n}"), true),
                ReleaseChannel::Nightly,
            )
            .unwrap()
            .version
        };
        assert!(night(10) > night(9));
        assert!(night(10) < Version::new(0, 7, 0));
    }

    #[test]
    fn preview_selection_ordering_and_tag_roundtrip() {
        let r20 = select(record("preview-0.6.0.20", true), ReleaseChannel::Preview).unwrap();
        let r21 = select(record("preview-0.6.0.21", true), ReleaseChannel::Preview).unwrap();
        let r_next = select(record("preview-0.6.1.1", true), ReleaseChannel::Preview).unwrap();

        assert_eq!(r21.tag(), "preview-0.6.0.21");
        assert_eq!(r21.version(), &Version::new(0, 6, 0));
        assert_eq!(r21.preview_build(), Some(21));
        assert_eq!(r21.channel(), ReleaseChannel::Preview);

        assert_eq!(r21.cmp_release(&r20), Ordering::Greater);
        assert_eq!(r_next.cmp_release(&r21), Ordering::Greater);

        let cur = Version::new(0, 6, 0);
        // Newer than preview build 20 and newer than local dev build (None).
        assert_eq!(
            compare_versions(
                ReleaseChannel::Preview,
                r21.version(),
                r21.preview_build(),
                &cur,
                Some(20)
            ),
            Ordering::Greater
        );
        assert_eq!(
            compare_versions(
                ReleaseChannel::Preview,
                r21.version(),
                r21.preview_build(),
                &cur,
                None
            ),
            Ordering::Greater
        );
        assert_eq!(
            compare_versions(
                ReleaseChannel::Preview,
                r21.version(),
                r21.preview_build(),
                &cur,
                Some(21)
            ),
            Ordering::Equal
        );
        assert_eq!(
            compare_versions(
                ReleaseChannel::Preview,
                r20.version(),
                r20.preview_build(),
                &cur,
                Some(21)
            ),
            Ordering::Less
        );
    }

    #[test]
    fn extracts_and_sanitizes_release_metadata() {
        let long_name = "é".repeat(150);
        let long_notes = format!("  Line 1\r\nLine 2\x07\x1b[0m\n{}  ", "a".repeat(9000));
        let raw = Record {
            tag_name: "preview-0.6.0.21".into(),
            name: Some(format!("  {long_name}\r\n\t ")),
            body: Some(long_notes),
            published_at: Some("  2026-12-18T21:40:00Z\r\nextra-long-padding-1234567890  ".into()),
            draft: false,
            prerelease: true,
            assets: vec![],
        };
        let release = select(raw, ReleaseChannel::Preview).unwrap();
        assert_eq!(release.name.chars().count(), MAX_NAME_CHARS);
        assert!(!release.name.chars().any(char::is_control));

        assert!(release.notes.starts_with("Line 1\nLine 2[0m\n"));
        assert!(!release.notes.contains('\r'));
        assert!(!release.notes.contains('\x07'));
        assert!(!release.notes.contains('\x1b'));
        assert!(release.notes.len() <= MAX_NOTES_BYTES);

        assert_eq!(release.published_at.chars().count(), MAX_PUBLISHED_CHARS);
        assert!(!release.published_at.chars().any(char::is_control));
    }

    #[test]
    fn status_errors_are_descriptive_and_distinct() {
        let rate_limited = status_error(StatusCode::FORBIDDEN, true, "Checking releases");
        assert_eq!(rate_limited.kind(), io::ErrorKind::PermissionDenied);
        assert!(rate_limited.to_string().contains("rate limit"));
        assert!(rate_limited.to_string().contains("403"));

        let forbidden = status_error(StatusCode::FORBIDDEN, false, "Checking releases");
        assert_eq!(forbidden.kind(), io::ErrorKind::PermissionDenied);
        assert!(forbidden.to_string().contains("403"));

        let not_found = status_error(StatusCode::NOT_FOUND, false, "Downloading asset");
        assert_eq!(not_found.kind(), io::ErrorKind::NotFound);
        assert!(not_found.to_string().contains("404"));

        let server_err = status_error(StatusCode::INTERNAL_SERVER_ERROR, false, "Checking");
        assert!(server_err.to_string().contains("500"));
    }
}

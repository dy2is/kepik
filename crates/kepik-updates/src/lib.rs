//! Public GitHub release metadata only. Never send project, session or account data.
use reqwest::{blocking::Client, redirect::Policy, StatusCode};
use semver::Version;
use serde::Deserialize;
use std::{
    io::{self, Read},
    time::Duration,
};

mod package;
#[cfg(windows)]
mod signature;
pub use package::{acquire, trusted_build, validate_upgrade, Prepared};

const API: &str = "https://api.github.com/repos/dy2is/kepik/releases";
const REPO: &str = "https://github.com/dy2is/kepik";
const MAX_METADATA: u64 = 8 * 1024 * 1024;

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
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}
#[derive(Debug, Clone)]
pub struct Release {
    version: Version,
    assets: Vec<Asset>,
}
impl Release {
    pub fn tag(&self) -> String {
        format!("v{}", self.version)
    }
    pub fn ordering(&self) -> std::cmp::Ordering {
        self.version.cmp_precedence(&version())
    }
    pub fn open(&self) -> io::Result<()> {
        webbrowser::open(&format!("{REPO}/releases/tag/{}", self.tag()))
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
pub fn is_nightly() -> bool {
    !version().pre.is_empty()
}

fn select(record: Record, nightly: bool) -> Option<Release> {
    if record.draft || record.prerelease != nightly {
        return None;
    }
    let v = Version::parse(record.tag_name.strip_prefix('v')?).ok()?;
    if !v.build.is_empty() {
        return None;
    }
    if nightly {
        let parts: Vec<_> = v.pre.as_str().split('.').collect();
        if parts.len() != 3
            || parts[0] != "nightly"
            || parts[1].len() != 8
            || parts[2].parse::<u64>().is_err()
            || chrono::NaiveDate::parse_from_str(parts[1], "%Y%m%d").is_err()
        {
            return None;
        }
    } else if !v.pre.is_empty() {
        return None;
    }
    Some(Release {
        version: v,
        assets: record.assets,
    })
}

fn client(timeout: u64) -> io::Result<Client> {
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
        .map_err(io::Error::other)
}

fn json<T: serde::de::DeserializeOwned>(response: reqwest::blocking::Response) -> io::Result<T> {
    if !response.status().is_success() {
        return Err(io::Error::other(response.status().to_string()));
    }
    let mut bytes = Vec::new();
    response.take(MAX_METADATA + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_METADATA {
        return Err(io::ErrorKind::InvalidData.into());
    }
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

/// Blocking, called on a dedicated worker. GitHub Latest excludes prereleases.
/// Nightly uses a separate listing. Never substitute one channel for another.
pub fn check(nightly: bool) -> io::Result<Option<Release>> {
    let client = client(12)?;
    let get = |url: String| {
        client
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .send()
            .map_err(io::Error::other)
    };
    if !nightly {
        let r = get(format!("{API}/latest"))?;
        if r.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        return select(json(r)?, false)
            .map(Some)
            .ok_or_else(|| io::ErrorKind::InvalidData.into());
    }
    for page in 1..=4 {
        let data: Vec<Record> = json(get(format!("{API}?per_page=50&page={page}"))?)?;
        let last = data.len() < 50;
        if let Some(release) = data
            .into_iter()
            .filter_map(|r| select(r, true))
            .max_by(|a, b| a.version.cmp_precedence(&b.version))
        {
            return Ok(Some(release));
        }
        if last {
            return Ok(None);
        }
    }
    Err(io::Error::other("Incomplete release listing"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "queries public GitHub releases"]
    fn public_channel_lookup() {
        for nightly in [false, true] {
            let release = check(nightly).unwrap();
            println!("nightly={nightly} {:?}", release.as_ref().map(Release::tag));
            if let Some(release) = release {
                assert_ne!(release.version.pre.is_empty(), nightly);
            }
        }
    }

    fn record(tag: &str, pre: bool) -> Record {
        Record {
            tag_name: tag.into(),
            prerelease: pre,
            draft: false,
            assets: vec![],
        }
    }
    #[test]
    fn channels_do_not_mix_even_with_inconsistent_metadata() {
        let nightly = "v0.7.0-nightly.20261214.10";
        assert!(select(record(nightly, true), true).is_some());
        assert!(select(record("v0.7.0", false), false).is_some());
        for (tag, pre, channel) in [
            (nightly, true, false),
            (nightly, false, false),
            ("v0.7.0", true, true),
            ("v0.7.0", false, true),
            ("v0.7.0-nightly.20260230.1", true, true),
            ("v0.7.0-beta.3", true, true),
            ("preview-0.7.0.1", true, true),
            ("preview-0.7.0.1", true, false),
            ("v0.7.0+build", false, false),
            ("v0.7.0/other", false, false),
        ] {
            assert!(select(record(tag, pre), channel).is_none(), "{tag}");
        }
        let mut draft = record("v1.0.0", false);
        draft.draft = true;
        assert!(select(draft, false).is_none());
    }
    #[test]
    fn numeric_order_handles_double_digit_runs_and_final_release() {
        let night = |n| {
            select(record(&format!("v0.7.0-nightly.20261214.{n}"), true), true)
                .unwrap()
                .version
        };
        assert!(night(10) > night(9));
        assert!(night(10) < Version::new(0, 7, 0));
    }
}

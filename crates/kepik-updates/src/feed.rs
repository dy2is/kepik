//! Discover public releases without using the REST quota shared by an IP.
//! Only a validated tag leaves this module. Asset URLs are built locally.
use super::{
    check_response, retry_delay, select, send_error, Record, Release, ReleaseChannel, REPO,
};
use reqwest::blocking::Client;
use serde::Deserialize;
use std::io::{self, Read};

const LIMIT: u64 = 1024 * 1024;

#[derive(Deserialize)]
enum Document {
    #[serde(rename = "feed")]
    Feed {
        id: String,
        #[serde(rename = "entry", default)]
        entries: Vec<Entry>,
    },
}

#[derive(Default, Deserialize)]
struct Entry {
    #[serde(rename = "link", default)]
    links: Vec<Link>,
    title: Option<String>,
    updated: Option<String>,
    content: Option<String>,
}

#[derive(Deserialize)]
struct Link {
    #[serde(rename = "@rel")]
    rel: String,
    #[serde(rename = "@href")]
    href: String,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid GitHub release feed")
}

// GitHub embeds escaped HTML, while the desktop renders Markdown. Preserve
// readable headings, lists and text without loading HTML or remote images.
fn notes(html: &str) -> String {
    let mut out = String::new();
    for part in html.split('<') {
        let text = if let Some((tag, text)) = part.split_once('>') {
            match tag {
                "li" => out.push_str("- "),
                "code" | "/code" => out.push('`'),
                "strong" | "/strong" => out.push_str("**"),
                "h3" => out.push_str("### "),
                "br" | "br/" => out.push('\n'),
                _ => {}
            }
            text
        } else {
            part
        };
        out.push_str(&quick_xml::escape::unescape(text).unwrap_or_else(|_| text.into()));
    }
    out
}

fn from_tag(tag: String, channel: ReleaseChannel, entry: Entry) -> Option<Release> {
    let mut release = select(
        Record {
            tag_name: tag,
            name: entry.title,
            body: entry.content.as_deref().map(notes),
            published_at: entry.updated,
            draft: false,
            prerelease: channel != ReleaseChannel::Stable,
            assets: Vec::new(),
        },
        channel,
    )?;
    release.from_feed = true;
    Some(release)
}

fn parse(input: impl Read, channel: ReleaseChannel) -> io::Result<Release> {
    // Atom does not distinguish stable releases from prereleases.
    if channel == ReleaseChannel::Stable {
        return Err(invalid());
    }
    let mut body = String::new();
    input.take(LIMIT + 1).read_to_string(&mut body)?;
    if body.len() as u64 > LIMIT || body.contains("<!DOCTYPE") {
        return Err(invalid());
    }
    let Document::Feed { id, entries } = quick_xml::de::from_str(&body).map_err(|_| invalid())?;
    if id != format!("tag:github.com,2008:{REPO}/releases") {
        return Err(invalid());
    }
    let prefix = format!("{REPO}/releases/tag/");
    entries
        .into_iter()
        .filter_map(|entry| {
            let mut links = entry.links.iter().filter(|link| link.rel == "alternate");
            let href = links.next()?.href.as_str();
            if links.next().is_some() {
                return None;
            }
            from_tag(href.strip_prefix(&prefix)?.to_owned(), channel, entry)
        })
        .max_by(Release::cmp_release)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Channel absent from recent GitHub releases",
            )
        })
}

fn stable_redirect(url: &str) -> io::Result<Release> {
    let tag = url
        .strip_prefix(&format!("{REPO}/releases/tag/"))
        .ok_or_else(invalid)?;
    from_tag(tag.to_owned(), ReleaseChannel::Stable, Entry::default()).ok_or_else(invalid)
}

pub(super) fn latest(http: &Client, channel: ReleaseChannel) -> io::Result<Release> {
    // The latest stable tag can fall outside Atom's recent entries.
    if channel == ReleaseChannel::Stable {
        let response = http
            .head(format!("{REPO}/releases/latest"))
            .send()
            .map_err(send_error)?;
        let response = check_response(response, "Checking latest stable release")?;
        return stable_redirect(response.url().as_str());
    }
    let response = http
        .get(format!("{REPO}/releases.atom"))
        .send()
        .map_err(send_error)?;
    parse(check_response(response, "Checking release feed")?, channel)
}

#[derive(Deserialize)]
pub(super) struct Index {
    schema: u32,
    generated_at: i64,
    releases: Vec<Record>,
}

pub(super) fn lookup(
    index: io::Result<Index>,
    channel: ReleaseChannel,
    now: i64,
    feed: impl FnOnce() -> io::Result<Release>,
) -> io::Result<Option<Release>> {
    let index = index.and_then(|data| {
        if data.schema != 1 || data.releases.len() > 3 || data.generated_at <= 0 {
            return Err(invalid());
        }
        let release = data
            .releases
            .into_iter()
            .filter_map(|record| select(record, channel))
            .max_by(Release::cmp_release);
        Ok((release, now.saturating_sub(data.generated_at) >= 86400))
    });
    match index {
        Ok((release, false)) => Ok(release),
        Ok((release, true)) => {
            // Keep the index manifest (and its exact sizes) for equal tags.
            match feed() {
                Ok(newer)
                    if release
                        .as_ref()
                        .is_none_or(|old| newer.cmp_release(old).is_gt()) =>
                {
                    Ok(Some(newer))
                }
                Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
                _ => Ok(release),
            }
        }
        Err(error) => feed().map(Some).map_err(|other| {
            if retry_delay(&error) > retry_delay(&other) {
                error
            } else {
                other
            }
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{compare_versions, rate_delay, status_error};
    use reqwest::{header::HeaderMap, StatusCode};
    use std::time::Duration;

    fn document(tags: &[&str]) -> String {
        let mut xml = format!(
            r#"<feed xmlns="http://www.w3.org/2005/Atom"><id>tag:github.com,2008:{REPO}/releases</id>"#
        );
        for tag in tags {
            xml.push_str(&format!(r#"<entry><link rel="alternate" href="{REPO}/releases/tag/{tag}"/><title>Kepik</title><content type="html">&lt;li&gt;What&amp;#39;s new&lt;/li&gt;</content></entry>"#));
        }
        xml + "</feed>"
    }

    #[test]
    fn feed_checks_arbitrary_versions_without_rest() {
        let xml = document(&[
            "preview-4.9.9.500",
            "v5.0.0",
            "preview-4.10.0.100",
            "preview-4.10.0.99",
            "v6.0.0-nightly.20280101.10",
            "v6.0.0-nightly.20280101.9",
            "v7.0.0",
        ]);
        for (channel, expected) in [
            (ReleaseChannel::Preview, "preview-4.10.0.100"),
            (ReleaseChannel::Nightly, "v6.0.0-nightly.20280101.10"),
        ] {
            let release = lookup(Err(invalid()), channel, 300, || {
                parse(xml.as_bytes(), channel)
            })
            .unwrap()
            .unwrap();
            assert!(release.from_feed);
            assert_eq!(release.tag(), expected);
            assert_eq!(release.notes, "- What's new");
            if channel == ReleaseChannel::Preview {
                for (build, order) in [
                    (99, std::cmp::Ordering::Greater),
                    (100, std::cmp::Ordering::Equal),
                    (101, std::cmp::Ordering::Less),
                ] {
                    assert_eq!(
                        compare_versions(
                            channel,
                            release.version(),
                            release.preview_build(),
                            &semver::Version::new(4, 10, 0),
                            Some(build)
                        ),
                        order
                    );
                }
            }
        }
        assert!(parse(xml.as_bytes(), ReleaseChannel::Stable).is_err());
    }

    #[test]
    fn stable_fallback_requires_the_official_latest_redirect_without_atom() {
        let url = format!("{REPO}/releases/tag/v5.0.0");
        let release = stable_redirect(&url).unwrap();
        assert_eq!(release.tag(), "v5.0.0");
        assert!(release.from_feed);
        for bad in [
            url.replace("dy2is", "other"),
            url.replace("v5.0.0", "preview-5.0.0.12"),
            format!("{url}-nightly.20270201.1"),
            format!("{url}/other"),
        ] {
            assert!(stable_redirect(&bad).is_err());
        }
    }

    #[test]
    fn reject_invalid_or_missing_channel_and_recover_with_feed() {
        let xml = document(&["preview-1.0.0.7"]);
        let parse_preview = |s: &str| parse(s.as_bytes(), ReleaseChannel::Preview);
        for bad in [
            document(&[]),
            document(&["v1.0.0", "preview-1.0.0.01", "preview-1.0.0.7/other"]),
            xml.replace(
                "href=\"https://github.com",
                "href=\"https://foreign.invalid",
            ),
            xml.replace("tag:github.com", "tag:foreign.invalid"),
            xml.replace("</feed>", ""),
            xml.replace("<link ", "<content><link ")
                .replace("/><title>", "/></content><title>"),
            format!("<!DOCTYPE feed>{xml}"),
            format!("{xml}{}", " ".repeat(LIMIT as usize)),
        ] {
            assert!(parse_preview(&bad).is_err());
        }
        let recovered = lookup(Err(invalid()), ReleaseChannel::Preview, 300, || {
            parse_preview(&xml)
        })
        .unwrap()
        .unwrap();
        assert_eq!(recovered.preview_build(), Some(7));
    }

    #[test]
    fn fresh_index_uses_one_request_and_stale_index_checks_for_missed_publications() {
        let data = || {
            serde_json::from_str::<Index>(
                r#"{"schema":1,"generated_at":100,"releases":[
          {"tag_name":"preview-8.0.0.99","draft":false,"prerelease":true,"assets":[]},
          {"tag_name":"v8.1.0","draft":false,"prerelease":false,"assets":[]},
          {"tag_name":"v9.0.0-nightly.20280102.10","draft":false,"prerelease":true,"assets":[]}
        ]}"#,
            )
            .unwrap()
        };
        for (channel, tag) in [
            (ReleaseChannel::Preview, "preview-8.0.0.99"),
            (ReleaseChannel::Stable, "v8.1.0"),
            (ReleaseChannel::Nightly, "v9.0.0-nightly.20280102.10"),
        ] {
            let release = lookup(Ok(data()), channel, 200, || {
                panic!("unnecessary feed request")
            })
            .unwrap()
            .unwrap();
            assert_eq!(release.tag(), tag);
            assert!(!release.from_feed);
        }
        let preview = ReleaseChannel::Preview;
        for (build, expected) in [(98, 99), (99, 99), (100, 100)] {
            let xml = document(&[&format!("preview-8.0.0.{build}")]);
            let found = lookup(Ok(data()), preview, 90000, || {
                parse(xml.as_bytes(), preview)
            })
            .unwrap()
            .unwrap();
            assert_eq!(found.preview_build(), Some(expected));
            assert_eq!(found.from_feed, build > 99);
        }
        let mut bad = data();
        bad.schema = 2;
        assert!(lookup(Ok(bad), preview, 200, || Err(invalid())).is_err());
    }

    #[test]
    fn quota_errors_keep_server_deadline_instead_of_reporting_latest() {
        let mut headers = HeaderMap::new();
        assert!(rate_delay(StatusCode::FORBIDDEN, &headers, 100).is_none());
        headers.insert("x-ratelimit-remaining", "0".parse().unwrap());
        headers.insert("x-ratelimit-reset", "3700".parse().unwrap());
        assert_eq!(
            rate_delay(StatusCode::FORBIDDEN, &headers, 100),
            Some(Duration::from_secs(3601))
        );
        headers.insert("retry-after", "4000".parse().unwrap());
        for status in [StatusCode::FORBIDDEN, StatusCode::TOO_MANY_REQUESTS] {
            let delay = rate_delay(status, &headers, 100);
            let stale = Index {
                schema: 1,
                generated_at: 100,
                releases: vec![],
            };
            for index in [Err(invalid()), Ok(stale)] {
                let err = lookup(index, ReleaseChannel::Preview, 90000, || {
                    Err(status_error(status, delay, "test"))
                })
                .unwrap_err();
                assert_eq!(retry_delay(&err), Some(Duration::from_secs(4000)));
            }
        }
    }

    #[test]
    #[ignore = "queries public GitHub Atom feed only"]
    fn public_preview_feed() {
        let release = latest(&crate::client(12).unwrap(), ReleaseChannel::Preview).unwrap();
        println!("{} notes={} bytes", release.tag(), release.notes.len());
        assert!(release.from_feed);
    }
}

use super::{
    check_response, send_error, valid_hex, validate_assets, Release, FILES, MAX_ASSET_SIZE, REPO,
};
use reqwest::{
    blocking::Client,
    header::{HeaderMap, CONTENT_LENGTH},
};
use std::{
    collections::HashMap,
    io::{self, Read},
};

const MAX_SUMS: u64 = 8 * 1024;

#[derive(Debug)]
pub(super) struct Entry {
    pub size: Option<u64>,
    pub digest: String,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

pub(super) fn resolve(
    release: &Release,
    fetch_sums: impl FnOnce(&str) -> io::Result<Vec<Entry>>,
) -> io::Result<Vec<Entry>> {
    // Missing or malformed API assets must never trigger the feed path.
    if !release.from_feed {
        return Ok(validate_assets(&release.assets)?
            .into_iter()
            .map(|(size, digest)| Entry {
                size: Some(size),
                digest,
            })
            .collect());
    }
    if !release.assets.is_empty() {
        return Err(invalid("Invalid feed release"));
    }
    fetch_sums(&release.tag)
}

pub(super) fn fetch(http: &Client, tag: &str) -> io::Result<Vec<Entry>> {
    let response = http
        .get(format!("{REPO}/releases/download/{tag}/SHA256SUMS"))
        .send()
        .map_err(send_error)?;
    parse(check_response(response, "Downloading SHA256SUMS")?)
}

fn parse(input: impl Read) -> io::Result<Vec<Entry>> {
    let mut body = String::new();
    input.take(MAX_SUMS + 1).read_to_string(&mut body)?;
    if body.len() as u64 > MAX_SUMS {
        return Err(invalid("SHA256SUMS exceeds 8 KiB"));
    }
    let mut sums = HashMap::new();
    for line in body.lines() {
        let (digest, name) = line
            .split_once("  ")
            .filter(|(hash, name)| {
                valid_hex(hash) && (FILES.contains(name) || *name == "Kepik-windows-x64.zip")
            })
            .ok_or_else(|| invalid("Invalid SHA256SUMS entry"))?;
        if sums.insert(name, digest).is_some() {
            return Err(invalid(format!("Duplicate SHA256SUMS entry for {name}")));
        }
    }
    FILES
        .iter()
        .map(|name| {
            let digest = sums
                .get(name)
                .ok_or_else(|| invalid(format!("SHA256SUMS is missing {name}")))?;
            Ok(Entry {
                size: None,
                digest: digest.to_ascii_lowercase(),
            })
        })
        .collect()
}

pub(super) fn content_length(headers: &HeaderMap, name: &str) -> io::Result<u64> {
    let mut lengths = headers.get_all(CONTENT_LENGTH).iter();
    lengths
        .next()
        .filter(|_| lengths.next().is_none())
        .and_then(|value| value.to_str().ok())
        .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse().ok())
        .filter(|n| (1..=MAX_ASSET_SIZE).contains(n))
        .ok_or_else(|| invalid(format!("Missing or invalid Content-Length for {name}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ReleaseChannel;

    fn sums() -> String {
        FILES
            .iter()
            .enumerate()
            .rev()
            .map(|(i, name)| format!("{:064X}  {name}\r\n", i + 10))
            .collect()
    }

    #[test]
    fn sums_are_complete_unique_and_ordered_by_filename() {
        let body = sums();
        let with_zip = format!("{body}{}  Kepik-windows-x64.zip\n", "a".repeat(64));
        for text in [&body, &with_zip] {
            let entries = parse(text.as_bytes()).unwrap();
            assert_eq!(entries.len(), FILES.len());
            for (i, entry) in entries.iter().enumerate() {
                assert_eq!(entry.digest, format!("{:064x}", i + 10));
                assert_eq!(entry.size, None);
            }
        }
        let line = body.lines().next().unwrap();
        for bad in [
            body.replace(&format!("{line}\r\n"), ""),
            format!("{body}{line}"),
            body.replacen('0', "g", 1),
            body.replacen('0', "", 1),
            body.replacen("  ", " ", 1),
            format!("{body}{}  ../kepik.exe", "a".repeat(64)),
            format!("{body}{}  extra.exe", "a".repeat(64)),
        ] {
            assert!(parse(bad.as_bytes()).is_err());
        }
        let oversized = "a".repeat(MAX_SUMS as usize + 1);
        assert!(parse(oversized.as_bytes())
            .unwrap_err()
            .to_string()
            .contains("8 KiB"));
    }

    #[test]
    fn only_feed_releases_can_fetch_sums() {
        let mut release = Release {
            name: String::new(),
            notes: String::new(),
            published_at: String::new(),
            channel: ReleaseChannel::Preview,
            tag: "preview-0.6.0.24".into(),
            version: semver::Version::new(0, 6, 0),
            preview_build: Some(24),
            assets: vec![],
            from_feed: false,
        };
        assert!(resolve(&release, |_| panic!("empty API manifest")).is_err());
        release.from_feed = true;
        assert!(resolve(&release, |tag| {
            assert_eq!(tag, "preview-0.6.0.24");
            parse(sums().as_bytes())
        })
        .is_ok());
        release
            .assets
            .push(super::super::tests::valid_asset(FILES[0], b"MZ"));
        assert!(resolve(&release, |_| panic!("mixed manifest")).is_err());
        release.from_feed = false;
        assert!(resolve(&release, |_| panic!("incomplete API manifest")).is_err());
    }

    #[test]
    fn feed_requires_one_bounded_content_length() {
        let mut headers = HeaderMap::new();
        assert!(content_length(&headers, FILES[0]).is_err());
        for value in ["0", "+1", "abc", "268435457", "18446744073709551616"] {
            headers.insert(CONTENT_LENGTH, value.parse().unwrap());
            assert!(content_length(&headers, FILES[0]).is_err());
        }
        for size in [1, MAX_ASSET_SIZE] {
            headers.insert(CONTENT_LENGTH, size.into());
            assert_eq!(content_length(&headers, FILES[0]).unwrap(), size);
        }
        headers.append(CONTENT_LENGTH, 2_u64.into());
        assert!(content_length(&headers, FILES[0]).is_err());
    }

    #[test]
    #[cfg(windows)]
    #[ignore = "downloads public Windows assets into a temporary directory, never starts setup"]
    fn public_preview_download() {
        let latest =
            crate::feed::latest(&crate::client(12).unwrap(), ReleaseChannel::Preview).unwrap();
        let mut last = 0.;
        let package = crate::acquire(&latest, |value| {
            assert!(value >= last && value <= 1.);
            last = value;
            Ok(())
        })
        .unwrap();
        assert_eq!(last, 1.);
        println!(
            "{} verified {} assets, setup {} bytes",
            latest.tag(),
            FILES.len(),
            package.setup_size
        );
    }

    #[test]
    #[ignore = "queries public GitHub release checksums only"]
    fn public_preview_checksums() {
        let http = crate::client(12).unwrap();
        let latest = crate::feed::latest(&http, ReleaseChannel::Preview).unwrap();
        let entries = fetch(&http, &latest.tag()).unwrap();
        println!(
            "{} verified {} checksum entries",
            latest.tag(),
            entries.len()
        );
        assert_eq!(entries.len(), FILES.len());
    }
}

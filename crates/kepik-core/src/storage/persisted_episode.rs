//! Read-side provenance for the deterministic episode rehearsal. Nothing here
//! modifies storage or lets a row supply its own scratch directory.

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

/// The rehearsal spill format is one compact UTF-8 JSON array, no final newline.
/// Preserve key order and field values in the accepted journal view. Callers
/// supply the covered rows in order, excluding episode rows themselves.
pub(crate) fn encode_span(rows: &[&Value]) -> serde_json::Result<String> {
    serde_json::to_string(rows)
}

pub(crate) fn is_episode(row: &Value) -> bool {
    row.get("kind").and_then(Value::as_str) == Some("episode")
}

pub(crate) struct Rejection {
    pub row: usize,
    pub reason: &'static str,
}

/// Verify against the exact accepted rows that will feed the projection.
/// The pager has a single high-water mark, so only a contiguous prefix of
/// non-overlapping verified ranges may advance it.
pub(crate) fn rejections(events_path: &Path, events: &[Value]) -> Vec<Rejection> {
    let mut candidates = events
        .iter()
        .enumerate()
        .filter(|(_, row)| is_episode(row))
        .peekable();
    if candidates.peek().is_none() {
        return Vec::new();
    }
    // Flat storage tolerates absent or out-of-order n values. A cutoff by n
    // would also hide an uncovered tail row with a duplicate/low n. Keep such
    // a snapshot inline rather than compact anything. Episode rows that will
    // be excluded from the spill do not participate in this density check.
    let dense = events.iter().enumerate().all(|(index, row)| {
        is_episode(row) || row.get("n").and_then(Value::as_u64) == Some(index as u64)
    });
    let mut cutoff = 0;
    let mut rejected = Vec::new();
    for (position, episode) in candidates {
        let result = if dense {
            verify(events_path, events, episode, position, cutoff)
        } else {
            Err("journal row positions are not dense")
        };
        match result {
            Ok(end) => cutoff = end,
            Err(reason) => rejected.push(Rejection {
                row: position,
                reason,
            }),
        }
    }
    rejected
}

fn verify(
    events_path: &Path,
    events: &[Value],
    episode: &Value,
    position: usize,
    cutoff: usize,
) -> Result<usize, &'static str> {
    let number = |key| {
        episode
            .get(key)
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
    };
    let (Some(start), Some(end)) = (number("start"), number("end")) else {
        return Err("invalid episode range");
    };
    if number("n") != Some(position) || start >= end || end > position {
        return Err("invalid episode range");
    }
    if start < cutoff {
        return Err("episode range overlaps verified coverage");
    }
    if start > cutoff {
        return Err("episode range leaves a gap in verified coverage");
    }
    if episode.get("deterministic").and_then(Value::as_bool) != Some(true)
        || episode
            .get("text")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
    {
        return Err("unrecognized deterministic episode");
    }
    let (key, digest) = source_address(episode).ok_or("invalid scratch address")?;
    let span: Vec<_> = events[start..end]
        .iter()
        .filter(|row| !is_episode(row))
        .collect();
    if span.is_empty() {
        return Err("episode range contains no source rows");
    }
    let expected = encode_span(&span).map_err(|_| "journal span cannot be encoded")?;
    let session = events_path
        .parent()
        .ok_or("scratch directory unavailable")?;
    let bytes = read_local_spill(session, key, expected.len())
        .ok_or("scratch source is unavailable or unsafe")?;
    if format!("{:x}", Sha256::digest(&bytes)) != digest {
        return Err("scratch source digest mismatch");
    }
    if bytes != expected.as_bytes() {
        return Err("scratch source does not match the journal span");
    }
    Ok(end)
}

fn source_address(episode: &Value) -> Option<(&str, &str)> {
    let key = episode.get("source")?.as_str()?;
    let digest = episode.get("source_sha256")?.as_str()?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    // The existing scratch API may reuse a file with a different tag. Its
    // short filename suffix is for lookup only, not proof of file integrity.
    let (tag, suffix) = key.strip_suffix(".txt")?.rsplit_once('-')?;
    if suffix != &digest[..24]
        || !(1..=100).contains(&tag.len())
        || !tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
    {
        return None;
    }
    Some((key, digest))
}

#[cfg(target_os = "linux")]
fn read_local_spill(session: &Path, key: &str, expected_len: usize) -> Option<Vec<u8>> {
    use crate::tools::capability::RootedDir;
    use std::{fs, io::Read, os::fd::AsRawFd, os::unix::fs::MetadataExt};

    // Walk from / using NOFOLLOW on every directory and the leaf. Opening
    // only the leaf with NOFOLLOW would still follow a replaced scratch or
    // session directory. The rooted reader also requires a regular file.
    let path = std::path::absolute(session).ok()?.join("scratch").join(key);
    let root = RootedDir::new("/".into()).ok()?;
    let relative = path.strip_prefix("/").ok()?.to_str()?;
    let file = root.resolve_parent(relative).ok()?.open_existing().ok()?;
    let fd_path = format!("/proc/self/fd/{}", file.as_raw_fd());
    let still_local = || {
        fs::read_link(&fd_path).ok().as_ref() == Some(&path)
            && file.metadata().is_ok_and(|meta| meta.nlink() == 1)
    };
    if !still_local() {
        return None;
    }
    // Never consume an arbitrarily large untrusted file. One extra byte
    // detects growth; accepted reads reach EOF and hash all returned bytes.
    let mut bytes = Vec::new();
    (&file)
        .take((expected_len as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= expected_len && still_local()).then_some(bytes)
}

#[cfg(not(target_os = "linux"))]
fn read_local_spill(_session: &Path, _key: &str, _expected_len: usize) -> Option<Vec<u8>> {
    // No qualified descriptor-based containment backend here.
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn persisted_episode_span_encoding_is_exact_ordered_compact_utf8() {
        let user = json!({"n":0, "kind":"user", "text":"Birch 🌳\n", "extra":{"z":2,"a":1}});
        let assistant = json!({"n":1, "ts":0.5, "kind":"assistant", "text":"Noted."});
        assert_eq!(
            encode_span(&[&user, &assistant]).unwrap(),
            r#"[{"n":0,"kind":"user","text":"Birch 🌳\n","extra":{"z":2,"a":1}},{"n":1,"ts":0.5,"kind":"assistant","text":"Noted."}]"#
        );
    }
}

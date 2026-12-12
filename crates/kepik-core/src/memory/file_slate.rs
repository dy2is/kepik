//! Session-local exact served-line cache. It is never durable authority and
//! performs no writes; current file metadata is consulted only to refuse stale
//! serves and label state.
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
};

const MAX_HELD_CHARS: usize = 2_000_000;
// Content-only accounting cannot bound empty lines or outline-only entries.
const MAX_ENTRIES: usize = 256;
const MAX_FILE_CHARS: usize = 400_000;
const HEAL_MAX_BYTES: u64 = 32 * 1024 * 1024;
type ParsedNumbered = (BTreeMap<usize, String>, usize, usize, Option<usize>);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Signature {
    size: u64,
    mtime_ns: u128,
}
#[derive(Debug, Clone)]
struct Entry {
    sig: Option<Signature>,
    lines: BTreeMap<usize, String>,
    total: Option<usize>,
    outline: String,
    touch: u64,
    redacted: bool,
    fhash: Option<String>,
    verified: bool,
}
impl Entry {
    fn new(sig: Option<Signature>) -> Self {
        Self {
            sig,
            lines: BTreeMap::new(),
            total: None,
            outline: String::new(),
            touch: 0,
            redacted: false,
            fhash: None,
            verified: false,
        }
    }
}
pub struct FileSlate {
    cwd: PathBuf,
    entries: HashMap<PathBuf, Entry>,
    clock: u64,
    pub heals: u64,
}
impl FileSlate {
    pub fn new(cwd: &Path) -> std::io::Result<Self> {
        Ok(Self {
            cwd: fs::canonicalize(cwd)?,
            entries: HashMap::new(),
            clock: 0,
            heals: 0,
        })
    }
    fn resolve(&self, path: &Path) -> Option<PathBuf> {
        if path.as_os_str().is_empty() {
            return None;
        }
        let joined = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.cwd.join(path)
        };
        joined.canonicalize().ok().or(Some(joined))
    }
    pub fn record_read(&mut self, path: &Path, result: &str, fhash: Option<&str>) {
        let Some(path) = self.resolve(path) else {
            return;
        };
        let Some(sig) = signature(&path) else { return };
        let Some((lines, lo, hi, total)) = parse_numbered(result) else {
            return;
        };
        if lines.is_empty() || hi < lo || hi.saturating_sub(lo).saturating_add(1) > 20_000 {
            return;
        }
        self.clock += 1;
        let old_outline = self
            .entries
            .get(&path)
            .map(|e| e.outline.clone())
            .unwrap_or_default();
        let entry = self
            .entries
            .entry(path)
            .or_insert_with(|| Entry::new(Some(sig)));
        if entry.sig != Some(sig) {
            *entry = Entry::new(Some(sig));
            entry.outline = old_outline;
        }
        for (line, text) in lines {
            entry.lines.insert(line, text);
        }
        entry.total = total.or(entry.total);
        entry.redacted |= has_redaction(result);
        if entry.redacted {
            entry.fhash = None
        } else if let Some(hash) = fhash {
            entry.fhash = Some(hash.into())
        } else if entry.total.is_some_and(|total| {
            entry.lines.len() == total && (1..=total).all(|line| entry.lines.contains_key(&line))
        }) {
            entry.fhash = Some(hash_lines(entry.lines.values()));
        }
        entry.touch = self.clock;
        self.evict();
    }
    pub fn record_content(&mut self, path: &Path, text: &str) {
        let Some(path) = self.resolve(path) else {
            return;
        };
        self.clock += 1;
        let sig = signature(&path);
        let outline = self
            .entries
            .get(&path)
            .map(|e| e.outline.clone())
            .unwrap_or_default();
        let mut entry = Entry::new(sig);
        entry.outline = outline;
        entry.touch = self.clock;
        if text.chars().count() <= MAX_FILE_CHARS {
            for (i, line) in text.lines().enumerate() {
                entry.lines.insert(i + 1, line.into());
            }
            entry.total = Some(entry.lines.len());
            entry.fhash = Some(hash_text(text));
            entry.redacted = has_redaction(text);
        }
        self.entries.insert(path, entry);
        self.evict();
    }
    pub fn invalidate(&mut self, path: &Path) {
        let Some(path) = self.resolve(path) else {
            return;
        };
        if let Some(entry) = self.entries.get_mut(&path) {
            entry.lines.clear();
            entry.sig = None;
            entry.fhash = None;
            entry.verified = false;
            entry.touch = self.clock;
        }
    }
    pub fn set_outline(&mut self, path: &Path, outline: &str) {
        let Some(path) = self.resolve(path) else {
            return;
        };
        self.clock += 1;
        let entry = self
            .entries
            .entry(path.clone())
            .or_insert_with(|| Entry::new(signature(&path)));
        entry.outline = outline.trim().chars().take(MAX_FILE_CHARS).collect();
        entry.touch = self.clock;
        self.evict();
    }
    pub fn covered_slice(&mut self, path: &Path, offset: i64, limit: i64) -> Option<String> {
        let path = self.resolve(path)?;
        let sig = signature(&path)?;
        let entry = self.entries.get_mut(&path)?;
        if entry.sig != Some(sig) && !heal(&path, entry, sig, &mut self.heals) {
            return None;
        }
        if entry.lines.is_empty() {
            return None;
        }
        let total = entry.total?;
        let lo = offset.max(1) as usize;
        let limit = limit.max(1) as usize;
        let mut hi = lo.saturating_add(limit - 1).min(total);
        if hi < lo {
            hi = lo
        }
        if !(lo..=hi).all(|line| entry.lines.contains_key(&line)) {
            return None;
        }
        let body = (lo..=hi)
            .map(|line| format!("{line:>5}\t{}", entry.lines[&line]))
            .collect::<Vec<_>>()
            .join("\n");
        Some(format!(
            "{}  ({total} lines, showing {lo}-{hi})\n{body}",
            path.display()
        ))
    }
    pub fn coverage(&self, path: &Path) -> String {
        let Some(path) = self.resolve(path) else {
            return String::new();
        };
        let Some(entry) = self.entries.get(&path) else {
            return String::new();
        };
        if entry.lines.is_empty() {
            return String::new();
        }
        let total = entry
            .total
            .unwrap_or_else(|| *entry.lines.keys().next_back().unwrap());
        let fresh = signature(&path) == entry.sig;
        let mark = if !fresh {
            " ⚠stale"
        } else if entry.verified {
            " ✓verified"
        } else {
            " ✓fresh"
        };
        let next = (1..=total).find(|line| !entry.lines.contains_key(line));
        format!(
            "coverage: held {} of {total} lines{mark}{}",
            ranges(entry),
            next.map(|line| format!(" · next unread: {line}"))
                .unwrap_or_default()
        )
    }
    pub fn state_block(&self) -> String {
        let mut items = self
            .entries
            .iter()
            .filter(|(_, e)| !e.lines.is_empty())
            .map(|(p, e)| (e.touch, p, e, signature(p) == e.sig))
            .collect::<Vec<_>>();
        items.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(right.1)));
        let stale = items.iter().filter(|item| !item.3).count();
        let mut lines = Vec::new();
        let mut used = 0;
        for (_, path, entry, fresh) in items.into_iter().take(8) {
            let rel = path.strip_prefix(&self.cwd).unwrap_or(path).display();
            let mut mark = if !fresh {
                " ⚠stale"
            } else if entry.verified {
                " ✓verified"
            } else {
                " ✓fresh"
            }
            .to_owned();
            if entry.redacted {
                mark.push_str(" ⚠redacted(not raw bytes)")
            }
            let total = entry.total.map(|n| format!(" of {n}")).unwrap_or_default();
            let line = format!(
                "{rel}: held {}{total} ({} lines){mark}",
                ranges(entry),
                entry.lines.len()
            );
            if used + line.chars().count() > 900 {
                break;
            }
            used += line.chars().count();
            lines.push(line);
        }
        if lines.is_empty() {
            return String::new();
        }
        let mut header =
            "held in slate (do NOT re-read these ranges — ask for other slices or edit directly)"
                .to_owned();
        if stale > 0 {
            header.push_str(&format!(
                "; {stale} file(s) changed on disk — re-read those before trusting"
            ));
        }
        format!("{header}:\n{}", lines.join("\n"))
    }
    pub fn held_paths(&self) -> Vec<String> {
        let mut paths = self
            .entries
            .iter()
            .filter(|(_, e)| !e.lines.is_empty())
            .map(|(p, _)| p.strip_prefix(&self.cwd).unwrap_or(p).display().to_string())
            .collect::<Vec<_>>();
        paths.sort();
        paths
    }
    fn evict(&mut self) {
        fn cost(entry: &Entry) -> usize {
            entry.outline.chars().count()
                + entry
                    .lines
                    .values()
                    .map(|line| line.chars().count().saturating_add(1))
                    .sum::<usize>()
        }
        let mut total = self.entries.values().map(cost).sum::<usize>();
        if total <= MAX_HELD_CHARS && self.entries.len() <= MAX_ENTRIES {
            return;
        }
        let mut order = self
            .entries
            .iter()
            .map(|(p, e)| (e.touch, p.clone()))
            .collect::<Vec<_>>();
        order.sort();
        for (_, path) in order {
            if total <= MAX_HELD_CHARS && self.entries.len() <= MAX_ENTRIES {
                break;
            }
            if let Some(entry) = self.entries.remove(&path) {
                total = total.saturating_sub(cost(&entry));
            }
        }
    }
}
fn signature(path: &Path) -> Option<Signature> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(Signature {
        size: meta.len(),
        mtime_ns: mtime,
    })
}
fn parse_numbered(text: &str) -> Option<ParsedNumbered> {
    let mut lines = BTreeMap::new();
    let mut total = None;
    for (i, raw) in text.split('\n').enumerate() {
        if i == 0 {
            if let Some(open) = raw.rfind("  (") {
                let tail = &raw[open + 3..];
                let parts = tail
                    .strip_suffix(')')?
                    .split_whitespace()
                    .collect::<Vec<_>>();
                if parts.len() == 4 && parts[1] == "lines," && parts[2] == "showing" {
                    total = parts[0].parse().ok();
                }
            }
            continue;
        }
        let Some((number, body)) = raw.split_once('\t') else {
            continue;
        };
        if let Ok(line) = number.trim().parse() {
            lines.insert(line, body.into());
        }
    }
    let lo = *lines.keys().next().unwrap_or(&usize::MAX);
    let hi = *lines.keys().next_back().unwrap_or(&0);
    Some((lines, lo, hi, total))
}
fn ranges(entry: &Entry) -> String {
    let mut output = Vec::<(usize, usize)>::new();
    for line in entry.lines.keys().copied() {
        match output.last_mut() {
            Some((_, end)) if line == *end + 1 => *end = line,
            _ => output.push((line, line)),
        }
    }
    let extra = output.len().saturating_sub(4);
    let mut text = output
        .iter()
        .take(4)
        .map(|(a, b)| {
            if a == b {
                a.to_string()
            } else {
                format!("{a}-{b}")
            }
        })
        .collect::<Vec<_>>()
        .join(",");
    if extra > 0 {
        text.push_str(&format!(",…+{extra}"));
    }
    text
}
fn has_redaction(text: &str) -> bool {
    text.contains("[redacted:secret-marked-by-user]")
        || text.contains("[redacted-by-kern]")
        || text.contains("[kern: served content was modified before delivery")
}
fn hash_lines<'a>(lines: impl Iterator<Item = &'a String>) -> String {
    format!(
        "{:x}",
        Sha256::digest(lines.cloned().collect::<Vec<_>>().join("\n").as_bytes())
    )
}
fn hash_text(text: &str) -> String {
    format!(
        "{:x}",
        Sha256::digest(text.lines().collect::<Vec<_>>().join("\n").as_bytes())
    )
}
fn heal(path: &Path, entry: &mut Entry, sig: Signature, heals: &mut u64) -> bool {
    let Some(old) = entry.sig else { return false };
    let Some(expected) = entry.fhash.as_ref() else {
        return false;
    };
    if sig.size != old.size || sig.size > HEAL_MAX_BYTES || entry.redacted {
        return false;
    }
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    if &hash_text(&text) != expected {
        return false;
    }
    entry.sig = Some(sig);
    entry.verified = true;
    *heals += 1;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    #[test]
    fn exact_subrange_stale_invalidation_and_state() {
        let root = tempdir().unwrap();
        let path = root.path().join("a.py");
        fs::write(&path, "a\nb\nc\n").unwrap();
        let mut slate = FileSlate::new(root.path()).unwrap();
        slate.record_read(
            Path::new("a.py"),
            &format!(
                "{}  (3 lines, showing 1-3)\n    1\ta\n    2\tb\n    3\tc",
                path.display()
            ),
            None,
        );
        assert!(slate
            .covered_slice(Path::new("a.py"), 2, 1)
            .unwrap()
            .ends_with("    2\tb"));
        assert!(slate.state_block().contains("a.py: held 1-3 of 3"));
        slate.invalidate(Path::new("a.py"));
        assert!(slate.covered_slice(Path::new("a.py"), 1, 1).is_none());
    }
    #[test]
    fn record_content_heals_mtime_only_change() {
        let root = tempdir().unwrap();
        let path = root.path().join("a");
        fs::write(&path, "a\nb\n").unwrap();
        let mut slate = FileSlate::new(root.path()).unwrap();
        slate.record_content(Path::new("a"), "a\nb\n");
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&path, perms).unwrap();
        assert!(slate.covered_slice(Path::new("a"), 1, 2).is_some());
    }
}

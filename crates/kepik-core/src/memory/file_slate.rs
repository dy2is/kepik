//! Session-local exact served-line cache. It is never durable authority and
//! performs no writes; current file metadata is consulted only to refuse stale
//! serves and label state.
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_HELD_CHARS: usize = 2_000_000;
// Content-only accounting cannot bound empty lines or outline-only entries.
const MAX_ENTRIES: usize = 256;
const MAX_FILE_CHARS: usize = 400_000;
const HEAL_MAX_BYTES: u64 = 32 * 1024 * 1024;
const VERIFY_HASH_MAX_BYTES: u64 = 1_048_576;
const RACY_MTIME_WINDOW_NS: u128 = 2_000_000_000;
const MAX_SLICES_PER_ENTRY: usize = 32;
type ParsedNumbered = (BTreeMap<usize, String>, usize, usize, Option<usize>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedSliceHit {
    pub receipt_n: u64,
    pub sha256_short: String,
    pub covered_start: usize,
    pub covered_end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HeldSlice {
    start_line: usize,
    end_line: usize,
    call_id: Option<String>,
    receipt_n: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Signature {
    size: u64,
    mtime_ns: u128,
}
#[derive(Debug, Clone)]
struct Entry {
    sig: Option<Signature>,
    lines: BTreeMap<usize, String>,
    slices: Vec<HeldSlice>,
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
            slices: Vec::new(),
            total: None,
            outline: String::new(),
            touch: 0,
            redacted: false,
            fhash: None,
            verified: false,
        }
    }

    fn clear_cached(&mut self) {
        self.lines.clear();
        self.slices.clear();
        self.sig = None;
        self.fhash = None;
        self.verified = false;
    }

    fn push_slice(&mut self, slice: HeldSlice) {
        self.slices.retain(|existing| existing != &slice);
        self.slices.push(slice);
        if self.slices.len() > MAX_SLICES_PER_ENTRY {
            let excess = self.slices.len() - MAX_SLICES_PER_ENTRY;
            self.slices.drain(0..excess);
            self.retain_covered_lines();
        }
    }

    fn retain_covered_lines(&mut self) {
        self.lines.retain(|line, _| {
            self.slices
                .iter()
                .any(|slice| *line >= slice.start_line && *line <= slice.end_line)
        });
    }
}
#[derive(Debug, Clone, Default)]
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
        entry.push_slice(HeldSlice {
            start_line: lo,
            end_line: hi,
            call_id: None,
            receipt_n: None,
        });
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
    pub fn record_read_with_receipt(
        &mut self,
        path: &Path,
        start_line: usize,
        end_line: usize,
        text: &str,
        call_id: &str,
        receipt_n: u64,
    ) {
        if start_line == 0
            || end_line < start_line
            || end_line.saturating_sub(start_line).saturating_add(1) > 20_000
        {
            return;
        }
        let Some(path) = self.resolve(path) else {
            return;
        };
        let Some(sig) = signature(&path) else { return };
        let (lines, parsed_total) = match parse_numbered(text) {
            Some((parsed, lo, hi, total))
                if !parsed.is_empty()
                    && hi >= lo
                    && hi.saturating_sub(lo).saturating_add(1) <= 20_000
                    && (total.is_some() || lo == start_line) =>
            {
                (parsed, total)
            }
            _ => {
                let mut raw = BTreeMap::new();
                for (offset, line) in text.lines().enumerate() {
                    let line_no = start_line.saturating_add(offset);
                    if line_no > end_line {
                        break;
                    }
                    raw.insert(line_no, line.to_owned());
                }
                (raw, None)
            }
        };
        let redacted = has_redaction(text);
        let disk_info = (!redacted && sig.size <= HEAL_MAX_BYTES)
            .then(|| {
                fs::read_to_string(&path)
                    .ok()
                    .map(|content| (hash_text(&content), content.lines().count()))
            })
            .flatten();
        let (disk_hash, disk_total) = match disk_info {
            Some((hash, count)) => (Some(hash), Some(count)),
            None => (None, None),
        };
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
        let content_changed = entry.sig != Some(sig)
            || (entry.fhash.is_some() && disk_hash.is_some() && entry.fhash != disk_hash);
        if content_changed {
            *entry = Entry::new(Some(sig));
            entry.outline = old_outline;
        }
        for (line, body) in lines {
            entry.lines.insert(line, body);
        }
        entry.total = parsed_total.or(entry.total).or(disk_total);
        entry.redacted |= redacted;
        if entry.redacted {
            entry.fhash = None;
        } else if let Some(hash) = disk_hash {
            entry.fhash = Some(hash);
        } else if entry.total.is_some_and(|total| {
            entry.lines.len() == total && (1..=total).all(|line| entry.lines.contains_key(&line))
        }) {
            entry.fhash = Some(hash_lines(entry.lines.values()));
        }
        entry.push_slice(HeldSlice {
            start_line,
            end_line,
            call_id: Some(call_id.to_owned()),
            receipt_n: Some(receipt_n),
        });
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
            if !entry.lines.is_empty() {
                entry.push_slice(HeldSlice {
                    start_line: 1,
                    end_line: entry.lines.len(),
                    call_id: None,
                    receipt_n: None,
                });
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
            entry.clear_cached();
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
    pub fn covered_slice_receipt(
        &mut self,
        path: &Path,
        start_line: usize,
        end_line: usize,
    ) -> Option<CachedSliceHit> {
        if start_line == 0 || end_line < start_line {
            return None;
        }
        let path = self.resolve(path)?;
        let Some(sig) = signature(&path) else {
            if let Some(entry) = self.entries.get_mut(&path) {
                entry.clear_cached();
            }
            return None;
        };
        let entry = self.entries.get_mut(&path)?;
        if entry.sig != Some(sig) {
            if !heal(&path, entry, sig, &mut self.heals) {
                entry.clear_cached();
                return None;
            }
        } else if !entry.redacted && should_verify_hash(sig) {
            if let Some(expected) = entry.fhash.as_deref() {
                match fs::read_to_string(&path) {
                    Ok(content) if hash_text(&content) == expected => {}
                    _ => {
                        entry.clear_cached();
                        return None;
                    }
                }
            }
        }
        let effective_end = match entry.total {
            Some(total) => {
                if total == 0 || start_line > total {
                    return None;
                }
                end_line.min(total)
            }
            None => end_line,
        };
        let sha256_short = entry
            .fhash
            .as_deref()
            .filter(|hash| !hash.is_empty())
            .map(|hash| hash.chars().take(12).collect::<String>())
            .unwrap_or_else(|| "verified".to_owned());
        if let Some(hit) = entry.slices.iter().rev().find_map(|slice| {
            let receipt_n = slice.receipt_n?;
            (slice.start_line <= start_line && slice.end_line >= effective_end).then(|| {
                CachedSliceHit {
                    receipt_n,
                    sha256_short: sha256_short.clone(),
                    covered_start: slice.start_line,
                    covered_end: slice.end_line,
                }
            })
        }) {
            return Some(hit);
        }
        let mut receipt_slices: Vec<(usize, usize, u64)> = entry
            .slices
            .iter()
            .filter_map(|slice| Some((slice.start_line, slice.end_line, slice.receipt_n?)))
            .collect();
        if receipt_slices.len() < 2 {
            return None;
        }
        receipt_slices.sort_by_key(|&(start, end, _)| (start, end));
        let mut merged: Vec<(usize, usize, u64)> = Vec::new();
        for (start, end, receipt_n) in receipt_slices {
            match merged.last_mut() {
                Some((_, cur_end, cur_receipt)) if start <= cur_end.saturating_add(1) => {
                    if end > *cur_end {
                        *cur_end = end;
                    }
                    if receipt_n > *cur_receipt {
                        *cur_receipt = receipt_n;
                    }
                }
                _ => merged.push((start, end, receipt_n)),
            }
        }
        merged
            .into_iter()
            .find(|&(covered_start, covered_end, _)| {
                covered_start <= start_line && covered_end >= effective_end
            })
            .map(|(covered_start, covered_end, receipt_n)| CachedSliceHit {
                receipt_n,
                sha256_short,
                covered_start,
                covered_end,
            })
    }
    pub fn evict_call_ids(&mut self, evicted: &BTreeSet<String>) -> usize {
        if evicted.is_empty() {
            return 0;
        }
        let mut removed_slices = 0_usize;
        let mut empty_paths = Vec::new();
        for (path, entry) in &mut self.entries {
            let before = entry.slices.len();
            entry.slices.retain(|slice| {
                slice
                    .call_id
                    .as_deref()
                    .is_none_or(|id| !evicted.contains(id))
            });
            let removed = before - entry.slices.len();
            if removed == 0 {
                continue;
            }
            removed_slices += removed;
            if entry.slices.is_empty() {
                empty_paths.push(path.clone());
            } else {
                entry.retain_covered_lines();
            }
        }
        for path in empty_paths {
            self.entries.remove(&path);
        }
        removed_slices
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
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
    /// A summary line combines all ranges for one path. Do not send that
    /// line if assembly removed any of its sources on this request.
    pub(crate) fn affected_paths(&self, evicted: &BTreeSet<String>) -> BTreeSet<String> {
        if evicted.is_empty() {
            return BTreeSet::new();
        }
        self.entries
            .iter()
            .filter(|(_, entry)| {
                entry.slices.iter().any(|slice| {
                    slice
                        .call_id
                        .as_ref()
                        .is_some_and(|id| evicted.contains(id))
                })
            })
            .map(|(p, _)| p.strip_prefix(&self.cwd).unwrap_or(p).display().to_string())
            .collect()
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
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(Signature {
        size: meta.len(),
        mtime_ns: mtime,
    })
}
fn should_verify_hash(sig: Signature) -> bool {
    if sig.size <= VERIFY_HASH_MAX_BYTES {
        return true;
    }
    if sig.size > HEAL_MAX_BYTES {
        return false;
    }
    let now_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    now_ns.abs_diff(sig.mtime_ns) <= RACY_MTIME_WINDOW_NS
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
    crate::storage::redaction::contains_redaction_marker(text)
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
    #[test]
    fn record_read_with_receipt_hits_subrange_and_misses_after_disk_change() {
        let root = tempdir().unwrap();
        let path = root.path().join("sample.rs");
        let disk_text = "line1\nline2\nline3\nline4\nline5\n";
        fs::write(&path, disk_text).unwrap();
        let mut slate = FileSlate::new(root.path()).unwrap();
        assert!(slate.is_empty());

        let numbered = format!(
            "{}  (5 lines, showing 1-5)\n    1\tline1\n    2\tline2\n    3\tline3\n    4\tline4\n    5\tline5",
            path.display()
        );
        slate.record_read_with_receipt(Path::new("sample.rs"), 1, 5, &numbered, "call-1", 42);
        assert!(!slate.is_empty());

        let expected_short: String = hash_text(disk_text).chars().take(12).collect();
        let hit = slate
            .covered_slice_receipt(Path::new("sample.rs"), 2, 4)
            .expect("subrange inside recorded receipt must hit");
        assert_eq!(
            hit,
            CachedSliceHit {
                receipt_n: 42,
                sha256_short: expected_short,
                covered_start: 1,
                covered_end: 5,
            }
        );
        // Requesting past EOF clamps to known file total and still hits.
        let clamped_hit = slate
            .covered_slice_receipt(Path::new("sample.rs"), 1, 200)
            .expect("request clamped to file total must hit");
        assert_eq!(clamped_hit.receipt_n, 42);
        // Out-of-bounds start still misses.
        assert!(slate
            .covered_slice_receipt(Path::new("sample.rs"), 6, 10)
            .is_none());

        // Same-size disk edit (even within the same mtime tick) invalidates and misses.
        fs::write(&path, "LINE1\nline2\nline3\nline4\nline5\n").unwrap();
        assert!(slate
            .covered_slice_receipt(Path::new("sample.rs"), 2, 4)
            .is_none());
        assert!(slate.covered_slice(Path::new("sample.rs"), 2, 2).is_none());

        // Re-record a partial slice (1..=2) and verify size-changing edit misses too.
        let partial = format!(
            "{}  (5 lines, showing 1-2)\n    1\tLINE1\n    2\tline2",
            path.display()
        );
        slate.record_read_with_receipt(Path::new("sample.rs"), 1, 2, &partial, "call-2", 99);
        assert!(slate
            .covered_slice_receipt(Path::new("sample.rs"), 1, 2)
            .is_some());
        assert!(slate
            .covered_slice_receipt(Path::new("sample.rs"), 1, 5)
            .is_none());
        fs::write(&path, "LINE1\nline2\nline3\nline4\nline5\nline6\n").unwrap();
        assert!(slate
            .covered_slice_receipt(Path::new("sample.rs"), 1, 2)
            .is_none());
    }
    #[test]
    fn dropping_the_oldest_receipt_removes_only_its_exclusive_lines() {
        let mut entry = Entry::new(None);
        for start in 1..=MAX_SLICES_PER_ENTRY + 1 {
            entry.lines.insert(start, format!("line {start}"));
            entry.lines.insert(start + 1, format!("line {}", start + 1));
            entry.push_slice(HeldSlice {
                start_line: start,
                end_line: start + 1,
                call_id: Some(format!("read-{start}")),
                receipt_n: Some(start as u64),
            });
        }
        assert_eq!(entry.slices.len(), MAX_SLICES_PER_ENTRY);
        assert!(!entry.lines.contains_key(&1));
        assert_eq!(entry.lines[&2], "line 2");
        assert_eq!(entry.lines.len(), MAX_SLICES_PER_ENTRY + 1);
    }

    #[test]
    fn evict_call_ids_removes_evicted_ranges_and_preserves_surviving_ranges() {
        let root = tempdir().unwrap();
        let path_a = root.path().join("a.rs");
        let path_b = root.path().join("b.rs");
        fs::write(&path_a, "l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nl10\n").unwrap();
        fs::write(&path_b, "x1\nx2\nx3\n").unwrap();

        let mut slate = FileSlate::new(root.path()).unwrap();
        let a_head = format!(
            "{}  (10 lines, showing 1-4)\n    1\tl1\n    2\tl2\n    3\tl3\n    4\tl4",
            path_a.display()
        );
        let a_tail = format!(
            "{}  (10 lines, showing 6-9)\n    6\tl6\n    7\tl7\n    8\tl8\n    9\tl9",
            path_a.display()
        );
        let b_all = format!(
            "{}  (3 lines, showing 1-3)\n    1\tx1\n    2\tx2\n    3\tx3",
            path_b.display()
        );
        slate.record_read_with_receipt(Path::new("a.rs"), 1, 4, &a_head, "c1", 10);
        slate.record_read_with_receipt(Path::new("a.rs"), 6, 9, &a_tail, "c2", 20);
        slate.record_read_with_receipt(Path::new("b.rs"), 1, 3, &b_all, "c3", 30);

        let evicted = BTreeSet::from(["c1".to_owned(), "c3".to_owned()]);
        assert_eq!(slate.evict_call_ids(&evicted), 2);
        assert!(!slate.is_empty());

        // Evicted slice in a.rs is gone; surviving slice in a.rs stays intact.
        assert!(slate
            .covered_slice_receipt(Path::new("a.rs"), 1, 4)
            .is_none());
        let surviving = slate
            .covered_slice_receipt(Path::new("a.rs"), 7, 8)
            .expect("surviving slice in a.rs must remain cached");
        assert_eq!(surviving.receipt_n, 20);
        assert_eq!(surviving.covered_start, 6);
        assert_eq!(surviving.covered_end, 9);

        // b.rs had all slices evicted so its entry is dropped completely.
        assert!(slate
            .covered_slice_receipt(Path::new("b.rs"), 1, 3)
            .is_none());
        let block = slate.state_block();
        assert!(block.contains("a.rs: held 6-9 of 10"), "{block}");
        assert!(!block.contains("1-4"), "{block}");
        assert!(!block.contains("b.rs"), "{block}");

        // Evicting the last surviving slice empties the slate completely.
        assert_eq!(slate.evict_call_ids(&BTreeSet::from(["c2".to_owned()])), 1);
        assert!(slate.is_empty());
        assert!(slate.state_block().is_empty());
    }
}

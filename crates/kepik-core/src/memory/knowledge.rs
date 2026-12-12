//! Session-local deterministic knowledge coverage index. This narrow slice
//! tracks verified file-read ranges and renders bounded state; it is not durable
//! truth and is not connected to tool interception.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KnowledgeEntry {
    pub content_hash: String,
    pub source_kind: String,
    pub source_path: String,
    pub coverage: String,
    pub file_sig: Option<(u64, u128)>,
    pub event_n: i64,
    pub acquired_turn: i64,
    pub current_turn_at_record: bool,
    pub size_bytes: usize,
    pub stale: bool,
    pub range_lo: i64,
    pub range_hi: i64,
    pub total_lines: i64,
    pub is_full: bool,
    pub range_verified: bool,
    pub redacted: bool,
    pub pointer: Option<String>,
    pub tags: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OverlapResult {
    pub entry: Option<KnowledgeEntry>,
    pub status: String,
    pub covered_lo: i64,
    pub covered_hi: i64,
    pub missing_ranges: Vec<(i64, i64)>,
    pub hint: Option<String>,
}
impl OverlapResult {
    fn status(status: &str) -> Self {
        Self {
            entry: None,
            status: status.into(),
            covered_lo: 0,
            covered_hi: 0,
            missing_ranges: Vec::new(),
            hint: None,
        }
    }
}
pub struct KnowledgeLedger {
    cwd: PathBuf,
    entries: Vec<KnowledgeEntry>,
    by_source: HashMap<String, Vec<usize>>,
    by_hash: HashMap<String, Vec<usize>>,
    scratch_map: HashMap<String, String>,
    current_turn: i64,
    pub event_n_coercions: u64,
    pub heals: u64,
}
#[derive(Debug, Clone)]
pub struct ReadRecordOptions {
    pub offset: i64,
    pub limit: i64,
    pub full: bool,
    pub file_sig: Option<(u64, u128)>,
    pub event_n: serde_json::Value,
    pub turn: Option<i64>,
}
impl Default for ReadRecordOptions {
    fn default() -> Self {
        Self {
            offset: 1,
            limit: 2000,
            full: false,
            file_sig: None,
            event_n: serde_json::Value::from(0),
            turn: None,
        }
    }
}
impl KnowledgeLedger {
    pub fn new(cwd: &Path) -> std::io::Result<Self> {
        Ok(Self {
            cwd: cwd.canonicalize()?,
            entries: Vec::new(),
            by_source: HashMap::new(),
            by_hash: HashMap::new(),
            scratch_map: HashMap::new(),
            current_turn: 0,
            event_n_coercions: 0,
            heals: 0,
        })
    }
    fn relative(&self, path: &str) -> String {
        if path.is_empty() {
            return String::new();
        }
        let raw = Path::new(path);
        let joined = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            self.cwd.join(raw)
        };
        let canonical = joined.canonicalize().unwrap_or(joined);
        canonical
            .strip_prefix(&self.cwd)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| canonical.to_string_lossy().replace('\\', "/"))
    }
    pub fn record_file_read(
        &mut self,
        path: &str,
        result: &str,
        options: ReadRecordOptions,
    ) -> KnowledgeEntry {
        let ReadRecordOptions {
            offset,
            limit,
            full,
            file_sig,
            event_n,
            turn,
        } = options;
        let source_path = self.relative(path);
        let file_sig = file_sig.or_else(|| knowledge_signature(&self.cwd.join(&source_path)));
        let (normalized, mut lo, mut hi, mut total, header) = normalize_content(result);
        let non_slice = !header && is_non_slice(result);
        let mut verified = header && total > 0 && hi >= lo && lo >= 1;
        let mut coverage;
        if non_slice {
            lo = 0;
            hi = 0;
            total = 0;
            verified = false;
            coverage = "non-slice result (directory/media/binary notice — no line range)".into();
        } else if full {
            let count = normalized.lines().count() as i64;
            lo = 1;
            hi = if verified { total } else { count.max(hi) };
            total = if verified { total } else { count };
            verified = true;
            coverage = format!("lines {lo}-{hi} (full)");
        } else if verified {
            coverage = format!("lines {lo}-{hi}");
        } else {
            lo = lo.max(offset.max(1));
            hi = if hi > 0 {
                hi
            } else {
                lo.saturating_add(limit.max(1).saturating_sub(1))
            };
            coverage = format!("lines {lo}-{hi} (unverified)");
        }
        let is_full = full || (verified && total > 0 && lo <= 1 && hi >= total);
        if is_full && !non_slice && !coverage.contains("(full)") {
            coverage.push_str(" (full)");
        }
        let redacted = has_redaction(result);
        if redacted {
            coverage.push_str(" (redacted — not the file's raw bytes)");
        }
        let acquired_turn = turn.unwrap_or(self.current_turn);
        let entry = KnowledgeEntry {
            content_hash: hash(&normalized),
            source_kind: "file_read".into(),
            source_path: source_path.clone(),
            coverage,
            file_sig,
            event_n: self.coerce_event_n(&event_n),
            acquired_turn,
            current_turn_at_record: acquired_turn == self.current_turn,
            size_bytes: normalized.len(),
            stale: false,
            range_lo: lo,
            range_hi: hi,
            total_lines: total,
            is_full,
            range_verified: verified,
            redacted,
            pointer: None,
            tags: Vec::new(),
        };
        self.add_entry(entry.clone());
        entry
    }

    fn coerce_event_n(&mut self, event_n: &serde_json::Value) -> i64 {
        if let Some(value) = event_n.as_i64() {
            return value;
        }
        if let Some(value) = event_n.as_f64() {
            return value as i64;
        }
        self.event_n_coercions += 1;
        if let Some(text) = event_n.as_str() {
            let text = text.trim();
            if let Ok(number) = text.parse::<i64>() {
                return number;
            }
            let digits = text
                .chars()
                .skip_while(|ch| !ch.is_ascii_digit())
                .take_while(|ch| ch.is_ascii_digit())
                .collect::<String>();
            return digits.parse().unwrap_or(0);
        }
        0
    }
    fn add_entry(&mut self, entry: KnowledgeEntry) {
        let index = self.entries.len();
        self.by_hash
            .entry(entry.content_hash.clone())
            .or_default()
            .push(index);
        self.by_source
            .entry(entry.source_path.clone())
            .or_default()
            .push(index);
        self.entries.push(entry);
        self.compact(256, 5_000_000);
    }

    pub fn set_current_turn(&mut self, turn: i64) {
        if self.current_turn == turn {
            return;
        }
        self.current_turn = turn;
        for entry in &mut self.entries {
            entry.current_turn_at_record = entry.acquired_turn == turn && turn >= 0;
        }
    }

    pub fn record_outline(
        &mut self,
        path: &str,
        text: &str,
        file_sig: Option<(u64, u128)>,
        event_n: i64,
        turn: Option<i64>,
    ) -> KnowledgeEntry {
        let source_path = self.relative(path);
        let file_sig = file_sig.or_else(|| knowledge_signature(&self.cwd.join(&source_path)));
        let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let acquired_turn = turn.unwrap_or(self.current_turn);
        let entry = KnowledgeEntry {
            content_hash: hash(&normalized),
            source_kind: "outline".into(),
            source_path,
            coverage: "outline".into(),
            file_sig,
            event_n: self.coerce_event_n(&serde_json::Value::from(event_n)),
            acquired_turn,
            current_turn_at_record: acquired_turn == self.current_turn,
            size_bytes: text.len(),
            stale: false,
            range_lo: 0,
            range_hi: 0,
            total_lines: 0,
            is_full: false,
            range_verified: false,
            redacted: false,
            pointer: None,
            tags: Vec::new(),
        };
        self.add_entry(entry.clone());
        entry
    }

    pub fn record_map_result(
        &mut self,
        action: &str,
        target: &str,
        text: &str,
        event_n: i64,
        turn: Option<i64>,
    ) -> KnowledgeEntry {
        if action == "outline" {
            return self.record_outline(target, text, None, event_n, turn);
        }
        let source_path = if target.is_empty() {
            format!("map:{action}")
        } else {
            format!("map:{action}:{target}")
        };
        let acquired_turn = turn.unwrap_or(self.current_turn);
        let entry = KnowledgeEntry {
            content_hash: hash(text.trim()),
            source_kind: "map".into(),
            source_path,
            coverage: format!("{action} {target}").trim().into(),
            file_sig: None,
            event_n: self.coerce_event_n(&serde_json::Value::from(event_n)),
            acquired_turn,
            current_turn_at_record: acquired_turn == self.current_turn,
            size_bytes: text.len(),
            stale: false,
            range_lo: 0,
            range_hi: 0,
            total_lines: 0,
            is_full: false,
            range_verified: false,
            redacted: false,
            pointer: None,
            tags: Vec::new(),
        };
        self.add_entry(entry.clone());
        entry
    }

    pub fn record_memory_result(
        &mut self,
        pattern: &str,
        text: &str,
        event_n: i64,
        turn: Option<i64>,
    ) -> KnowledgeEntry {
        let acquired_turn = turn.unwrap_or(self.current_turn);
        let lines = text.lines().filter(|line| !line.trim().is_empty()).count();
        let coverage = format!("{lines} result{}", if lines == 1 { "" } else { "s" });
        let entry = KnowledgeEntry {
            content_hash: hash(text.trim()),
            source_kind: "memory".into(),
            source_path: format!("memory:{pattern}"),
            coverage,
            file_sig: None,
            event_n: self.coerce_event_n(&serde_json::Value::from(event_n)),
            acquired_turn,
            current_turn_at_record: acquired_turn == self.current_turn,
            size_bytes: text.len(),
            stale: false,
            range_lo: 0,
            range_hi: 0,
            total_lines: 0,
            is_full: false,
            range_verified: false,
            redacted: has_redaction(text),
            pointer: None,
            tags: Vec::new(),
        };
        self.add_entry(entry.clone());
        entry
    }

    pub fn record_readonly_exec(
        &mut self,
        command: &str,
        output: &str,
        targets: &[String],
        event_n: i64,
        turn: Option<i64>,
    ) -> Option<KnowledgeEntry> {
        if output.len() > 200_000 {
            return None;
        }
        let command = command.split_whitespace().collect::<Vec<_>>().join(" ");
        let _ = targets;
        let acquired_turn = turn.unwrap_or(self.current_turn);
        let entry = KnowledgeEntry {
            content_hash: hash(output),
            source_kind: "exec_readonly".into(),
            source_path: format!("cmd:{command}"),
            coverage: format!("cmd:{}", command.chars().take(40).collect::<String>()),
            file_sig: None,
            event_n: self.coerce_event_n(&serde_json::Value::from(event_n)),
            acquired_turn,
            current_turn_at_record: acquired_turn == self.current_turn,
            size_bytes: output.len(),
            stale: false,
            range_lo: 0,
            range_hi: 0,
            total_lines: 0,
            is_full: false,
            range_verified: false,
            redacted: has_redaction(output),
            pointer: None,
            tags: Vec::new(),
        };
        self.add_entry(entry.clone());
        Some(entry)
    }

    pub fn record_file_write(
        &mut self,
        path: &str,
        new_content: Option<&str>,
        file_sig: Option<(u64, u128)>,
        event_n: i64,
        turn: Option<i64>,
    ) {
        self.invalidate_path(path);
        let Some(text) = new_content else { return };
        let source_path = self.relative(path);
        let total = text.lines().count() as i64;
        let acquired_turn = turn.unwrap_or(self.current_turn);
        let entry = KnowledgeEntry {
            content_hash: hash(text),
            source_kind: "file_read".into(),
            source_path,
            coverage: format!("lines 1-{total} (full)"),
            file_sig: file_sig.or_else(|| knowledge_signature(&self.cwd.join(self.relative(path)))),
            event_n: self.coerce_event_n(&serde_json::Value::from(event_n)),
            acquired_turn,
            current_turn_at_record: acquired_turn == self.current_turn,
            size_bytes: text.len(),
            stale: false,
            range_lo: 1,
            range_hi: total,
            total_lines: total,
            is_full: true,
            range_verified: true,
            redacted: has_redaction(text),
            pointer: None,
            tags: Vec::new(),
        };
        self.add_entry(entry);
    }

    pub fn query_content_hash(&self, content_hash: &str) -> Option<KnowledgeEntry> {
        let entries = self.by_hash.get(content_hash)?;
        entries
            .iter()
            .rev()
            .map(|i| &self.entries[*i])
            .find(|e| !e.stale)
            .or_else(|| entries.last().map(|i| &self.entries[*i]))
            .cloned()
    }
    pub fn query_source(&self, path: &str, coverage: Option<&str>) -> Vec<KnowledgeEntry> {
        let rel = self.relative(path);
        self.by_source
            .get(&rel)
            .into_iter()
            .flatten()
            .map(|i| self.entries[*i].clone())
            .filter(|e| coverage.is_none_or(|c| e.coverage == c))
            .collect()
    }

    pub fn record_scratch(
        &mut self,
        scratch_path: &str,
        content: &str,
        original: Option<&str>,
        coverage: Option<&str>,
        event_n: i64,
        turn: Option<i64>,
    ) -> KnowledgeEntry {
        let rel = self.relative(scratch_path);
        let (normalized, _, _, _, _) = normalize_content(content);
        let digest = if content.len() > 5_000_000 {
            format!("large_unhashed_{}", content.len())
        } else {
            hash(&normalized)
        };
        let duplicate = self
            .by_hash
            .get(&digest)
            .into_iter()
            .flatten()
            .map(|i| &self.entries[*i])
            .find(|entry| entry.source_kind != "scratch")
            .or_else(|| {
                self.by_hash
                    .get(&digest)
                    .and_then(|xs| xs.first())
                    .map(|i| &self.entries[*i])
            })
            .cloned();
        let acquired_turn = turn.unwrap_or(self.current_turn);
        let pointer = duplicate
            .as_ref()
            .map(|e| e.source_path.clone())
            .or_else(|| original.map(str::to_owned));
        let entry = KnowledgeEntry {
            content_hash: digest,
            source_kind: "scratch".into(),
            source_path: rel.clone(),
            coverage: coverage
                .map(str::to_owned)
                .or_else(|| duplicate.as_ref().map(|e| e.coverage.clone()))
                .unwrap_or_else(|| format!("scratch {}b", content.len())),
            file_sig: None,
            event_n: self.coerce_event_n(&serde_json::Value::from(event_n)),
            acquired_turn,
            current_turn_at_record: acquired_turn == self.current_turn,
            size_bytes: content.len(),
            stale: false,
            range_lo: 0,
            range_hi: 0,
            total_lines: 0,
            is_full: false,
            range_verified: false,
            redacted: false,
            pointer: pointer.clone(),
            tags: Vec::new(),
        };
        self.add_entry(entry.clone());
        if let Some(duplicate) = duplicate {
            self.scratch_map.insert(rel, duplicate.source_path);
        } else if let Some(original) = original {
            let source = self.relative(original);
            if self.by_source.contains_key(&source) {
                self.scratch_map.insert(rel, source);
            }
        }
        entry
    }
    pub fn find_scratch_duplicate(
        &mut self,
        scratch_path: &str,
        content: Option<&str>,
    ) -> Option<KnowledgeEntry> {
        let rel = self.relative(scratch_path);
        if let Some(source) = self.scratch_map.get(&rel) {
            return self
                .query_source(source, None)
                .into_iter()
                .rev()
                .find(|e| !e.stale);
        }
        let content = content
            .map(str::to_owned)
            .or_else(|| std::fs::read_to_string(scratch_path).ok())?;
        let (normalized, _, _, _, _) = normalize_content(&content);
        let digest = hash(&normalized);
        let entry = self
            .by_hash
            .get(&digest)?
            .iter()
            .rev()
            .map(|i| &self.entries[*i])
            .find(|e| e.source_kind != "scratch" && !e.stale)?
            .clone();
        self.scratch_map.insert(rel, entry.source_path.clone());
        Some(entry)
    }

    pub fn find_outline(
        &mut self,
        path: &str,
        file_sig: Option<(u64, u128)>,
    ) -> Option<KnowledgeEntry> {
        let rel = self.relative(path);
        let actual = file_sig.or_else(|| knowledge_signature(&self.cwd.join(&rel)));
        let indices = self.by_source.get(&rel)?.clone();
        for index in indices.into_iter().rev() {
            let entry = &mut self.entries[index];
            if entry.source_kind != "outline" {
                continue;
            }
            if actual.is_none() || entry.file_sig.is_none() || actual != entry.file_sig {
                entry.stale = true;
            }
            if !entry.stale {
                return Some(entry.clone());
            }
        }
        None
    }

    pub fn spawn_digest(&self, max_chars: usize) -> String {
        let mut by_file = HashMap::<String, Vec<String>>::new();
        let mut order = Vec::<String>::new();
        for entry in &self.entries {
            let tag = match entry.source_kind.as_str() {
                "outline" => "outline".to_owned(),
                "file_read" => entry.coverage.clone(),
                _ => continue,
            };
            let rel = self.relative(&entry.source_path);
            if !by_file.contains_key(&rel) {
                order.push(rel.clone())
            }
            let tags = by_file.entry(rel).or_default();
            if !tags.contains(&tag) {
                tags.push(tag)
            }
        }
        if order.is_empty() {
            return String::new();
        }
        let header="Parent already holds this file knowledge (do NOT re-read these ranges; request only what is missing):";
        let mut lines = Vec::new();
        let mut used = header.len();
        for rel in order {
            let line = format!(
                "- {rel}: {}",
                by_file[&rel]
                    .iter()
                    .take(6)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            if used + line.len() + 1 > max_chars {
                break;
            }
            used += line.len() + 1;
            lines.push(line)
        }
        if lines.is_empty() {
            String::new()
        } else {
            format!("{header}\n{}", lines.join("\n"))
        }
    }

    pub fn merge_outlines(&mut self, other: Option<&KnowledgeLedger>) -> usize {
        let Some(other) = other else { return 0 };
        if std::ptr::eq(self, other) || self.cwd != other.cwd {
            return 0;
        }
        let mut adopted = 0;
        for entry in &other.entries {
            if entry.source_kind != "outline" || self.by_hash.contains_key(&entry.content_hash) {
                continue;
            }
            self.add_entry(entry.clone());
            adopted += 1
        }
        adopted
    }

    pub fn rehydrate(&mut self, events: &[serde_json::Value]) {
        for event in events {
            if event.get("kind").and_then(serde_json::Value::as_str) != Some("tool_result") {
                continue;
            }
            let name = event
                .get("name")
                .or_else(|| event.get("tool"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let path = event
                .get("path")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if path.is_empty() {
                continue;
            }
            let Some(text) = event.get("text").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let status = event
                .get("status")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if name == "read" && matches!(status, "succeeded" | "ok" | "") {
                let Some(receipt_ts) = event.get("ts").and_then(serde_json::Value::as_f64) else {
                    continue;
                };
                let resolved = if Path::new(path).is_absolute() {
                    PathBuf::from(path)
                } else {
                    self.cwd.join(path)
                };
                let Ok(metadata) = std::fs::metadata(&resolved) else {
                    continue;
                };
                let Ok(modified) = metadata.modified() else {
                    continue;
                };
                let Ok(duration) = modified.duration_since(std::time::UNIX_EPOCH) else {
                    continue;
                };
                if duration.as_secs_f64() > receipt_ts {
                    continue;
                }
                let file_sig = event.get("file_sig").and_then(|value| {
                    let array = value.as_array()?;
                    Some((array.first()?.as_u64()?, array.get(1)?.as_u64()? as u128))
                });
                let entry = self.record_file_read(
                    path,
                    text,
                    ReadRecordOptions {
                        file_sig,
                        event_n: event
                            .get("n")
                            .cloned()
                            .unwrap_or_else(|| serde_json::Value::from(0)),
                        turn: Some(-1),
                        ..Default::default()
                    },
                );
                if file_sig.is_some_and(|sig| {
                    knowledge_signature(&self.cwd.join(&entry.source_path)) != Some(sig)
                }) {
                    self.invalidate_path(&entry.source_path);
                }
            }
        }
        for entry in &mut self.entries {
            entry.current_turn_at_record = false;
            entry.acquired_turn = -1;
        }
    }

    pub fn entries(&self) -> &[KnowledgeEntry] {
        &self.entries
    }

    pub fn compact(&mut self, max_entries: usize, max_bytes: usize) {
        if self.entries.len() <= max_entries
            && self.entries.iter().map(|e| e.size_bytes).sum::<usize>() <= max_bytes
        {
            return;
        }
        let mut order = (0..self.entries.len()).collect::<Vec<_>>();
        order.sort_by_key(|i| {
            let e = &self.entries[*i];
            let priority = if e.stale {
                0
            } else if e.is_full {
                100
            } else {
                match e.source_kind.as_str() {
                    "outline" => 80,
                    "file_read" => 50,
                    "scratch" => 30,
                    _ => 10,
                }
            };
            (std::cmp::Reverse(priority), std::cmp::Reverse(e.event_n))
        });
        let mut keep = Vec::new();
        let mut kept_bytes = 0_usize;
        for i in order {
            if keep.len() >= max_entries {
                break;
            }
            let size = self.entries[i].size_bytes;
            if kept_bytes.saturating_add(size) > max_bytes {
                continue;
            }
            keep.push(i);
            kept_bytes += size;
        }
        keep.sort_unstable();
        let old = std::mem::take(&mut self.entries);
        self.entries = keep.into_iter().map(|i| old[i].clone()).collect();
        self.rebuild_indexes();
    }
    fn rebuild_indexes(&mut self) {
        self.by_source.clear();
        self.by_hash.clear();
        for (index, entry) in self.entries.iter().enumerate() {
            self.by_source
                .entry(entry.source_path.clone())
                .or_default()
                .push(index);
            self.by_hash
                .entry(entry.content_hash.clone())
                .or_default()
                .push(index);
        }
        self.scratch_map
            .retain(|_, source| self.by_source.contains_key(source));
    }
    pub fn invalidate_path(&mut self, path: &str) {
        let rel = self.relative(path);
        for index in self.by_source.get(&rel).into_iter().flatten().copied() {
            self.entries[index].stale = true;
        }
    }
    pub fn find_overlapping_read(
        &mut self,
        path: &str,
        offset: i64,
        limit: i64,
        file_sig: Option<(u64, u128)>,
    ) -> OverlapResult {
        let rel = self.relative(path);
        let req_lo = offset.max(1);
        let req_hi = req_lo.saturating_add(limit.max(1).saturating_sub(1));
        let Some(indices) = self.by_source.get(&rel).cloned() else {
            return OverlapResult::status("none");
        };
        let actual_signature = file_sig.or_else(|| knowledge_signature(&self.cwd.join(&rel)));
        for index in &indices {
            let actual = actual_signature;
            match (actual, self.entries[*index].file_sig) {
                (Some(actual), Some(recorded)) => {
                    if actual != recorded && !self.heal_entry(*index, actual) {
                        self.entries[*index].stale = true;
                    }
                }
                _ => self.entries[*index].stale = true,
            }
        }
        let valid = indices
            .iter()
            .map(|i| &self.entries[*i])
            .filter(|e| !e.stale)
            .collect::<Vec<_>>();
        if valid.is_empty() {
            return OverlapResult::status("stale");
        }
        let ranged = valid
            .into_iter()
            .filter(|e| e.range_verified && e.range_hi > 0)
            .collect::<Vec<_>>();
        if ranged.is_empty() {
            return OverlapResult::status("none");
        }
        for entry in ranged.iter().rev() {
            if entry.is_full || (entry.range_lo <= req_lo && entry.range_hi >= req_hi) {
                return OverlapResult {
                    entry: Some((*entry).clone()),
                    status: "covered".into(),
                    covered_lo: entry.range_lo,
                    covered_hi: entry.range_hi,
                    missing_ranges: Vec::new(),
                    hint: None,
                };
            }
        }
        if let Some(entry) = ranged
            .into_iter()
            .find(|e| req_lo.max(e.range_lo) <= req_hi.min(e.range_hi))
        {
            let mut missing = Vec::new();
            if req_lo < entry.range_lo {
                missing.push((req_lo, req_hi.min(entry.range_lo - 1)));
            }
            if req_hi > entry.range_hi {
                missing.push((req_lo.max(entry.range_hi.saturating_add(1)), req_hi));
            }
            let hint = missing.first().map(|(lo, hi)| {
                format!(
                    "Missing lines {lo}-{hi}. Read offset={lo}, limit={}.",
                    hi - lo + 1
                )
            });
            return OverlapResult {
                entry: Some(entry.clone()),
                status: "partial".into(),
                covered_lo: entry.range_lo,
                covered_hi: entry.range_hi,
                missing_ranges: missing,
                hint,
            };
        }
        OverlapResult::status("none")
    }
    fn heal_entry(&mut self, index: usize, actual: (u64, u128)) -> bool {
        let entry = &self.entries[index];
        let Some(recorded_signature) = entry.file_sig else {
            return false;
        };
        if !entry.is_full
            || entry.redacted
            || actual.0 != recorded_signature.0
            || actual.0 > 32 * 1024 * 1024
        {
            return false;
        }
        let Ok(text) = std::fs::read_to_string(self.cwd.join(&entry.source_path)) else {
            return false;
        };
        let numbered = hash(&text.lines().collect::<Vec<_>>().join("\n"));
        let raw = hash(&text);
        if entry.content_hash != numbered && entry.content_hash != raw {
            return false;
        }
        self.entries[index].file_sig = Some(actual);
        self.entries[index].stale = false;
        self.heals += 1;
        true
    }
    pub fn state_block(&self, max_entries: usize, max_chars: usize) -> String {
        if self.entries.is_empty() {
            return String::new();
        }
        let stale = self.entries.iter().filter(|e| e.stale).count();
        let bytes = self.entries.iter().map(|e| e.size_bytes).sum::<usize>();
        let mut order = Vec::<String>::new();
        let mut summary = HashMap::<String, (Vec<(i64, i64)>, bool, i64, bool, bool)>::new();
        for entry in &self.entries {
            if !matches!(entry.source_kind.as_str(), "file_read" | "outline") {
                continue;
            }
            if !summary.contains_key(&entry.source_path) {
                order.push(entry.source_path.clone());
            }
            let item = summary.entry(entry.source_path.clone()).or_default();
            if entry.range_hi > 0 {
                item.0.push((entry.range_lo, entry.range_hi));
            }
            item.1 |= entry.is_full;
            item.2 = item.2.max(entry.total_lines);
            item.3 |= entry.stale;
            item.4 |= entry.source_kind == "outline";
        }
        let mut lines = vec![format!(
            "<knowledge-state entries=\"{}\" bytes=\"{}k\" stale=\"{stale}\">",
            self.entries.len(),
            bytes / 1024
        )];
        for path in order.into_iter().take(max_entries) {
            let (mut ranges, full, total, is_stale, has_outline) = summary.remove(&path).unwrap();
            let status = if is_stale {
                "stale".into()
            } else if full {
                if total > 0 {
                    format!("lines 1-{total} held (full)")
                } else {
                    "full held".into()
                }
            } else {
                ranges.sort();
                let mut merged = Vec::<(i64, i64)>::new();
                for range in ranges {
                    if let Some(last) = merged.last_mut() {
                        if range.0 <= last.1.saturating_add(1) {
                            last.1 = last.1.max(range.1);
                            continue;
                        }
                    }
                    merged.push(range);
                }
                let list = merged
                    .iter()
                    .map(|(lo, hi)| format!("{lo}-{hi}"))
                    .collect::<Vec<_>>()
                    .join(",");
                let next = merged.last().map(|r| r.1.saturating_add(1)).unwrap_or(1);
                if merged.is_empty() {
                    if has_outline {
                        "outline held".into()
                    } else {
                        "recorded".into()
                    }
                } else if total > 0 && next <= total {
                    format!("lines {list} held; next unread {next}")
                } else {
                    format!("lines {list} held")
                }
            };
            let status = if has_outline && !full && !status.contains("outline held") {
                format!("{status}; outline held")
            } else {
                status
            };
            lines.push(format!("{path}: {status}"));
        }
        for entry in self
            .entries
            .iter()
            .filter(|e| e.source_kind == "scratch" && e.pointer.is_some())
            .take(3)
        {
            lines.push(format!(
                "{}: duplicate of {} ({})",
                entry.source_path,
                entry.pointer.as_deref().unwrap_or(""),
                entry.coverage
            ));
        }
        for entry in self
            .entries
            .iter()
            .filter(|e| e.source_kind == "map")
            .take(2)
        {
            lines.push(format!("map {}", entry.coverage));
        }
        for entry in self
            .entries
            .iter()
            .filter(|e| e.source_kind == "memory")
            .take(2)
        {
            lines.push(format!("{}: {}", entry.source_path, entry.coverage));
        }
        lines.push("DO NOT re-read held unchanged content. Ask for missing ranges only.".into());
        lines.push("</knowledge-state>".into());
        let mut output = lines.join("\n");
        if output.chars().count() > max_chars {
            output = output
                .chars()
                .take(max_chars.saturating_sub(30))
                .collect::<String>()
                + "\n...\n</knowledge-state>";
        }
        output
    }
}
fn normalize_content(text: &str) -> (String, i64, i64, i64, bool) {
    if text.is_empty() {
        return (String::new(), 0, 0, 0, false);
    }
    let mut lines = text.split_inclusive('\n').collect::<Vec<_>>();
    while lines
        .first()
        .is_some_and(|line| line.trim().starts_with("[auto-resolved "))
    {
        lines.remove(0);
    }
    let (mut lo, mut hi, mut total, mut header) = (0, 0, 0, false);
    if let Some(first) = lines.first() {
        if let Some(open) = first.rfind("  (") {
            let words = first[open + 3..]
                .trim()
                .trim_end_matches(')')
                .split_whitespace()
                .collect::<Vec<_>>();
            if words.len() == 4 && words[1] == "lines," && words[2] == "showing" {
                total = words[0].parse().unwrap_or(0);
                if let Some((a, b)) = words[3].split_once('-') {
                    lo = a.parse().unwrap_or(0);
                    hi = b.parse().unwrap_or(0);
                    header = true;
                    lines.remove(0);
                }
            }
        }
    }
    let normalized = lines
        .into_iter()
        .map(|line| {
            if let Some((prefix, body)) = line.split_once('\t') {
                if prefix.trim().parse::<u64>().is_ok() {
                    return body.to_owned();
                }
            }
            line.to_owned()
        })
        .collect::<String>();
    (normalized, lo, hi, total, header)
}
fn is_non_slice(text: &str) -> bool {
    let first = text
        .lines()
        .find(|line| !line.trim().is_empty() && !line.trim().starts_with("[auto-resolved "))
        .unwrap_or("")
        .trim_start();
    first.ends_with("/  (directory)")
        || first.starts_with("[binary")
        || first.starts_with("[image")
        || first.starts_with("[audio")
}
fn has_redaction(text: &str) -> bool {
    text.contains("[redacted:secret-marked-by-user]")
        || text.contains("[redacted-by-kern]")
        || text.contains("[kern: served content was modified before delivery")
}
fn hash(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}
fn knowledge_signature(path: &Path) -> Option<(u64, u128)> {
    let metadata = std::fs::metadata(path).ok()?;
    let modified = metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((metadata.len(), modified))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    #[test]
    fn verified_overlap_partial_stale_and_state() {
        let root = tempdir().unwrap();
        std::fs::write(root.path().join("a"), "a\nb\nc\n").unwrap();
        let mut ledger = KnowledgeLedger::new(root.path()).unwrap();
        ledger.record_file_read(
            "a",
            "a  (3 lines, showing 1-2)\n1\ta\n2\tb\n",
            ReadRecordOptions {
                offset: 1,
                limit: 2,
                file_sig: Some((6, 1)),
                event_n: serde_json::Value::from(1),
                ..Default::default()
            },
        );
        assert_eq!(
            ledger.find_overlapping_read("a", 1, 1, Some((6, 1))).status,
            "covered"
        );
        let partial = ledger.find_overlapping_read("a", 2, 2, Some((6, 1)));
        assert_eq!(partial.status, "partial");
        assert_eq!(partial.missing_ranges, vec![(3, 3)]);
        assert!(ledger
            .state_block(12, 1200)
            .contains("lines 1-2 held; next unread 3"));
        assert_eq!(
            ledger.find_overlapping_read("a", 1, 1, Some((7, 2))).status,
            "stale"
        );
    }
}

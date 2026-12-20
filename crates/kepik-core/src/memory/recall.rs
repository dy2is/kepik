//! Pure deterministic recall primitives. This is the read-only ranking layer;
//! it does not open SQLite, write notes, or inject context.
//!
//! ## D21 gate rows owned by this module (S8 inventory, eleven anchored rows,
//! gate 9 removed by D24 — ten remaining gates)
//!
//! * Row 7 — non-finite render clock: `Err(InvalidInput)` "recall render clock
//!   must be finite", AFTER the empty-items early return (an empty block with a
//!   non-finite clock still renders `""`). Rust-only purity contract; Python
//!   has no clock gate at all (fixture `D21_input_gates.render_clock_non_finite`).
//! * Row 8 — whitespace-only recall header: `Err(InvalidInput)` "recall header
//!   must contain a word"; Python's `header.split()[0]` IndexError makes the
//!   injector fail open (parity by fail-open).
//! * Row ~~9~~ — non-finite recall `ts`: the explicit rejection was REMOVED by
//!   D24. NaN/+Inf now render WITHOUT an age label (`now - ts > 30d` is false)
//!   like Python; -Inf/out-of-range still fail open through the i64/chrono
//!   range guard below (Python's `time.gmtime` OverflowError). Reachable only
//!   through the public pure API: `decode_row` refuses non-finite REALs at
//!   READ (row 10, the adjacent intentional difference).
//!
//! ## D23 — character counts (S8)
//! The O1 `distinctive` filter and the `key in context_blob` branch count
//! CHARACTERS (`chars().count()`) like Python's `len()`; the key is sha1 hex
//! (40 ASCII chars), so that half of the fix is source parity only.
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

const STOP: &[&str] = &[
    "a", "an", "the", "and", "or", "of", "to", "in", "on", "for", "with", "is", "are", "was",
    "were", "be", "been", "it", "its", "this", "that", "i", "you", "he", "she", "we", "they", "as",
    "at", "by", "from", "but", "not", "no", "yes", "if", "then", "so", "such", "into", "about",
    "over", "after", "before", "between", "through", "during", "out", "off", "up", "down",
];

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct RecallDoc {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub tokens: Vec<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub ts: f64,
    #[serde(default)]
    pub source: String,
    #[serde(default = "one")]
    pub importance: i32,
    #[serde(default)]
    pub access_count: i32,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub half_life_s: Option<f64>,
}

fn one() -> i32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RecallHit {
    pub id: String,
    pub score: f64,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RecallItem {
    pub id: String,
    pub text: String,
    pub source: String,
    pub pinned: bool,
    pub kind: String,
    pub ts: f64,
    pub triggered: bool,
}

/// Python expansions intentionally have fewer fields than direct hits. Keep
/// their wire shape separate rather than fabricating kind/trigger/time values.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LinkedRecallItem {
    pub id: String,
    pub text: String,
    pub source: String,
    pub pinned: bool,
    pub via: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum RecallResult {
    Direct(RecallItem),
    Linked(LinkedRecallItem),
}

#[derive(Debug, Clone, Copy)]
pub struct RecallLimits {
    pub max_items: usize,
    pub token_budget: usize,
}

pub const DEFAULT_RECALL_HEADER: &str = "recalled memory (deterministic)";

/// Python `memory.kind_decay_map()` defaults (h123/d): dialogue-level episodic
/// facts fade in 72 h, consolidated semantic facts in 45 d, and the invariant
/// kinds (procedural/identity) NEVER decay. Explicit values, no environment
/// reads — the pure layer stays deterministic; callers may override per kind.
pub fn default_kind_decay_map() -> HashMap<String, Option<f64>> {
    HashMap::from([
        ("episodic".to_string(), Some(72.0 * 3600.0)),
        ("semantic".to_string(), Some(45.0 * 86400.0)),
        ("procedural".to_string(), None),
        ("identity".to_string(), None),
    ])
}

/// One rendered recall line plus the id of the ITEM it renders (`None` for the
/// header/closing lines). Ordering and formatting are shared with
/// [`render_block`], so a caller can attribute a truncated, SEATED slot back to
/// the ids whose lines are actually visible (F4c M7: an id whose line was cut
/// was never injected and must not accrue `access_count`).
#[derive(Debug, Clone, PartialEq)]
pub struct RenderedRecallLine {
    pub id: Option<String>,
    pub line: String,
}

/// Pure Python-compatible recall block renderer. All clock input is explicit;
/// this function does not inject the rendered memory into an engine or mutate
/// access counts. Linked records retain their deliberately smaller wire shape.
pub fn render_block(items: &[RecallResult], header: &str, now: f64) -> std::io::Result<String> {
    let lines = render_block_attributed(items, header, now)?;
    if lines.is_empty() {
        return Ok(String::new());
    }
    Ok(lines
        .into_iter()
        .map(|line| line.line)
        .collect::<Vec<_>>()
        .join("\n"))
}

/// The attributed form of [`render_block`]: byte-identical lines, each tagged
/// with the rendered item's id. See [`RenderedRecallLine`].
pub fn render_block_attributed(
    items: &[RecallResult],
    header: &str,
    now: f64,
) -> std::io::Result<Vec<RenderedRecallLine>> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    if !now.is_finite() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "recall render clock must be finite",
        ));
    }
    let close = header.split_whitespace().next().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "recall header must contain a word",
        )
    })?;
    let mut ordered = items.iter().collect::<Vec<_>>();
    ordered.sort_by(|left, right| {
        let key = |item: &RecallResult| match item {
            RecallResult::Direct(item) => (
                !item.triggered,
                item.kind != "procedural",
                item.ts == 0.0,
                item.ts,
            ),
            RecallResult::Linked(_) => (true, true, true, 0.0),
        };
        let a = key(left);
        let b = key(right);
        (a.0, a.1, a.2)
            .cmp(&(b.0, b.1, b.2))
            .then_with(|| a.3.partial_cmp(&b.3).unwrap_or(std::cmp::Ordering::Equal))
    });
    let mut lines = vec![RenderedRecallLine {
        id: None,
        line: format!("<{header}>"),
    }];
    for item in ordered {
        match item {
            RecallResult::Direct(item) => {
                // D24: NO non-finite-`ts` guard. Python renders NaN/+Inf items
                // WITHOUT an age label (`now - ts > 30d` is false) and fails
                // open with an OverflowError for -Inf/out-of-range — the
                // i64/chrono range guard below reproduces that macro outcome.
                // Reachable through the public pure API only: `decode_row`
                // refuses non-finite REALs at READ (adjacent D02 difference).
                let label = if item.kind.is_empty() {
                    String::new()
                } else {
                    format!("[{}] ", item.kind)
                };
                let age = if item.ts != 0.0 && !item.pinned && (now - item.ts) > 30.0 * 86400.0 {
                    // time.gmtime truncates fractional Unix seconds downward,
                    // including negative timestamps. Reject unsupported chrono
                    // dates rather than fabricating an age label.
                    let seconds = item.ts.floor();
                    if seconds < i64::MIN as f64 || seconds >= i64::MAX as f64 {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "recall date is outside supported range",
                        ));
                    }
                    let date =
                        chrono::DateTime::from_timestamp(seconds as i64, 0).ok_or_else(|| {
                            std::io::Error::new(
                                std::io::ErrorKind::InvalidInput,
                                "recall date is outside supported range",
                            )
                        })?;
                    format!(" [as of {}]", date.format("%Y-%m-%d"))
                } else {
                    String::new()
                };
                lines.push(RenderedRecallLine {
                    id: Some(item.id.clone()),
                    line: format!("- [{}] {label}{}{age}", item.source, item.text),
                });
            }
            RecallResult::Linked(item) => {
                let via = if item.via.is_empty() {
                    String::new()
                } else {
                    format!(" via link {}", item.via)
                };
                lines.push(RenderedRecallLine {
                    id: Some(item.id.clone()),
                    line: format!("- [{}{via}] {}", item.source, item.text),
                });
            }
        }
    }
    lines.push(RenderedRecallLine {
        id: None,
        line: format!("</{close}>"),
    });
    Ok(lines)
}

#[derive(Debug, Clone)]
pub struct Bm25Index {
    pub k1: f64,
    pub b: f64,
    pub docs: Vec<RecallDoc>,
    df: HashMap<String, usize>,
    avgdl: f64,
}

impl Default for Bm25Index {
    fn default() -> Self {
        Self::new(1.5, 0.75)
    }
}

impl Bm25Index {
    pub fn new(k1: f64, b: f64) -> Self {
        Self {
            k1,
            b,
            docs: Vec::new(),
            df: HashMap::new(),
            avgdl: 0.0,
        }
    }

    pub fn build(&mut self, mut docs: Vec<RecallDoc>) {
        self.docs.clear();
        self.df.clear();
        for doc in &mut docs {
            if doc.tokens.is_empty() {
                doc.tokens = tokenize(&doc.text);
            }
            for token in doc.tokens.iter().collect::<HashSet<_>>() {
                *self.df.entry(token.clone()).or_default() += 1;
            }
        }
        self.avgdl = docs.iter().map(|doc| doc.tokens.len() as f64).sum::<f64>()
            / (docs.len().max(1) as f64);
        self.docs = docs;
    }

    pub fn score(&self, query: &str, doc: &RecallDoc) -> f64 {
        let query_tokens = tokenize(query);
        if query_tokens.is_empty() || doc.tokens.is_empty() {
            return 0.0;
        }
        let mut tf = HashMap::<&str, usize>::new();
        for token in &doc.tokens {
            *tf.entry(token.as_str()).or_default() += 1;
        }
        let n = self.docs.len() as f64;
        let dl = doc.tokens.len() as f64;
        query_tokens.into_iter().fold(0.0, |sum, token| {
            let Some(&frequency) = tf.get(token.as_str()) else {
                return sum;
            };
            let df = *self.df.get(&token).unwrap_or(&0) as f64;
            let idf = (1.0 + (n - df + 0.5) / (df + 0.5)).ln();
            let tf_part = frequency as f64 * (self.k1 + 1.0)
                / (frequency as f64
                    + self.k1 * (1.0 - self.b + self.b * dl / self.avgdl.max(1e-9)));
            sum + idf * tf_part
        })
    }

    fn rank_score(&self, query: &str, doc: &RecallDoc, options: &RecallOptions) -> f64 {
        let base = self.score(query, doc);
        if base <= 0.0 {
            return 0.0;
        }
        // Python `d.kind and d.kind in decay_map` (`recall.py:293`): the kind
        // lookup is used ONLY when the doc's kind is TRUTHY. A doc with an
        // empty kind therefore NEVER takes a map entry (even one keyed `""`)
        // and always falls back to the uniform `half_life_s`.
        let half_life = doc.half_life_s.or_else(|| {
            if !doc.kind.is_empty() && options.decay_map.contains_key(&doc.kind) {
                options.decay_map.get(&doc.kind).copied().flatten()
            } else {
                options.half_life_s
            }
        });
        let age = (options.now - doc.ts).max(0.0);
        let mut recency = if doc.ts != 0.0 {
            half_life
                .filter(|life| *life != 0.0)
                .map_or(1.0, |life| 0.5_f64.powf(age / life))
        } else {
            1.0
        };
        if options.power_law
            && doc.ts != 0.0
            && half_life.is_some_and(|life| life != 0.0)
            && doc.kind == "semantic"
        {
            let ninety_days = 90.0 * 86400.0;
            if age > ninety_days {
                recency = recency.max((ninety_days / age).powf(options.decay_beta.max(0.01)));
            }
        }
        let mut score =
            base * (1.0 - options.recency_weight) + base * options.recency_weight * recency;
        let importance = doc.importance.clamp(1, 5) as f64;
        score *= 1.0 + options.importance_weight * ((importance - 1.0) / 4.0);
        let access = doc.access_count.clamp(0, options.access_cap.max(1)) as f64;
        if access > 0.0 {
            score *= 1.0 + options.access_weight * access.ln_1p();
        }
        if doc.pinned {
            score *= options.pin_boost;
        }
        score
    }

    pub fn search(&self, query: &str, options: RecallOptions) -> Vec<RecallHit> {
        let mut hits = self
            .docs
            .iter()
            .filter_map(|doc| {
                let score = self.rank_score(query, doc, &options);
                if score <= 0.0 {
                    return None;
                }
                Some(RecallHit {
                    id: doc.id.clone(),
                    score,
                    source: doc.source.clone(),
                })
            })
            .collect::<Vec<_>>();
        hits.sort_by(|left, right| right.score.total_cmp(&left.score));
        hits
    }
}

#[derive(Debug, Clone)]
pub struct RecallOptions {
    pub now: f64,
    pub half_life_s: Option<f64>,
    pub recency_weight: f64,
    pub pin_boost: f64,
    pub importance_weight: f64,
    pub access_weight: f64,
    pub access_cap: i32,
    pub decay_map: HashMap<String, Option<f64>>,
    /// Explicit inputs rather than process-environment reads in this pure layer.
    pub power_law: bool,
    pub decay_beta: f64,
    /// S9/D17: the O1 containment threshold Python reads per filter call
    /// (`KEPIK_O1_THRESHOLD`, oracle default 0.6). The pure layer NEVER reads
    /// the environment; the caller injects the resolved value (F6). NaN/+Inf
    /// are legal and lenient (comparisons are false) — no clamp.
    pub o1_threshold: f64,
}

impl Default for RecallOptions {
    fn default() -> Self {
        Self {
            now: 0.0,
            half_life_s: Some(86400.0),
            recency_weight: 0.15,
            pin_boost: 2.0,
            importance_weight: 0.25,
            access_weight: 0.2,
            access_cap: 12,
            decay_map: HashMap::new(),
            power_law: false,
            decay_beta: 0.5,
            o1_threshold: 0.6,
        }
    }
}

pub fn tokenize(text: &str) -> Vec<String> {
    // Token starts and continuations are ASCII, so both offsets are UTF-8 boundaries.
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if !bytes[index].is_ascii_alphanumeric() && bytes[index] != b'_' {
            index += 1;
            continue;
        }
        let start = index;
        index += 1;
        while index < bytes.len()
            && (bytes[index].is_ascii_alphanumeric()
                || matches!(bytes[index], b'_' | b'-' | b'.' | b'/'))
        {
            index += 1;
        }
        if index < bytes.len() && bytes[index] == b':' {
            let colon = index;
            let mut end = index + 1;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric()
                    || matches!(bytes[end], b'_' | b'-' | b'.' | b'/'))
            {
                end += 1;
            }
            if end > colon + 1 {
                index = end;
            }
        }
        let token = text[start..index].to_ascii_lowercase();
        if STOP.contains(&token.as_str()) {
            continue;
        }
        tokens.push(token.clone());
        if let Some(fragment) = token
            .rsplit_once(':')
            .map(|(_, fragment)| fragment)
            .filter(|x| !x.is_empty() && !STOP.contains(x))
        {
            tokens.push(fragment.to_owned());
        }
        if token.bytes().all(|x| x.is_ascii_alphabetic()) && token.len() > 3 {
            let stem = stem(&token);
            if stem != token {
                tokens.push(stem);
            }
        }
    }
    tokens
}

pub fn filter_against_context(
    candidates: &[(RecallDoc, f64)],
    context: &str,
    max_items: usize,
    max_per_source: usize,
    token_budget: usize,
) -> Vec<RecallDoc> {
    filter_against_context_with_threshold(
        candidates,
        context,
        max_items,
        max_per_source,
        token_budget,
        0.6,
    )
}

/// Python O1 containment threshold, supplied explicitly so the pure reducer
/// cannot accidentally depend on the caller's environment or settings.
pub fn filter_against_context_with_threshold(
    candidates: &[(RecallDoc, f64)],
    context: &str,
    max_items: usize,
    max_per_source: usize,
    token_budget: usize,
    threshold: f64,
) -> Vec<RecallDoc> {
    if candidates.is_empty() || max_items == 0 || max_per_source == 0 || token_budget == 0 {
        return Vec::new();
    }
    let mut context_keys = HashSet::new();
    let mut df = HashMap::<String, usize>::new();
    let mut context_docs = 0;
    let mut context_blob = String::new();
    for line in python_lines(context) {
        let tokens = tokenize(line);
        let normalized = tokens.join(" ");
        context_keys.insert(normalized_key(&normalized));
        if !tokens.is_empty() {
            if !context_blob.is_empty() {
                context_blob.push(' ');
            }
            context_blob.push_str(&normalized);
            context_docs += 1;
            for token in tokens.into_iter().collect::<HashSet<_>>() {
                *df.entry(token).or_default() += 1;
            }
        }
    }
    // BTreeSet gives deterministic accumulation order for floating-point IDF
    // sums. Python's set iteration order varies; comparison uses an explicit
    // numeric tolerance only for score values, never for chosen IDs.
    let token_sets = candidates
        .iter()
        .map(|(doc, _)| {
            let tokens = if doc.tokens.is_empty() {
                tokenize(&doc.text)
            } else {
                doc.tokens.clone()
            };
            let cost = tokens.len() + 8;
            let unique = tokens
                .into_iter()
                .collect::<std::collections::BTreeSet<_>>();
            (unique, cost)
        })
        .collect::<Vec<_>>();
    for (tokens, _) in &token_sets {
        for token in tokens {
            *df.entry(token.clone()).or_default() += 1;
        }
    }
    let n_docs = (context_docs + token_sets.len()).max(1) as f64;
    let idf = df
        .into_iter()
        .map(|(token, frequency)| (token, (1.0 + n_docs / frequency as f64).ln()))
        .collect::<HashMap<_, _>>();
    let mut chosen = Vec::new();
    let mut seen = HashSet::new();
    let mut sources = HashMap::<String, usize>::new();
    let mut budget = token_budget;
    for ((doc, _), (token_set, cost)) in candidates.iter().zip(token_sets) {
        // The key uses the original body even if the caller supplied custom tokens.
        let key = normalized_key(&tokenize(&doc.text).join(" "));
        if key.is_empty()
            || seen.contains(&key)
            || sources.get(&doc.source).copied().unwrap_or(0) >= max_per_source
        {
            continue;
        }
        // Python `len()` counts CHARACTERS. The live tokenizer/store path is
        // ASCII-only (bytes == chars), but `RecallDoc.tokens` is PUBLIC input —
        // count characters so a pre-tokenized non-ASCII token cannot become
        // "distinctive" only in Rust (O1/C6 echo regression). `key` is sha1 hex
        // (ASCII, 40 chars), so chars() == len() there by construction.
        let distinctive = token_set
            .iter()
            .filter(|token| token.chars().count() >= 8 || token.contains(['-', '/', '.']))
            .collect::<Vec<_>>();
        if context_keys.contains(&key)
            || (key.chars().count() >= 12 && context_blob.contains(&key))
            || (!distinctive.is_empty()
                && distinctive
                    .iter()
                    .all(|token| context_blob.contains(token.as_str()))
                && token_set
                    .iter()
                    .filter(|token| context_blob.contains(token.as_str()))
                    .count()
                    * 2
                    >= token_set.len())
        {
            continue;
        }
        if !token_set.is_empty() && !context_blob.is_empty() {
            let total = token_set
                .iter()
                .map(|token| idf.get(token).copied().unwrap_or(0.0))
                .sum::<f64>();
            let present = token_set
                .iter()
                .filter(|token| context_blob.contains(token.as_str()))
                .map(|token| idf.get(token).copied().unwrap_or(0.0))
                .sum::<f64>();
            if total > 0.0 && present / total >= threshold {
                continue;
            }
        }
        if cost > budget {
            continue;
        }
        seen.insert(key);
        *sources.entry(doc.source.clone()).or_default() += 1;
        budget -= cost;
        chosen.push(doc.clone());
        if chosen.len() >= max_items {
            break;
        }
    }
    chosen
}

pub fn recall(
    query: &str,
    atoms: &[RecallDoc],
    ledger: &[crate::memory::ledger::LedgerEntry],
    context: &str,
    max_items: usize,
    token_budget: usize,
    options: RecallOptions,
) -> Vec<RecallItem> {
    let chosen = choose_recall(
        query,
        atoms,
        ledger,
        context,
        max_items,
        token_budget,
        options,
    );
    direct_items(query, chosen)
}

fn choose_recall(
    query: &str,
    atoms: &[RecallDoc],
    ledger: &[crate::memory::ledger::LedgerEntry],
    context: &str,
    max_items: usize,
    token_budget: usize,
    options: RecallOptions,
) -> Vec<RecallDoc> {
    let mut docs = atoms.to_vec();
    for entry in ledger {
        let mut parts = entry.decisions.clone();
        parts.extend(entry.open_threads.clone());
        parts.extend(entry.artifacts.clone());
        if parts.is_empty() {
            continue;
        }
        docs.push(RecallDoc {
            id: format!("ledger:{}", entry.n),
            text: parts.join(" | "),
            tokens: Vec::new(),
            pinned: false,
            ts: 0.0,
            source: format!("event:{}", entry.n),
            importance: 1,
            access_count: 0,
            kind: "episodic".into(),
            half_life_s: None,
        });
    }
    if docs.is_empty() {
        return Vec::new();
    }
    let mut index = Bm25Index::default();
    // Keep ranked documents by position, not an ID lookup: duplicate input IDs
    // are permitted by Python and must not rebind a hit to a different body.
    index.build(docs);
    let mut candidates = index
        .docs
        .iter()
        .map(|doc| (doc.clone(), index.rank_score(query, doc, &options)))
        .filter(|(_, score)| *score > 0.0)
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| right.1.total_cmp(&left.1));
    // S9/D17: the DIRECT filter uses the caller-injected O1 threshold. The 0.6
    // `filter_against_context` wrapper remains for existing callers and the
    // Rust-only Known slot (D12), which keeps 0.6 by policy.
    filter_against_context_with_threshold(
        &candidates,
        context,
        max_items,
        2,
        token_budget,
        options.o1_threshold,
    )
}

fn direct_items(query: &str, chosen: Vec<RecallDoc>) -> Vec<RecallItem> {
    chosen
        .into_iter()
        .map(|doc| {
            let triggered = doc.kind == "procedural"
                && !recipe_trigger(&doc.text).is_empty()
                && tokenize(recipe_trigger(&doc.text))
                    .iter()
                    .any(|token| tokenize(query).contains(token));
            RecallItem {
                id: doc.id,
                text: doc.text,
                source: doc.source,
                pinned: doc.pinned,
                kind: doc.kind,
                ts: doc.ts,
                triggered,
            }
        })
        .collect()
}

/// Pure bounded one-hop expansion. The callback is invoked only for the first
/// three DIRECT hits and never for ledger hits or linked results. Any callback
/// failure leaves all direct results untouched and discards expansion entirely,
/// matching Python's fail-open retrieval contract. No database is opened here.
pub fn recall_with_expansion(
    query: &str,
    atoms: &[RecallDoc],
    ledger: &[crate::memory::ledger::LedgerEntry],
    context: &str,
    limits: RecallLimits,
    options: RecallOptions,
    mut expand: impl FnMut(&str) -> std::io::Result<Vec<RecallDoc>>,
) -> Vec<RecallResult> {
    // S9/D17: Python reads `KEPIK_O1_THRESHOLD` separately for the direct filter
    // and the expansion filter. The pure layer resolves ONE value per assembly
    // (F6 injects it); an env mutation BETWEEN the two calls is unobservable
    // here — a deliberate, documented consolidation (C6).
    let o1_threshold = options.o1_threshold;
    let chosen = choose_recall(
        query,
        atoms,
        ledger,
        context,
        limits.max_items,
        limits.token_budget,
        options,
    );
    let spent = chosen
        .iter()
        .map(|doc| {
            if doc.tokens.is_empty() {
                tokenize(&doc.text).len().saturating_add(8)
            } else {
                doc.tokens.len().saturating_add(8)
            }
        })
        .fold(0usize, usize::saturating_add);
    let budget = limits.token_budget.saturating_sub(spent);
    let slots = limits.max_items.saturating_sub(chosen.len());
    let mut items = direct_items(query, chosen.clone())
        .into_iter()
        .map(RecallResult::Direct)
        .collect::<Vec<_>>();
    if budget < 40 || slots == 0 {
        return items;
    }
    let seen = chosen
        .iter()
        .map(|doc| doc.id.as_str())
        .collect::<HashSet<_>>();
    let mut candidates = Vec::new();
    let mut via = HashMap::<String, String>::new();
    for direct in chosen.iter().take(3) {
        if direct.id.starts_with("ledger:") {
            continue;
        }
        let neighbours = match expand(&direct.id) {
            Ok(neighbours) => neighbours,
            Err(_) => return items,
        };
        // The first neighbour is the only one considered, even if it is a
        // duplicate/empty ID; never silently fall back to its second neighbour.
        if let Some(doc) = neighbours.into_iter().next() {
            if doc.id.is_empty() || seen.contains(doc.id.as_str()) || via.contains_key(&doc.id) {
                continue;
            }
            via.insert(doc.id.clone(), direct.id.clone());
            candidates.push((
                RecallDoc {
                    id: doc.id,
                    text: doc.text,
                    source: doc.source,
                    pinned: doc.pinned,
                    ts: doc.ts,
                    importance: doc.importance,
                    access_count: doc.access_count,
                    tokens: Vec::new(),
                    kind: String::new(),
                    half_life_s: None,
                },
                0.0,
            ));
        }
    }
    let picked = filter_against_context_with_threshold(
        &candidates,
        context,
        slots.min(2),
        2,
        budget,
        o1_threshold,
    );
    for doc in picked {
        let parent = via.remove(&doc.id).unwrap_or_default();
        items.push(RecallResult::Linked(LinkedRecallItem {
            id: doc.id,
            text: doc.text,
            source: doc.source,
            pinned: doc.pinned,
            via: parent,
        }));
    }
    items
}

fn recipe_trigger(text: &str) -> &str {
    let Some(body) = text.trim().strip_prefix("recipe:") else {
        return "";
    };
    let Some(body) = body.trim_start().strip_prefix("when") else {
        return "";
    };
    if !body.starts_with(char::is_whitespace) {
        return "";
    }
    let body = body.trim_start();
    for (index, _) in body.match_indices(';') {
        let trigger = &body[..index];
        let tail = body[index + 1..].trim_start();
        let Some(tail) = tail.strip_prefix("instead") else {
            continue;
        };
        if !tail.starts_with(char::is_whitespace) {
            continue;
        }
        let Some(tail) = tail.trim_start().strip_prefix("of") else {
            continue;
        };
        if !tail.starts_with(char::is_whitespace) {
            continue;
        }
        if tail.trim_start().starts_with('`')
            && (2..=120).contains(&trigger.chars().count())
            && !trigger.contains('\n')
        {
            return trigger.trim();
        }
    }
    ""
}

fn normalized_key(text: &str) -> String {
    use sha1::{Digest, Sha1};
    format!("{:x}", Sha1::digest(text.as_bytes()))
}

/// Python str.splitlines() boundaries, including CRLF as a single boundary.
fn python_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if matches!(
            ch,
            '\n' | '\r'
                | '\x0b'
                | '\x0c'
                | '\x1c'
                | '\x1d'
                | '\x1e'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        ) {
            lines.push(&text[start..index]);
            start = index + ch.len_utf8();
            if ch == '\r' && chars.peek().is_some_and(|(_, next)| *next == '\n') {
                if let Some((next, _)) = chars.next() {
                    start = next + 1;
                }
            }
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

fn stem(token: &str) -> String {
    for suffix in ["ing", "ies", "ied", "ed", "es", "s"] {
        if token.ends_with(suffix) && token.len() - suffix.len() >= 3 {
            let mut base = token[..token.len() - suffix.len()].to_owned();
            if matches!(suffix, "ies" | "ied") {
                base.push('y');
            }
            return base;
        }
    }
    token.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recall_renderer_orders_procedures_then_chronology_and_labels_links_and_stale_dates() {
        let direct = |id: &str, kind: &str, ts: f64, triggered: bool, pinned: bool| {
            RecallResult::Direct(RecallItem {
                id: id.into(),
                text: id.into(),
                source: format!("note:{id}"),
                kind: kind.into(),
                ts,
                triggered,
                pinned,
            })
        };
        let items = vec![
            direct("recent", "semantic", 9_999_900.0, false, false),
            direct("old", "semantic", 1.0, false, false),
            direct("recipe", "procedural", 9_999_900.0, true, false),
            direct("procedure", "procedural", 1.0, false, true),
            RecallResult::Linked(LinkedRecallItem {
                id: "linked".into(),
                text: "artifact".into(),
                source: "note:linked".into(),
                pinned: false,
                via: "recipe".into(),
            }),
            direct("ledger", "episodic", 0.0, false, false),
        ];
        let text = render_block(&items, DEFAULT_RECALL_HEADER, 10_000_000.0).unwrap();
        let lines = text.lines().collect::<Vec<_>>();
        assert!(lines[1].contains("recipe"));
        assert!(lines[2].contains("procedure"));
        assert!(lines[3].contains("old [as of 1970-01-01]"));
        assert!(lines[4].contains("recent"));
        assert!(lines[5].contains("via link recipe"));
        assert!(lines[6].contains("ledger"));
        assert_eq!(lines.last().copied(), Some("</recalled>"));
        assert!(!lines[2].contains("as of"));
        assert_eq!(render_block(&[], "", f64::NAN).unwrap(), "");
        assert!(render_block(&items, " ", 0.0).is_err());
    }

    #[test]
    fn recall_renderer_stale_boundary_and_equal_timestamp_order_are_stable() {
        let make = |id: &str, ts| {
            RecallResult::Direct(RecallItem {
                id: id.into(),
                text: id.into(),
                source: "fixture".into(),
                kind: String::new(),
                ts,
                triggered: false,
                pinned: false,
            })
        };
        let items = vec![make("first", 1.0), make("second", 1.0)];
        let exact = render_block(&items, "custom memory", 1.0 + 30.0 * 86400.0).unwrap();
        assert!(!exact.contains("as of"));
        assert!(exact.find("first").unwrap() < exact.find("second").unwrap());
        assert!(exact.ends_with("</custom>"));
        assert!(render_block(&items, "custom memory", 2.0 + 30.0 * 86400.0)
            .unwrap()
            .contains("as of 1970-01-01"));
        assert!(
            render_block(&[make("negative", -0.5)], "custom", 4_000_000.0)
                .unwrap()
                .contains("as of 1969-12-31")
        );
    }

    #[test]
    fn one_hop_expansion_is_labelled_bounded_and_never_displaces_direct_results() {
        let atoms = (0..4)
            .map(|index| RecallDoc {
                id: format!("a{index}"),
                text: format!("billing provider observation {index}"),
                source: format!("s{index}"),
                ..Default::default()
            })
            .collect::<Vec<_>>();
        let mut calls = Vec::new();
        let results = recall_with_expansion(
            "billing",
            &atoms,
            &[],
            "",
            RecallLimits {
                max_items: 6,
                token_budget: 800,
            },
            Default::default(),
            |id| {
                calls.push(id.to_owned());
                Ok(vec![RecallDoc {
                    id: format!("linked-{id}"),
                    text: format!("reference artifact {id}"),
                    source: format!("linked-{id}"),
                    ..Default::default()
                }])
            },
        );
        let direct = recall("billing", &atoms, &[], "", 6, 800, Default::default());
        assert_eq!(
            results[..4],
            direct
                .into_iter()
                .map(RecallResult::Direct)
                .collect::<Vec<_>>()
        );
        assert_eq!(calls, vec!["a0", "a1", "a2"]);
        assert_eq!(results.len(), 6);
        assert!(
            matches!(&results[4],RecallResult::Linked(item) if item.id=="linked-a0"&&item.via=="a0")
        );
        let wire = serde_json::to_value(&results[4]).unwrap();
        assert!(wire.get("via").is_some());
        assert!(wire.get("kind").is_none());
        assert!(wire.get("ts").is_none());
        assert!(wire.get("triggered").is_none());
    }

    #[test]
    fn expansion_failure_budget_and_duplicate_top_neighbour_keep_direct_hits_only() {
        let atoms = vec![
            RecallDoc {
                id: "a".into(),
                text: "billing provider".into(),
                source: "a".into(),
                ..Default::default()
            },
            RecallDoc {
                id: "b".into(),
                text: "billing observations".into(),
                source: "b".into(),
                ..Default::default()
            },
        ];
        let direct = recall("billing", &atoms, &[], "", 6, 800, Default::default())
            .into_iter()
            .map(RecallResult::Direct)
            .collect::<Vec<_>>();
        let failed = recall_with_expansion(
            "billing",
            &atoms,
            &[],
            "",
            RecallLimits {
                max_items: 6,
                token_budget: 800,
            },
            Default::default(),
            |id| {
                if id == "b" {
                    return Err(std::io::Error::other("fixture"));
                }
                Ok(vec![RecallDoc {
                    id: "candidate".into(),
                    text: "linked artifact".into(),
                    ..Default::default()
                }])
            },
        );
        assert_eq!(failed, direct);
        let duplicate = recall_with_expansion(
            "billing",
            &atoms,
            &[],
            "",
            RecallLimits {
                max_items: 6,
                token_budget: 800,
            },
            Default::default(),
            |_| {
                Ok(vec![
                    atoms[0].clone(),
                    RecallDoc {
                        id: "second".into(),
                        text: "must not use second link".into(),
                        ..Default::default()
                    },
                ])
            },
        );
        assert_eq!(duplicate, direct);
        let mut calls = 0;
        recall_with_expansion(
            "billing",
            &atoms,
            &[],
            "",
            RecallLimits {
                max_items: 6,
                token_budget: 50,
            },
            Default::default(),
            |_| {
                calls += 1;
                Ok(vec![])
            },
        );
        assert_eq!(calls, 0);
    }

    #[test]
    fn tokenization_matches_paths_refs_stopwords_and_light_stems() {
        let tokens = tokenize("the quick foxes edit kern/memory.py and note:abc123 billing");
        assert!(!tokens.contains(&"the".into()));
        assert!(tokens.contains(&"kern/memory.py".into()));
        assert!(tokens.contains(&"note:abc123".into()) && tokens.contains(&"abc123".into()));
        assert!(tokens.contains(&"fox".into()) && tokens.contains(&"bill".into()));
    }

    #[test]
    fn token_boundaries_and_precomputed_cost_survive_context_normalization() {
        assert_eq!(
            tokenize("🎨Src/FILE.RS🦔Note:ABC-7βé▶ foxes or 東京"),
            ["src/file.rs", "note:abc-7", "abc-7", "foxes", "fox"]
        );
        let docs = [(
            RecallDoc {
                text: "Alpha and BETA".into(),
                tokens: vec!["zeta".into(), "zeta".into(), "kappa".into()],
                ..Default::default()
            },
            1.0,
        )];
        // Raw tokens set the price, even when two identical tokens share
        // a single frequency entry. The echo key comes from the body.
        assert!(filter_against_context(&docs, "other", 1, 1, 10).is_empty());
        assert_eq!(filter_against_context(&docs, "other", 1, 1, 11).len(), 1);
        assert!(filter_against_context(&docs, "the\r\nAlpha β beta", 1, 1, 11).is_empty());
    }

    #[test]
    fn bm25_search_applies_relevance_recency_importance_access_and_pin() {
        let mut index = Bm25Index::default();
        index.build(vec![
            RecallDoc {
                id: "old".into(),
                text: "kern memory design".into(),
                tokens: vec![],
                ts: 1000.0,
                source: "old".into(),
                ..RecallDoc::default()
            },
            RecallDoc {
                id: "new".into(),
                text: "kern memory design".into(),
                tokens: vec![],
                ts: 2000.0,
                source: "new".into(),
                ..RecallDoc::default()
            },
            RecallDoc {
                id: "pinned".into(),
                text: "kern memory".into(),
                tokens: vec![],
                pinned: true,
                ts: 0.0,
                source: "pin".into(),
                ..RecallDoc::default()
            },
        ]);
        let hits = index.search(
            "kern memory",
            RecallOptions {
                now: 2000.0,
                half_life_s: Some(100.0),
                ..RecallOptions::default()
            },
        );
        assert_eq!(hits[0].id, "pinned");
        assert!(hits.iter().any(|hit| hit.id == "new"));
    }

    #[test]
    fn anti_circular_filter_dedupes_caps_sources_and_budget() {
        let candidates = (0..5)
            .map(|index| {
                (
                    RecallDoc {
                        id: index.to_string(),
                        text: format!("unique fact number {index} here"),
                        source: "same".into(),
                        ..RecallDoc::default()
                    },
                    5.0,
                )
            })
            .collect::<Vec<_>>();
        assert!(filter_against_context(&candidates, "current context", 6, 2, 800).len() <= 2);
        let repeated = vec![(
            RecallDoc {
                id: "a".into(),
                text: "retry budget is 3".into(),
                source: "s".into(),
                ..RecallDoc::default()
            },
            5.0,
        )];
        assert!(filter_against_context(&repeated, "the retry budget is 3", 6, 2, 800).is_empty());
    }

    #[test]
    fn weighted_containment_and_unicode_line_boundaries_match_python_rules() {
        let docs = vec![(
            RecallDoc {
                id: "one".into(),
                text: "alpha beta gamma delta epsilon".into(),
                ..RecallDoc::default()
            },
            1.0,
        )];
        // 3/5 shared tokens, weighted against two rarer unseen terms, is below
        // the default threshold; an explicit lower threshold removes it.
        assert_eq!(
            filter_against_context(&docs, "alpha beta gamma", 6, 2, 800).len(),
            1
        );
        assert!(
            filter_against_context_with_threshold(&docs, "alpha beta gamma", 6, 2, 800, 0.45)
                .is_empty()
        );
        let exact = vec![(
            RecallDoc {
                text: "alpha beta".into(),
                ..RecallDoc::default()
            },
            1.0,
        )];
        assert!(
            filter_against_context(&exact, "prefix\u{2028}alpha beta\u{85}suffix", 6, 2, 800)
                .is_empty()
        );
        assert_eq!(python_lines("a\r\nb\nc\u{2028}"), vec!["a", "b", "c"]);
    }

    #[test]
    fn recall_keeps_duplicate_id_bodies_and_marks_recipe_triggers() {
        let docs = vec![
            RecallDoc {
                id: "same".into(),
                text: "irrelevant cooking".into(),
                ..RecallDoc::default()
            },
            RecallDoc {
                id: "same".into(),
                text: "provider billing".into(),
                ..RecallDoc::default()
            },
        ];
        let result = recall(
            "provider billing",
            &docs,
            &[],
            "",
            6,
            800,
            RecallOptions::default(),
        );
        assert_eq!(result[0].text, "provider billing");
        let docs = vec![RecallDoc {
            text: "recipe: when provider timeout; instead of `retry`, run `probe`;".into(),
            kind: "procedural".into(),
            ..RecallDoc::default()
        }];
        assert!(recall("timeout", &docs, &[], "", 6, 800, RecallOptions::default())[0].triggered);
    }

    #[test]
    fn default_kind_decay_map_matches_python_half_lives_and_invariants() {
        let map = default_kind_decay_map();
        assert_eq!(map.get("episodic").copied().flatten(), Some(72.0 * 3600.0));
        assert_eq!(map.get("semantic").copied().flatten(), Some(45.0 * 86400.0));
        // procedural/identity are invariants: present but mapped to None (never decay).
        assert_eq!(map.get("procedural").copied(), Some(None));
        assert_eq!(map.get("identity").copied(), Some(None));
        assert_eq!(map.len(), 4);
    }

    #[test]
    fn kind_decay_map_keeps_old_procedural_above_equally_relevant_semantic() {
        let mut index = Bm25Index::default();
        index.build(vec![
            RecallDoc {
                id: "proc".into(),
                text: "deployment retry limit".into(),
                ts: 1.0,
                kind: "procedural".into(),
                ..Default::default()
            },
            RecallDoc {
                id: "sem".into(),
                text: "deployment retry limit".into(),
                ts: 1.0,
                kind: "semantic".into(),
                ..Default::default()
            },
        ]);
        let options = RecallOptions {
            now: 400.0 * 86400.0,
            decay_map: default_kind_decay_map(),
            ..Default::default()
        };
        let hits = index.search("deployment retry", options);
        assert_eq!(hits[0].id, "proc");
    }

    #[test]
    fn decay_never_override_zero_half_life_and_optional_power_tail() {
        let mut index = Bm25Index::default();
        index.build(vec![RecallDoc {
            id: "old".into(),
            text: "distinctive deployment".into(),
            ts: 1.0,
            kind: "semantic".into(),
            ..RecallDoc::default()
        }]);
        let options = RecallOptions {
            now: 400.0 * 86400.0,
            half_life_s: Some(86400.0),
            ..RecallOptions::default()
        };
        let base = index.search("deployment", options.clone())[0].score;
        assert!(
            index.search(
                "deployment",
                RecallOptions {
                    power_law: true,
                    ..options.clone()
                }
            )[0]
            .score
                > base
        );
        let never = RecallOptions {
            decay_map: HashMap::from([("semantic".into(), None)]),
            ..options.clone()
        };
        let fresh = RecallOptions {
            now: 1.0,
            ..never.clone()
        };
        assert_eq!(
            index.search("deployment", never)[0].score,
            index.search("deployment", fresh)[0].score
        );
        index.docs[0].half_life_s = Some(0.0);
        assert!(index.search("deployment", options)[0].score.is_finite());
    }

    // ---- S8/D23: O1 distinctive-token length is CHARACTERS (Python len()) ----

    #[test]
    fn o1_distinctive_token_length_is_characters_not_bytes() {
        // (a) The RED case: Python drops; byte-length Rust keeps. 日本語 is
        // 3 CHARACTERS / 9 BYTES, so it must NOT be distinctive; the echo
        // branch then drops the doc (distinctive = [artifact-42] all visible,
        // 2/3 of the token set visible >= half).
        let superset = vec![(
            RecallDoc {
                id: "d23-superset".into(),
                text: "candidate one".into(),
                tokens: vec!["artifact-42".into(), "日本語".into(), "alpha".into()],
                source: "manual:t".into(),
                ..RecallDoc::default()
            },
            1.0,
        )];
        assert!(
            filter_against_context(&superset, "artifact-42 alpha", 6, 2, 800).is_empty(),
            "D23: 日本語 is 3 CHARACTERS (not distinctive); the echo must be dropped"
        );

        // (b) Both keep; kills "discard non-ASCII tokens from the O1 token set"
        // (dropping 日本語 raises the IDF ratio to 1.0 and wrongly drops this).
        let idf = vec![(
            RecallDoc {
                id: "d23-idf".into(),
                text: "candidate four".into(),
                tokens: vec!["日本語".into(), "gamma".into(), "delta".into()],
                source: "manual:t".into(),
                ..RecallDoc::default()
            },
            1.0,
        )];
        assert_eq!(
            filter_against_context(&idf, "gamma delta", 6, 2, 800)[0].id,
            "d23-idf"
        );

        // (c) No-divergence control: both keep.
        let invisible = vec![(
            RecallDoc {
                id: "d23-invisible".into(),
                text: "candidate two".into(),
                tokens: vec![
                    "日本語".into(),
                    "alpha".into(),
                    "beta".into(),
                    "gamma".into(),
                    "delta".into(),
                ],
                source: "manual:t".into(),
                ..RecallDoc::default()
            },
            1.0,
        )];
        assert_eq!(
            filter_against_context(&invisible, "gamma delta", 6, 2, 800)[0].id,
            "d23-invisible"
        );

        // (d) ASCII control: both drop.
        let ascii = vec![(
            RecallDoc {
                id: "d23-ascii".into(),
                text: "candidate three".into(),
                tokens: vec!["artifact-42".into(), "alpha".into(), "other".into()],
                source: "manual:t".into(),
                ..RecallDoc::default()
            },
            1.0,
        )];
        assert!(filter_against_context(&ascii, "artifact-42 alpha", 6, 2, 800).is_empty());
    }

    #[test]
    fn o1_key_contains_branch_matches_python_sha1_digest() {
        // The key branch is LIVE only when the context carries the sha1 hex
        // token (fixture case_key_in_context_blob_drops).
        let key = "4b455f5a37dad299ca6f34a3de892643d7e234e7"; // sha1("candidate one")
        let doc = RecallDoc {
            id: "d23-key".into(),
            text: "candidate one".into(),
            source: "manual:t".into(),
            ..RecallDoc::default()
        };
        let context = format!("seed {key} tail");
        assert!(filter_against_context(&[(doc, 1.0)], &context, 6, 2, 800).is_empty());
        assert_eq!(key.len(), 40); // ASCII by construction; chars == bytes
    }

    // ---- S8/D24: non-finite recall `ts` renders like Python (guard deleted) ----

    fn recall_item(id: &str, ts: f64) -> RecallResult {
        RecallResult::Direct(RecallItem {
            id: id.into(),
            text: format!("fact {id}"),
            source: "manual:t".into(),
            pinned: false,
            kind: "semantic".into(),
            ts,
            triggered: false,
        })
    }

    #[test]
    fn recall_render_matches_python_for_nan_and_positive_infinity() {
        // Exact oracle blocks (fixtures/context-memory/residual_low_v1/
        // cases.json D24_non_finite_ts.render_block_direct, now = 1.7e9).
        let now = 1_700_000_000.0;
        assert_eq!(
            render_block(&[recall_item("nan", f64::NAN)], DEFAULT_RECALL_HEADER, now).unwrap(),
            "<recalled memory (deterministic)>\n- [manual:t] [semantic] fact nan\n</recalled>"
        );
        assert_eq!(
            render_block(
                &[recall_item("posinf", f64::INFINITY)],
                DEFAULT_RECALL_HEADER,
                now
            )
            .unwrap(),
            "<recalled memory (deterministic)>\n- [manual:t] [semantic] fact posinf\n</recalled>"
        );
        assert_eq!(
            render_block(
                &[recall_item("nan", f64::NAN), recall_item("finite", 1.0)],
                DEFAULT_RECALL_HEADER,
                now
            )
            .unwrap(),
            "<recalled memory (deterministic)>\n- [manual:t] [semantic] fact nan\n\
             - [manual:t] [semantic] fact finite [as of 1970-01-01]\n</recalled>"
        );
        assert_eq!(
            render_block(
                &[recall_item("finite", 1.0), recall_item("posinf", f64::INFINITY)],
                DEFAULT_RECALL_HEADER,
                now
            )
            .unwrap(),
            "<recalled memory (deterministic)>\n- [manual:t] [semantic] fact finite [as of 1970-01-01]\n\
             - [manual:t] [semantic] fact posinf\n</recalled>"
        );
    }

    #[test]
    fn recall_render_keeps_negative_infinity_fail_open() {
        // Python `time.gmtime(-Inf)` raises OverflowError -> the injector fails
        // open. Rust reaches the same macro outcome through the i64/chrono
        // range guard (this test passes before AND after D24 by design: it
        // pins the fail-open half, not the deleted guard).
        let now = 1_700_000_000.0;
        let err = render_block(
            &[recall_item("neginf", f64::NEG_INFINITY)],
            DEFAULT_RECALL_HEADER,
            now,
        )
        .expect_err("Python gmtime raises on -Inf");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        // A mixed block containing -Inf also fails as a whole (Python: the
        // render raises mid-way, so the injector loses the block).
        assert!(render_block(
            &[
                recall_item("neginf", f64::NEG_INFINITY),
                recall_item("finite", 1.0)
            ],
            DEFAULT_RECALL_HEADER,
            now
        )
        .is_err());
    }

    #[test]
    fn recall_render_clock_gate_remains_finite_only() {
        // The D21 purity gate must survive the D24 fix: do not "fix" a
        // non-finite item timestamp by deleting the clock gate.
        for now in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(
                render_block(&[recall_item("x", 1.0)], DEFAULT_RECALL_HEADER, now).is_err(),
                "the D21 purity gate must survive the D24 fix"
            );
        }
    }

    // ---- S9/D17: recall tuning seams ----

    const D17_RECALL_TUNING: &str =
        include_str!("../../../../fixtures/context-memory/recall_tuning_v1/cases.json");

    /// The Python oracle (`memory/kind_decay_map` + `filter_against_context`,
    /// fixture `recall_tuning_v1`) pins the O1 threshold arms exactly. The
    /// fixture's `inf` row says CHOSEN (Python `float('inf')` parses; the
    /// `present/total >= float('inf')` comparison is false, so the candidate
    /// is kept — the plan prose's "inf drops" contradicts its own oracle and
    /// loses here).
    #[test]
    fn recall_o1_threshold_primitive_matches_python_oracle() {
        let fixture: serde_json::Value = serde_json::from_str(D17_RECALL_TUNING).unwrap();
        let o1 = &fixture["o1"];
        let context = o1["context"].as_str().unwrap();
        let candidate_text = o1["candidate_text"].as_str().unwrap();
        let candidate = RecallDoc {
            id: "cand".into(),
            text: candidate_text.into(),
            tokens: tokenize(candidate_text),
            source: "e:1".into(),
            ..RecallDoc::default()
        };
        // [0.6, 0.8, 0.99, 0.1, NaN, +Inf]: the fixture ratio 0.7162089270041655
        // drops at 0.6/0.1 and keeps at 0.8/0.99; NaN and +Inf are BOTH lenient
        // (comparisons false) and keep. A clamped/repaired threshold (nan/inf
        // -> 0.6) would drop both and is the D17-M6 mutation.
        let flags: Vec<usize> = [0.6, 0.8, 0.99, 0.1, f64::NAN, f64::INFINITY]
            .into_iter()
            .map(|threshold| {
                filter_against_context_with_threshold(
                    &[(candidate.clone(), 1.0)],
                    context,
                    6,
                    2,
                    800,
                    threshold,
                )
                .len()
            })
            .collect();
        assert_eq!(flags, vec![0, 1, 1, 0, 1, 1]);
        // The 0.6 wrapper stays for existing callers (and the Known slot).
        assert!(filter_against_context(&[(candidate.clone(), 1.0)], context, 6, 2, 800).is_empty());
        // The distinctive-token rule must not be bypassed at ANY threshold.
        let echo_context = o1["distinctive_rule"]["context"].as_str().unwrap();
        let new_fact = RecallDoc {
            id: "new_fact".into(),
            text: "decided to delete build/deploy.py".into(),
            tokens: tokenize("decided to delete build/deploy.py"),
            source: "e:2".into(),
            ..RecallDoc::default()
        };
        let pure_echo = RecallDoc {
            id: "pure_echo".into(),
            text: "build/deploy.py works".into(),
            tokens: tokenize("build/deploy.py works"),
            source: "e:3".into(),
            ..RecallDoc::default()
        };
        for threshold in [0.6, 1e9] {
            assert_eq!(
                filter_against_context_with_threshold(
                    &[(new_fact.clone(), 1.0)],
                    echo_context,
                    6,
                    2,
                    800,
                    threshold
                )
                .len(),
                1,
                "new_fact survives at threshold {threshold}"
            );
            assert!(
                filter_against_context_with_threshold(
                    &[(pure_echo.clone(), 1.0)],
                    echo_context,
                    6,
                    2,
                    800,
                    threshold
                )
                .is_empty(),
                "pure_echo is dropped at threshold {threshold}"
            );
        }
    }

    /// Every `decay.cases` row of the fixture: build the oracle docs, resolve
    /// the knobs with the F6 parse table (the pairing: `float(env or '0.5')`
    /// for beta wraps BOTH knobs, so an invalid beta resets power too), and
    /// assert the exact ranked order and each score within 1e-12 relative.
    #[test]
    fn recall_decay_fixture_matches_python_scores_and_order() {
        let fixture: serde_json::Value = serde_json::from_str(D17_RECALL_TUNING).unwrap();
        let docs: Vec<RecallDoc> =
            serde_json::from_value(fixture["decay"]["docs"].clone()).unwrap();
        let now = fixture["now"].as_f64().unwrap();
        let cases = fixture["decay"]["cases"].as_object().unwrap();
        for (label, case) in cases {
            let decay_map: HashMap<String, Option<f64>> = case["decay_map"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(key, value)| (key.clone(), value.as_f64()))
                .collect();
            let env = case["env"].as_object().unwrap();
            // Python `float(env or '0.5')` inside ONE try covering both knobs:
            // an invalid beta resets power_law to false AND beta to 0.5.
            let (power_law, decay_beta) = match env.get("KEPIK_DECAY_BETA").and_then(|v| v.as_str())
            {
                Some(raw) => match raw.parse::<f64>() {
                    Ok(beta) => (
                        matches!(
                            env.get("KEPIK_DECAY_POWER")
                                .and_then(|v| v.as_str())
                                .unwrap_or("0")
                                .trim()
                                .to_ascii_lowercase()
                                .as_str(),
                            "1" | "true" | "yes" | "on"
                        ),
                        beta,
                    ),
                    Err(_) => (false, 0.5),
                },
                None => (
                    matches!(
                        env.get("KEPIK_DECAY_POWER")
                            .and_then(|v| v.as_str())
                            .unwrap_or("0")
                            .trim()
                            .to_ascii_lowercase()
                            .as_str(),
                        "1" | "true" | "yes" | "on"
                    ),
                    0.5,
                ),
            };
            let mut index = Bm25Index::default();
            index.build(docs.clone());
            let hits = index.search(
                "deployment retry",
                RecallOptions {
                    now,
                    decay_map,
                    power_law,
                    decay_beta,
                    ..RecallOptions::default()
                },
            );
            let ids: Vec<&str> = hits.iter().map(|hit| hit.id.as_str()).collect();
            let expected: Vec<String> = case["order"]
                .as_array()
                .unwrap()
                .iter()
                .map(|id| id.as_str().unwrap().to_owned())
                .collect();
            let expected_refs: Vec<&str> = expected.iter().map(String::as_str).collect();
            assert_eq!(ids, expected_refs, "{label}: ranked order");
            for hit in &hits {
                let expected_score = case["scores"][&hit.id].as_f64().unwrap();
                let relative = (hit.score - expected_score).abs() / expected_score.abs();
                assert!(
                    relative <= 1e-12,
                    "{label}/{}: {:.17} vs oracle {:.17}",
                    hit.id,
                    hit.score,
                    expected_score
                );
            }
        }
    }

    /// Python `d.kind and d.kind in decay_map` (`recall.py:293`): an EMPTY kind
    /// must follow the uniform `half_life_s` even when the map carries an `""`
    /// key mapped to None (never decay). Reachable through the public
    /// primitives (the probe can pass an `""` map key; the wired store never
    /// produces an empty kind — `recall_atom_doc` defaults it to "semantic").
    #[test]
    fn decay_map_kind_lookup_requires_a_truthy_kind() {
        let mut index = Bm25Index::default();
        index.build(vec![RecallDoc {
            id: "empty_kind".into(),
            text: "deployment retry marker".into(),
            ts: 100.0,
            kind: String::new(),
            ..RecallDoc::default()
        }]);
        let now = 100.0 + 86400.0;
        let with_empty_key = index.search(
            "deployment retry",
            RecallOptions {
                now,
                half_life_s: Some(86400.0),
                decay_map: HashMap::from([(String::new(), None)]),
                ..RecallOptions::default()
            },
        );
        let without_key = index.search(
            "deployment retry",
            RecallOptions {
                now,
                half_life_s: Some(86400.0),
                ..RecallOptions::default()
            },
        );
        assert_eq!(
            with_empty_key[0].score, without_key[0].score,
            "an empty kind follows the uniform half-life, never the \"\" map entry"
        );
    }
}

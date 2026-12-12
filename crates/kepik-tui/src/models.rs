//! Model catalog state and filtering for the picker surface.
//!
//! The daemon owns discovery and selection. This module only holds the bounded
//! snapshot it returned, the local filter query, and the cursor. Nothing here
//! reads provider configuration, sessions, journals, or files.

use serde_json::Value;

/// A bounded display catalog. The daemon may return hundreds of ids; the
/// picker filters them locally, so the bound only protects the client.
pub(crate) const MAX_MODEL_ENTRIES: usize = 512;
pub(crate) const MAX_MODEL_QUERY_CHARS: usize = 64;
pub(crate) const MAX_MODEL_DETAIL_CHARS: usize = 160;

/// Where the visible catalog came from. Shown verbatim in the picker header so
/// an offline list is never mistaken for a live provider answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CatalogSource {
    /// A catalog request is in flight and no snapshot exists yet.
    Loading,
    /// The daemon fetched the live provider catalog.
    Provider,
    /// The daemon attempted a provider fetch and fell back to known ids.
    Offline,
    /// No provider endpoint is configured; only known/session ids exist.
    KnownOnly,
}

impl CatalogSource {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Provider => "live",
            Self::Offline => "offline",
            Self::KnownOnly => "known",
        }
    }

    pub(crate) fn is_degraded(self) -> bool {
        matches!(self, Self::Offline | Self::KnownOnly)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModelEntry {
    pub(crate) id: String,
    pub(crate) context_length: Option<u64>,
    pub(crate) max_output_tokens: Option<u64>,
    /// Lowercased id, precomputed so filtering stays allocation-free per key.
    search: String,
}

impl ModelEntry {
    fn new(
        id: String,
        context_length: Option<u64>,
        max_output_tokens: Option<u64>,
    ) -> Option<Self> {
        if id.is_empty()
            || id.trim() != id
            || id.chars().count() > 200
            || id.chars().any(char::is_control)
        {
            return None;
        }
        let search = search_key(&id);
        Some(Self {
            id,
            context_length,
            max_output_tokens,
            search,
        })
    }

    /// Compact capacity label for the picker's detail column.
    pub(crate) fn capacity_label(&self) -> Option<String> {
        let context = self.context_length?;
        if context == 0 {
            return None;
        }
        if context >= 1_000_000 {
            // Round to the nearest tenth-million, ties to even, without a
            // lossy u64 -> f64 conversion or overflowing the token count.
            let tenths = context / 100_000;
            let remainder = context % 100_000;
            let round_up = remainder > 50_000 || (remainder == 50_000 && tenths % 2 == 1);
            let rounded = tenths + u64::from(round_up);
            Some(format!("{}.{:01}M ctx", rounded / 10, rounded % 10))
        } else if context >= 1_000 {
            Some(format!("{}k ctx", context / 1_000))
        } else {
            Some(format!("{context} ctx"))
        }
    }
}

/// Use the same Unicode lowercase mapping for ids and queries, without
/// changing the exact id sent back to the daemon.
fn search_key(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}

/// Ranking mirrors the slash palette: prefix beats substring beats
/// subsequence, so typing `op5` finds `claude-opus-5` but `opus` ranks its
/// direct matches first.
fn match_rank(search: &str, query: &str) -> Option<u8> {
    if query.is_empty() {
        return Some(0);
    }
    if search.starts_with(query) {
        return Some(0);
    }
    if search.contains(query) {
        return Some(1);
    }
    let mut query_chars = query.chars();
    let mut next = query_chars.next();
    for character in search.chars() {
        if Some(character) == next {
            next = query_chars.next();
            if next.is_none() {
                return Some(2);
            }
        }
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModelPicker {
    entries: Vec<ModelEntry>,
    /// Indices into `entries`, ranked and filtered for the current query.
    visible: Vec<usize>,
    pub(crate) query: String,
    /// Index into `visible`, not `entries`.
    pub(crate) selected: usize,
    pub(crate) current: Option<String>,
    pub(crate) source: CatalogSource,
    pub(crate) detail: Option<String>,
    /// Model id waiting for a daemon acknowledgement, if any.
    pub(crate) applying: Option<String>,
}

impl ModelPicker {
    pub(crate) fn loading(current: Option<&str>) -> Self {
        let mut picker = Self {
            entries: Vec::new(),
            visible: Vec::new(),
            query: String::new(),
            selected: 0,
            current: current.map(str::to_owned),
            source: CatalogSource::Loading,
            detail: None,
            applying: None,
        };
        picker.recompute();
        picker
    }

    /// Replace the snapshot. A refresh keeps the selected id if it survives;
    /// the initial load jumps to the session's current model.
    pub(crate) fn set_catalog(
        &mut self,
        entries: Vec<ModelEntry>,
        source: CatalogSource,
        detail: Option<String>,
    ) {
        let previous = self.selected_entry().map(|entry| entry.id.clone());
        self.entries = entries.into_iter().take(MAX_MODEL_ENTRIES).collect();
        // The matching current id is first. Break lowercase ties by exact id
        // so distinct selectable targets do not move when wire order changes.
        let current = self.current.as_deref();
        self.entries.sort_unstable_by(|left, right| {
            let left_current = current == Some(left.id.as_str());
            let right_current = current == Some(right.id.as_str());
            right_current
                .cmp(&left_current)
                .then_with(|| left.search.cmp(&right.search))
                .then_with(|| left.id.cmp(&right.id))
        });
        self.source = source;
        self.detail = detail.map(|detail| bounded_detail(&detail));
        self.recompute();
        if let Some(previous) = previous
            .filter(|previous| self.entries.iter().any(|entry| &entry.id == previous))
            .or_else(|| {
                self.current
                    .as_ref()
                    .filter(|current| self.entries.iter().any(|entry| &entry.id == *current))
                    .cloned()
            })
        {
            if let Some(visible) = self.visible_position(&previous) {
                self.selected = visible;
            }
        }
    }

    /// Keep the current snapshot visible while a refresh is in flight.
    pub(crate) fn begin_refresh(&mut self) {
        if self.entries.is_empty() {
            self.source = CatalogSource::Loading;
        }
        self.detail = None;
    }

    pub(crate) fn entries(&self) -> &[ModelEntry] {
        &self.entries
    }

    pub(crate) fn visible_len(&self) -> usize {
        self.visible.len()
    }

    pub(crate) fn is_filtering(&self) -> bool {
        !self.query.is_empty()
    }

    pub(crate) fn visible_entries(&self) -> impl Iterator<Item = &ModelEntry> {
        self.visible
            .iter()
            .filter_map(|index| self.entries.get(*index))
    }

    pub(crate) fn selected_entry(&self) -> Option<&ModelEntry> {
        self.visible
            .get(self.selected)
            .and_then(|index| self.entries.get(*index))
    }

    pub(crate) fn move_up(&mut self) {
        self.selected = if self.selected == 0 || self.selected >= self.visible.len() {
            self.last_visible_index()
        } else {
            self.selected - 1
        };
    }

    pub(crate) fn move_down(&mut self) {
        self.selected = if self.selected >= self.last_visible_index() {
            0
        } else {
            self.selected + 1
        };
    }

    pub(crate) fn page_up(&mut self, page: usize) {
        self.selected = self
            .selected
            .min(self.last_visible_index())
            .saturating_sub(page.max(1));
    }

    pub(crate) fn page_down(&mut self, page: usize) {
        self.selected = self
            .selected
            .saturating_add(page.max(1))
            .min(self.last_visible_index());
    }

    pub(crate) fn home(&mut self) {
        self.selected = 0;
    }

    pub(crate) fn end(&mut self) {
        self.selected = self.last_visible_index();
    }

    fn last_visible_index(&self) -> usize {
        self.visible.len().saturating_sub(1)
    }

    /// Append one printable filter character. Control characters never enter
    /// the query, and the query is bounded in characters, not bytes.
    pub(crate) fn push_query_char(&mut self, character: char) {
        if character.is_control() || self.query.chars().count() >= MAX_MODEL_QUERY_CHARS {
            return;
        }
        self.query.push(character);
        self.selected = 0;
        self.recompute();
    }

    pub(crate) fn backspace_query(&mut self) {
        if self.query.pop().is_some() {
            self.selected = 0;
            self.recompute();
        }
    }

    pub(crate) fn clear_query(&mut self) {
        if !self.query.is_empty() {
            self.query.clear();
            self.selected = 0;
            self.recompute();
        }
    }

    pub(crate) fn sync_current(&mut self, current: Option<&str>) {
        self.current = current.map(str::to_owned);
    }

    /// Mark a selected id as waiting for the daemon acknowledgement. The
    /// picker stays open until a correlated positive fact arrives.
    pub(crate) fn mark_applying(&mut self, id: String) {
        self.applying = Some(id);
        self.detail = None;
    }

    pub(crate) fn clear_applying(&mut self) {
        self.applying = None;
    }

    /// Attach a bounded, control-free presentation detail.
    pub(crate) fn set_detail(&mut self, detail: impl Into<String>) {
        self.detail = Some(bounded_detail(&detail.into()));
    }

    /// Record a catalog request failure. Without a prior snapshot the picker
    /// must stop claiming it is still loading.
    pub(crate) fn fail(&mut self, detail: impl Into<String>) {
        if self.entries.is_empty() {
            self.source = CatalogSource::Offline;
        }
        self.set_detail(detail);
    }

    fn recompute(&mut self) {
        let query = search_key(&self.query);
        let mut ranked = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                match_rank(&entry.search, &query).map(|rank| (rank, index))
            })
            .collect::<Vec<_>>();
        ranked.sort_by_key(|(rank, index)| (*rank, *index));
        self.visible = ranked.into_iter().map(|(_, index)| index).collect();
        self.selected = self.selected.min(self.visible.len().saturating_sub(1));
    }

    fn visible_position(&self, id: &str) -> Option<usize> {
        self.visible
            .iter()
            .position(|index| self.entries.get(*index).is_some_and(|entry| entry.id == id))
    }
}

fn bounded_detail(detail: &str) -> String {
    detail
        .chars()
        .filter(|character| !character.is_control())
        .take(MAX_MODEL_DETAIL_CHARS)
        .collect()
}

fn optional_limit(value: Option<&Value>) -> Option<u64> {
    value.and_then(Value::as_u64).filter(|value| *value > 0)
}

fn first_positive_limit(primary: Option<&Value>, fallback: Option<&Value>) -> Option<u64> {
    optional_limit(primary).or_else(|| optional_limit(fallback))
}

/// Parse the daemon's `models` result into a bounded, deduplicated snapshot.
/// Accepts both the enriched object form and the legacy string form.
pub(crate) fn parse_catalog(result: &Value) -> (Vec<ModelEntry>, CatalogSource, Option<String>) {
    let source = match (
        result.get("source").and_then(Value::as_str),
        result.get("network_probed").and_then(Value::as_bool),
    ) {
        (Some("provider"), _) => CatalogSource::Provider,
        (Some("session_metadata"), Some(true)) => CatalogSource::Offline,
        _ => CatalogSource::KnownOnly,
    };
    let detail = result
        .get("detail")
        .and_then(Value::as_str)
        .filter(|detail| !detail.trim().is_empty())
        .map(bounded_detail);

    let mut entries: Vec<ModelEntry> = Vec::new();
    let Some(models) = result.get("models").and_then(Value::as_array) else {
        return (entries, source, detail);
    };
    for model in models {
        let (id, context_length, max_output_tokens) = match model {
            Value::String(id) => (id.as_str(), None, None),
            Value::Object(object) => {
                let Some(id) = object.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let limits = object.get("limit");
                let context = first_positive_limit(
                    object.get("context_length"),
                    limits.and_then(|limit| limit.get("context")),
                );
                let output = first_positive_limit(
                    object.get("max_output_tokens"),
                    limits.and_then(|limit| limit.get("output")),
                );
                (id, context, output)
            }
            _ => continue,
        };
        let Some(entry) = ModelEntry::new(id.to_owned(), context_length, max_output_tokens) else {
            continue;
        };
        if entries.iter().any(|known| known.id == entry.id) {
            continue;
        }
        entries.push(entry);
        if entries.len() == MAX_MODEL_ENTRIES {
            break;
        }
    }
    (entries, source, detail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ids(picker: &ModelPicker) -> Vec<String> {
        picker
            .visible_entries()
            .map(|entry| entry.id.clone())
            .collect()
    }

    fn entry(id: &str, context: Option<u64>) -> ModelEntry {
        ModelEntry::new(id.into(), context, None).unwrap()
    }

    #[test]
    fn catalog_parses_objects_strings_limits_and_rejects_unsafe_ids() {
        let result = json!({
            "source": "provider",
            "network_probed": true,
            "models": [
                {"id": "alpha", "context_length": 131072, "max_output_tokens": 8192},
                {"id": "beta", "limit": {"context": 1048576, "output": 32768}},
                "gamma",
                {"id": "bad\nid"},
                {"id": ""},
                "alpha",
                null
            ]
        });
        let (entries, source, detail) = parse_catalog(&result);
        assert_eq!(source, CatalogSource::Provider);
        assert!(detail.is_none());
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].context_length, Some(131072));
        assert_eq!(entries[1].context_length, Some(1_048_576));
        assert_eq!(entries[1].max_output_tokens, Some(32_768));
        assert_eq!(entries[2].id, "gamma");
    }

    #[test]
    fn catalog_classifies_offline_and_known_only_sources() {
        let offline =
            json!({"source": "session_metadata", "network_probed": true, "models": ["a"]});
        assert_eq!(parse_catalog(&offline).1, CatalogSource::Offline);
        let known = json!({"source": "session_metadata", "network_probed": false, "models": ["a"]});
        assert_eq!(parse_catalog(&known).1, CatalogSource::KnownOnly);
    }

    #[test]
    fn filter_ranks_prefix_then_substring_then_subsequence() {
        let mut picker = ModelPicker::loading(Some("claude-opus-5"));
        picker.set_catalog(
            vec![
                entry("gpt-6-astra", None),
                entry("claude-opus-5", Some(200_000)),
                entry("claude-opus-5-mini", None),
                entry("auto-claude", None),
                entry("opus", None),
            ],
            CatalogSource::Provider,
            None,
        );
        assert_eq!(picker.selected_entry().unwrap().id, "claude-opus-5");
        for character in "opus".chars() {
            picker.push_query_char(character);
        }
        assert_eq!(
            ids(&picker),
            vec!["opus", "claude-opus-5", "claude-opus-5-mini"]
        );
        assert_eq!(picker.selected_entry().unwrap().id, "opus");
        picker.clear_query();
        for character in "op5".chars() {
            picker.push_query_char(character);
        }
        assert_eq!(ids(&picker), vec!["claude-opus-5", "claude-opus-5-mini"]);
    }

    #[test]
    fn filter_is_ascii_case_insensitive_and_bounded() {
        let mut picker = ModelPicker::loading(None);
        picker.set_catalog(
            vec![entry("Claude-Opus-5", None)],
            CatalogSource::Provider,
            None,
        );
        for character in "OPUS".chars() {
            picker.push_query_char(character);
        }
        assert_eq!(ids(&picker), vec!["Claude-Opus-5"]);
        for _ in 0..(MAX_MODEL_QUERY_CHARS + 10) {
            picker.push_query_char('x');
        }
        assert_eq!(picker.query.chars().count(), MAX_MODEL_QUERY_CHARS);
        for _ in 0..MAX_MODEL_QUERY_CHARS {
            picker.backspace_query();
        }
        assert!(picker.query.is_empty());
    }

    #[test]
    fn selection_wraps_and_survives_catalog_refresh_by_id() {
        let mut picker = ModelPicker::loading(None);
        picker.set_catalog(
            vec![entry("a", None), entry("b", None), entry("c", None)],
            CatalogSource::Provider,
            None,
        );
        picker.move_up();
        assert_eq!(picker.selected_entry().unwrap().id, "c");
        picker.move_down();
        assert_eq!(picker.selected_entry().unwrap().id, "a");
        picker.set_catalog(
            vec![entry("c", None), entry("a", None)],
            CatalogSource::Provider,
            None,
        );
        assert_eq!(picker.selected_entry().unwrap().id, "a");
    }

    #[test]
    fn parse_catalog_uses_positive_primary_limits_before_nested_fallbacks() {
        let result = json!({
            "models": [
                {
                    "id": "zero-primary",
                    "context_length": 0,
                    "max_output_tokens": 0,
                    "limit": {"context": 128000, "output": 8192}
                },
                {
                    "id": "invalid-primary",
                    "context_length": -1,
                    "max_output_tokens": "unknown",
                    "limit": {"context": 64000, "output": 4096}
                }
            ]
        });
        let (entries, _, _) = parse_catalog(&result);
        assert_eq!(entries[0].context_length, Some(128_000));
        assert_eq!(entries[0].max_output_tokens, Some(8_192));
        assert_eq!(entries[1].context_length, Some(64_000));
        assert_eq!(entries[1].max_output_tokens, Some(4_096));
    }

    #[test]
    fn unicode_filtering_is_case_insensitive() {
        let mut picker = ModelPicker::loading(None);
        picker.set_catalog(
            vec![entry("MÉLANGE", None), entry("other", None)],
            CatalogSource::Provider,
            None,
        );
        for character in "mélange".chars() {
            picker.push_query_char(character);
        }
        assert_eq!(ids(&picker), vec!["MÉLANGE"]);
    }

    #[test]
    fn catalog_order_is_total_and_deterministic_for_case_variants() {
        let mut picker = ModelPicker::loading(None);
        picker.set_catalog(
            vec![
                entry("alpha", None),
                entry("Alpha", None),
                entry("ALPHA", None),
            ],
            CatalogSource::Provider,
            None,
        );
        assert_eq!(ids(&picker), vec!["ALPHA", "Alpha", "alpha"]);
    }

    #[test]
    fn selection_methods_restore_invariants_from_out_of_range_state() {
        let mut picker = ModelPicker::loading(None);
        picker.set_catalog(
            vec![entry("a", None), entry("b", None), entry("c", None)],
            CatalogSource::Provider,
            None,
        );
        picker.selected = usize::MAX;
        picker.move_up();
        assert!(picker.selected < picker.visible_len());
        picker.selected = usize::MAX;
        picker.move_down();
        assert!(picker.selected < picker.visible_len());
    }

    #[test]
    fn page_navigation_clamps_at_both_ends_for_any_page_size() {
        let mut picker = ModelPicker::loading(None);
        picker.page_down(usize::MAX);
        assert_eq!(picker.selected_entry(), None);
        picker.set_catalog(
            vec![entry("a", None), entry("b", None), entry("c", None)],
            CatalogSource::Provider,
            None,
        );
        picker.page_down(0);
        assert_eq!(picker.selected_entry().unwrap().id, "b");
        picker.page_down(usize::MAX);
        assert_eq!(picker.selected_entry().unwrap().id, "c");
        picker.page_up(usize::MAX);
        assert_eq!(picker.selected_entry().unwrap().id, "a");
    }

    #[test]
    fn catalog_wire_decode_preserves_exact_ids_and_positive_u64_boundaries() {
        let id_at_bound = "é".repeat(200);
        let mut models = vec![
            json!({"id": id_at_bound, "context_length": u64::MAX, "max_output_tokens": 1}),
            json!({"id": id_at_bound, "context_length": 42}),
            json!("é".repeat(201)),
        ];
        models.extend((0..MAX_MODEL_ENTRIES).map(|i| json!(format!("model-{i}"))));
        let wire = serde_json::to_string(&json!({
            "source": "provider",
            "network_probed": false,
            "cached": true,
            "models": models,
            "detail": format!("\n{}", "é".repeat(MAX_MODEL_DETAIL_CHARS + 1)),
        }))
        .unwrap();
        let (entries, source, detail) = parse_catalog(&serde_json::from_str(&wire).unwrap());
        assert_eq!(entries.len(), MAX_MODEL_ENTRIES);
        assert_eq!(entries[0].id, id_at_bound);
        assert_eq!(entries[0].context_length, Some(u64::MAX));
        assert_eq!(entries[0].max_output_tokens, Some(1));
        assert_eq!(
            entries.last().unwrap().id,
            format!("model-{}", MAX_MODEL_ENTRIES - 2)
        );
        assert_eq!(source, CatalogSource::Provider);
        assert_eq!(detail.unwrap(), "é".repeat(MAX_MODEL_DETAIL_CHARS));
    }

    #[test]
    fn loading_and_refresh_preserve_snapshot_and_applying_lifecycle() {
        let mut picker = ModelPicker::loading(Some("b"));
        assert_eq!(picker.source, CatalogSource::Loading);
        assert_eq!(picker.selected, 0);
        assert_eq!(picker.selected_entry(), None);
        assert!(picker.query.is_empty());
        assert_eq!(picker.current.as_deref(), Some("b"));
        picker.fail("\nfailed\t");
        assert_eq!(picker.source, CatalogSource::Offline);
        assert_eq!(picker.detail.as_deref(), Some("failed"));
        picker.begin_refresh();
        assert_eq!(picker.source, CatalogSource::Loading);
        assert!(picker.detail.is_none());
        picker.set_catalog(
            vec![entry("a", None), entry("b", None)],
            CatalogSource::Provider,
            None,
        );
        assert_eq!(picker.selected_entry().unwrap().id, "b");
        picker.mark_applying("a".into());
        picker.fail("refresh failed");
        picker.begin_refresh();
        assert_eq!(picker.source, CatalogSource::Provider);
        assert_eq!(picker.visible_len(), 2);
        assert_eq!(picker.applying.as_deref(), Some("a"));
        assert!(picker.detail.is_none());
        assert_eq!(picker, picker.clone());
        picker.clear_applying();
        assert!(picker.applying.is_none());
        picker.sync_current(None);
        assert!(picker.current.is_none());
    }

    #[test]
    fn navigation_is_bounded_for_empty_filtered_and_stale_selections() {
        for len in [0, 1, 3] {
            let mut picker = ModelPicker::loading(None);
            picker.set_catalog(
                (0..len)
                    .map(|i| entry(&format!("model-{i}"), None))
                    .collect(),
                CatalogSource::KnownOnly,
                None,
            );
            for selected in [0, 1, len, usize::MAX] {
                for page in [0, 1, 3, usize::MAX] {
                    for navigation in [
                        ModelPicker::move_up as fn(&mut ModelPicker),
                        ModelPicker::move_down,
                        ModelPicker::home,
                        ModelPicker::end,
                    ] {
                        picker.selected = selected;
                        navigation(&mut picker);
                        assert!(picker.selected <= len.saturating_sub(1));
                    }
                    picker.selected = selected;
                    picker.page_up(page);
                    assert!(picker.selected <= len.saturating_sub(1));
                    picker.selected = selected;
                    picker.page_down(page);
                    assert!(picker.selected <= len.saturating_sub(1));
                }
            }
            picker.push_query_char('!');
            assert_eq!(picker.selected_entry(), None);
            picker.move_up();
            picker.move_down();
            picker.page_down(usize::MAX);
            assert_eq!(picker.selected, 0);
            picker.backspace_query();
            assert_eq!(picker.visible_len(), len);
        }
    }

    #[test]
    fn query_edits_and_refresh_keep_selection_valid_by_exact_id() {
        let mut picker = ModelPicker::loading(None);
        picker.set_catalog(
            vec![entry("a", None), entry("b", None), entry("c", None)],
            CatalogSource::Provider,
            None,
        );
        picker.move_down();
        picker.set_catalog(
            vec![entry("c", None), entry("b", Some(42))],
            CatalogSource::Provider,
            None,
        );
        assert_eq!(picker.selected_entry().unwrap().id, "b");
        picker.push_query_char('c');
        picker.set_catalog(vec![entry("c", None)], CatalogSource::Offline, None);
        assert_eq!(picker.selected_entry().unwrap().id, "c");
        picker.clear_query();
        for _ in 0..MAX_MODEL_QUERY_CHARS + 1 {
            picker.push_query_char('é');
        }
        assert_eq!(picker.query.chars().count(), MAX_MODEL_QUERY_CHARS);
        let before_control = picker.clone();
        picker.push_query_char('\n');
        assert_eq!(picker, before_control);
        picker.backspace_query();
        assert_eq!(picker.query.chars().count(), MAX_MODEL_QUERY_CHARS - 1);
        picker.clear_query();
        assert_eq!(picker.selected_entry().unwrap().id, "c");
        picker.set_catalog(Vec::new(), CatalogSource::KnownOnly, None);
        assert_eq!(picker.selected, 0);
        assert_eq!(picker.selected_entry(), None);
    }

    #[test]
    fn invalid_limits_remain_unknown_without_numeric_coercion() {
        for invalid in [
            json!(0),
            json!(-1),
            json!(true),
            json!(1.5),
            json!("42"),
            Value::Null,
        ] {
            let (entries, _, _) = parse_catalog(&json!({"models": [{
                "id": "a", "context_length": invalid, "max_output_tokens": invalid,
                "limit": {"context": invalid, "output": invalid}
            }]}));
            assert_eq!(entries[0].context_length, None);
            assert_eq!(entries[0].max_output_tokens, None);
        }
        let (entries, _, _) = parse_catalog(&json!({"models": [{
            "id": "a", "context_length": 1, "max_output_tokens": u64::MAX,
            "limit": {"context": 2, "output": 3}
        }]}));
        assert_eq!(entries[0].context_length, Some(1));
        assert_eq!(entries[0].max_output_tokens, Some(u64::MAX));
    }

    #[test]
    fn million_capacity_labels_round_without_losing_integer_precision() {
        for (context, expected) in [
            (1_149_999, "1.1M ctx"),
            (1_150_000, "1.2M ctx"),
            (1_250_000, "1.2M ctx"),
            (1_250_001, "1.3M ctx"),
            (18_446_744_073_709_249_999, "18446744073709.2M ctx"),
            (18_446_744_073_709_250_001, "18446744073709.3M ctx"),
            (u64::MAX, "18446744073709.6M ctx"),
        ] {
            assert_eq!(
                entry("x", Some(context)).capacity_label().as_deref(),
                Some(expected),
                "context: {context}"
            );
        }
    }

    #[test]
    fn capacities_are_compact_and_never_zero() {
        assert_eq!(
            entry("x", Some(131_072)).capacity_label().unwrap(),
            "131k ctx"
        );
        assert_eq!(
            entry("x", Some(1_048_576)).capacity_label().unwrap(),
            "1.0M ctx"
        );
        assert_eq!(entry("x", Some(0)).capacity_label(), None);
        assert_eq!(entry("x", None).capacity_label(), None);
    }
}

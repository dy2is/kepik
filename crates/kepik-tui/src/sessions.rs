//! Session listing, filtering, and selection helpers.
//!
//! The switcher island lives in `session_switcher`; this module keeps the
//! pure, daemon-order-preserving helpers it is built on.

use crate::state::ViewState;
#[cfg(test)]
use crossterm::event::KeyCode;
use serde_json::Value;
use std::ops::Range;

/// Maximum number of daemon sessions retained by the client-side picker.
/// Matches the existing switcher cap; every response entry is still validated.
pub(crate) const MAX_SESSION_ENTRIES: usize = 500;

/// Keep IDs and metadata together while selecting the same top 500 sessions
/// the switcher displays. Borrow response strings until the bounded selection
/// is complete, instead of cloning and sorting the entire daemon listing.
fn ordered_session_entries(result: &Value) -> Result<Vec<(&str, &Value)>, &'static str> {
    #[derive(Clone, Copy)]
    enum Recency {
        Timestamp(f64),
        Event(u64),
    }

    let sessions = result
        .get("sessions")
        .ok_or("daemon returned a listing without sessions")?;
    let mut candidates: Vec<(bool, Recency, &str, &Value)> = Vec::new();
    let compare = |left: &(bool, Recency, &str, &Value), right: &(bool, Recency, &str, &Value)| {
        let recency_order = match (left.1, right.1) {
            (Recency::Timestamp(left), Recency::Timestamp(right)) => right.total_cmp(&left),
            (Recency::Event(left), Recency::Event(right)) => right.cmp(&left),
            _ => std::cmp::Ordering::Equal,
        };
        right
            .0
            .cmp(&left.0)
            .then(recency_order)
            .then_with(|| left.2.cmp(right.2))
    };
    let mut retain = |candidate| {
        let position = candidates.partition_point(|entry| compare(entry, &candidate).is_le());
        if position < MAX_SESSION_ENTRIES {
            candidates.insert(position, candidate);
            candidates.truncate(MAX_SESSION_ENTRIES);
        }
    };

    match sessions {
        Value::Array(sessions) => {
            for session in sessions {
                let session_id = session
                    .get("session_id")
                    .and_then(Value::as_str)
                    .filter(|session_id| !session_id.trim().is_empty())
                    .ok_or("daemon returned a session without a valid id")?;
                let active = session
                    .get("active")
                    .and_then(Value::as_bool)
                    .or_else(|| session.get("running").and_then(Value::as_bool))
                    .unwrap_or(false);
                let last_event_n = session
                    .get("last_event_n")
                    .and_then(Value::as_u64)
                    .unwrap_or_default();
                retain((active, Recency::Event(last_event_n), session_id, session));
            }
        }
        Value::Object(sessions) => {
            for (session_id, session) in sessions {
                if session_id.trim().is_empty() || !session.is_object() {
                    return Err("daemon returned a malformed session map entry");
                }
                let active = session
                    .get("active")
                    .and_then(Value::as_bool)
                    .or_else(|| session.get("running").and_then(Value::as_bool))
                    .unwrap_or(false);
                let last_ts = session
                    .get("last_ts")
                    .and_then(Value::as_f64)
                    .unwrap_or_default();
                retain((
                    active,
                    Recency::Timestamp(last_ts),
                    session_id.as_str(),
                    session,
                ));
            }
        }
        _ => return Err("daemon returned sessions in an unsupported shape"),
    }

    Ok(candidates
        .into_iter()
        .map(|(_, _, id, metadata)| (id, metadata))
        .collect())
}

pub(crate) fn ordered_session_ids(result: &Value) -> Result<Vec<String>, &'static str> {
    Ok(ordered_session_entries(result)?
        .into_iter()
        .map(|(id, _)| id.to_owned())
        .collect())
}

pub(crate) const MAX_SESSION_LABEL_CHARS: usize = 96;
pub(crate) const MAX_SESSION_ID_LABEL_CHARS: usize = 24;
#[cfg(test)]
pub(crate) const MAX_SESSION_DETAILS_CHARS: usize = 160;

pub(crate) fn sanitize_session_label_fragment(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn bounded_session_label(value: &str) -> String {
    let value = sanitize_session_label_fragment(value);
    if value.chars().count() <= MAX_SESSION_LABEL_CHARS {
        return value;
    }
    value
        .chars()
        .take(MAX_SESSION_LABEL_CHARS.saturating_sub(1))
        .chain(std::iter::once('…'))
        .collect()
}

pub(crate) fn shortened_session_id(session_id: &str) -> String {
    let session_id = sanitize_session_label_fragment(session_id);
    if session_id.chars().count() <= MAX_SESSION_ID_LABEL_CHARS {
        return session_id;
    }
    let head = 12;
    let tail = MAX_SESSION_ID_LABEL_CHARS.saturating_sub(head + 1);
    let prefix = session_id.chars().take(head).collect::<String>();
    let suffix = session_id
        .chars()
        .rev()
        .take(tail)
        .collect::<String>()
        .chars()
        .rev()
        .collect::<String>();
    format!("{prefix}…{suffix}")
}

pub(crate) fn session_display_label(session_id: &str, metadata: Option<&Value>) -> String {
    let mut parts = Vec::new();
    if let Some(metadata) = metadata.and_then(Value::as_object) {
        for field in ["title", "preview", "status"] {
            let Some(value) = metadata.get(field).and_then(Value::as_str) else {
                continue;
            };
            let value = sanitize_session_label_fragment(value);
            if !value.is_empty() && !parts.iter().any(|part| part == &value) {
                parts.push(value);
            }
        }
        if let Some(parent) = metadata.get("parent").and_then(Value::as_str) {
            let parent = shortened_session_id(parent);
            if !parent.is_empty() {
                parts.push(format!("child of {parent}"));
            }
        }
    }
    if parts.is_empty() {
        parts.push(shortened_session_id(session_id));
    }
    bounded_session_label(&parts.join(" · "))
}

#[cfg(test)]
/// Copy only the daemon's display fields. Show the cwd basename rather than
/// a private absolute path, and do not treat endpoint URLs as display metadata.
pub(crate) fn session_display_details(metadata: Option<&Value>) -> String {
    let Some(metadata) = metadata.and_then(Value::as_object) else {
        return String::new();
    };
    let mut parts = Vec::new();
    for field in ["cwd", "model", "status"] {
        let Some(value) = metadata.get(field).and_then(Value::as_str) else {
            continue;
        };
        let value = sanitize_session_label_fragment(value);
        if value.is_empty() || value.contains("://") {
            continue;
        }
        let value = if field == "cwd" {
            value
                .trim_end_matches(['/', '\\'])
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or_default()
        } else {
            &value
        };
        if !value.is_empty() {
            parts.push(format!("{field}: {value}"));
        }
    }
    if let Some(turns) = metadata.get("turns").and_then(Value::as_u64) {
        parts.push(format!("turns: {turns}"));
    }
    if let Some(active) = metadata.get("active").and_then(Value::as_bool) {
        parts.push(format!("active: {active}"));
    }
    let details = parts.join(" · ");
    if details.chars().count() <= MAX_SESSION_DETAILS_CHARS {
        details
    } else {
        details
            .chars()
            .take(MAX_SESSION_DETAILS_CHARS - 1)
            .chain(std::iter::once('…'))
            .collect()
    }
}

/// Look up metadata by the already ordered raw IDs. Display text never changes
/// the ordering or the ID returned on Enter.
pub(crate) fn ordered_session_metadata(
    result: &Value,
) -> Result<Vec<Option<&Value>>, &'static str> {
    Ok(ordered_session_entries(result)?
        .into_iter()
        .map(|(_, metadata)| Some(metadata))
        .collect())
}

#[cfg(test)]
pub(crate) fn ordered_session_labels(result: &Value) -> Result<Vec<String>, &'static str> {
    Ok(ordered_session_ids(result)?
        .iter()
        .zip(ordered_session_metadata(result)?)
        .map(|(session_id, metadata)| session_display_label(session_id, metadata))
        .collect())
}

#[cfg(test)]
pub(crate) fn ordered_session_details(result: &Value) -> Result<Vec<String>, &'static str> {
    Ok(ordered_session_metadata(result)?
        .into_iter()
        .map(session_display_details)
        .collect())
}

#[cfg(test)]
pub(crate) fn parse_session_listing(result: &Value) -> Result<Option<String>, &'static str> {
    Ok(ordered_session_ids(result)?.into_iter().next())
}

pub(crate) fn sanitize_paste_input(input: &str) -> String {
    input
        .chars()
        .map(|character| {
            if matches!(character, '\n' | '\t') {
                character
            } else if ('\u{0000}'..='\u{001f}').contains(&character) || character == '\u{007f}' {
                '\u{fffd}'
            } else {
                character
            }
        })
        .collect()
}

pub(crate) fn locale_supports_unicode() -> bool {
    let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .find_map(|name| std::env::var(name).ok());
    locale
        .map(|value| {
            let value = value.to_ascii_lowercase();
            value.contains("utf-8") || value.contains("utf8")
        })
        .unwrap_or(true)
}

pub(crate) fn find_notice(view_state: &ViewState) -> String {
    match view_state.find_hit_count() {
        0 => "find: no matches".to_owned(),
        1 => "find: 1 match".to_owned(),
        count => format!("find: {count} matches"),
    }
}

pub(crate) const MAX_SESSION_FILTER_CHARS: usize = 128;

#[cfg(test)]
/// Keep session filter input bounded without splitting a Unicode scalar. The
/// picker only accepts printable terminal characters; controls must never enter
/// either its query or its rendered notice.
pub(crate) fn append_session_filter_char(query: &mut String, character: char) -> bool {
    if character.is_control() || query.chars().count() >= MAX_SESSION_FILTER_CHARS {
        return false;
    }
    query.push(character);
    true
}

#[cfg(test)]
pub(crate) fn backspace_session_filter(query: &mut String) -> bool {
    query.pop().is_some()
}

pub(crate) fn case_insensitive_session_text(value: &str) -> String {
    value.chars().flat_map(char::to_lowercase).collect()
}

/// Return filtered positions, not IDs. This keeps the daemon's ordered IDs as
/// the sole selection authority while allowing both labels and raw IDs to be
/// searched (without any RPC or filesystem lookup).
pub(crate) fn session_filter_indices(
    session_ids: &[String],
    session_labels: &[String],
    query: &str,
) -> Vec<usize> {
    let query = query
        .chars()
        .filter(|character| !character.is_control())
        .take(MAX_SESSION_FILTER_CHARS)
        .flat_map(char::to_lowercase)
        .collect::<String>();
    session_ids
        .iter()
        .enumerate()
        .filter(|(index, session_id)| {
            query.is_empty()
                || case_insensitive_session_text(session_id).contains(&query)
                || session_labels
                    .get(*index)
                    .is_some_and(|label| case_insensitive_session_text(label).contains(&query))
        })
        .map(|(index, _)| index)
        .collect()
}

/// Resolve a filtered position from the selected raw session ID. A filter that
/// hides the current selection leaves its identity intact until there is a
/// visible match; then selection falls back to the first match deterministically.
pub(crate) fn picker_position_for_selection(
    session_ids: &[String],
    filtered: &[usize],
    selected_session_id: &mut Option<String>,
) -> usize {
    if let Some(position) = filtered.iter().position(|&raw_index| {
        selected_session_id
            .as_ref()
            .is_some_and(|selected| session_ids[raw_index] == *selected)
    }) {
        return position;
    }

    if let Some(&raw_index) = filtered.first() {
        *selected_session_id = Some(session_ids[raw_index].clone());
    }
    0
}

/// Return the bounded range of session IDs rendered around the selected item.
/// The selected index remains an index into the full daemon-provided list.
pub(crate) fn picker_window(selected: usize, total: usize, max_visible: usize) -> Range<usize> {
    if total == 0 || max_visible == 0 {
        return 0..0;
    }
    let visible = total.min(max_visible);
    let selected = selected.min(total - 1);
    let max_start = total - visible;
    let centered_start = selected.saturating_sub(visible / 2);
    let start = centered_start.min(max_start);
    start..start + visible
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PickerNavigation {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
}

#[cfg(test)]
pub(crate) fn picker_navigation(key: &KeyCode) -> Option<PickerNavigation> {
    match key {
        KeyCode::Up => Some(PickerNavigation::Up),
        KeyCode::Down => Some(PickerNavigation::Down),
        KeyCode::PageUp => Some(PickerNavigation::PageUp),
        KeyCode::PageDown => Some(PickerNavigation::PageDown),
        KeyCode::Home => Some(PickerNavigation::Home),
        KeyCode::End => Some(PickerNavigation::End),
        _ => None,
    }
}

/// Move the full-list selection without changing the daemon-provided ID order.
/// A page is the configured visible capacity, with a one-row minimum so this
/// remains bounded if a caller supplies zero.
pub(crate) fn picker_selection_after_navigation(
    selected: usize,
    total: usize,
    max_visible: usize,
    navigation: PickerNavigation,
) -> usize {
    if total == 0 {
        return 0;
    }

    let selected = selected.min(total - 1);
    let page = max_visible.max(1);
    match navigation {
        PickerNavigation::Up => selected.saturating_sub(1),
        PickerNavigation::Down => (selected + 1).min(total - 1),
        PickerNavigation::PageUp => selected.saturating_sub(page),
        PickerNavigation::PageDown => selected.saturating_add(page).min(total - 1),
        PickerNavigation::Home => 0,
        PickerNavigation::End => total - 1,
    }
}

/// Startup has no current session ID in its contract. Preselect the daemon's
/// deterministic first ID only when it belongs to the ordered listing; otherwise
/// use the first listed ID. Preserve the exact ID for attachment.
pub(crate) fn initial_session_selection(
    session_ids: &[String],
    deterministic_first: Option<&str>,
) -> Option<String> {
    deterministic_first
        .and_then(|id| {
            session_ids
                .iter()
                .find(|candidate| candidate.as_str() == id)
        })
        .or_else(|| session_ids.first())
        .cloned()
}

pub(crate) fn parse_new_session_id(result: &Value) -> Option<String> {
    result
        .get("attached")
        .and_then(Value::as_str)
        .filter(|session_id| !session_id.trim().is_empty())
        .or_else(|| {
            result
                .get("session")
                .and_then(|session| session.get("session_id"))
                .and_then(Value::as_str)
                .filter(|session_id| !session_id.trim().is_empty())
        })
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn array_listing(ids: impl IntoIterator<Item = String>) -> Value {
        let sessions = ids
            .into_iter()
            .map(|session_id| json!({"session_id": session_id, "last_event_n": 0}))
            .collect::<Vec<_>>();
        json!({"sessions": sessions})
    }

    #[test]
    fn session_listing_is_bounded_and_keeps_highest_ranked_metadata() {
        let mut listing =
            array_listing((0..=MAX_SESSION_ENTRIES).map(|i| format!("session-{i:05}")));
        let sessions = listing["sessions"].as_array_mut().unwrap();
        sessions.push(json!({"session_id": "running", "running": true, "title": "Late arrival"}));
        let ids = ordered_session_ids(&listing).unwrap();
        let metadata = ordered_session_metadata(&listing).unwrap();
        assert_eq!(ids.len(), MAX_SESSION_ENTRIES);
        assert_eq!(metadata.len(), ids.len());
        assert_eq!(ids[0], "running");
        for (id, metadata) in ids.iter().zip(metadata) {
            assert_eq!(metadata.unwrap()["session_id"].as_str(), Some(id.as_str()));
        }
        assert_eq!(ids.last().unwrap(), "session-00498");
    }

    #[test]
    fn selection_survives_reordered_listing_and_cannot_attach_from_empty_list() {
        use crate::session_switcher::{handle_key, SessionSwitcher, SwitcherKey};
        use crossterm::event::{KeyEvent, KeyModifiers};

        let mut switcher = SessionSwitcher::for_startup(&json!({"sessions": [
            {"session_id": "alpha", "last_event_n": 3},
            {"session_id": "Beta/Raw", "last_event_n": 1},
            {"session_id": "gamma", "last_event_n": 2}
        ]}))
        .unwrap();
        let press = |switcher: &mut SessionSwitcher, code| {
            handle_key(switcher, KeyEvent::new(code, KeyModifiers::NONE))
        };
        assert_eq!(press(&mut switcher, KeyCode::End), SwitcherKey::Changed);
        // Change recency so the previously selected last row moves to the front.
        switcher
            .set_listing(&json!({"sessions": [
                {"session_id": "alpha"},
                {"session_id": "gamma"},
                {"session_id": "Beta/Raw", "last_event_n": 7, "title": "Release notes"}
            ]}))
            .unwrap();
        assert_eq!(switcher.selected_position_clamped(), 0);
        assert_eq!(
            press(&mut switcher, KeyCode::Enter),
            SwitcherKey::Attach("Beta/Raw".into())
        );
        press(&mut switcher, KeyCode::Char('/'));
        for c in "NOTES".chars() {
            press(&mut switcher, KeyCode::Char(c));
        }
        assert_eq!(switcher.visible().len(), 1);
        assert_eq!(
            press(&mut switcher, KeyCode::Enter),
            SwitcherKey::Attach("Beta/Raw".into())
        );
        switcher.set_listing(&json!({"sessions": []})).unwrap();
        assert!(matches!(
            press(&mut switcher, KeyCode::Enter),
            SwitcherKey::Notice(_)
        ));
    }

    #[test]
    fn long_session_lists_render_only_a_bounded_window_at_every_edge() {
        let total = MAX_SESSION_ENTRIES;
        for selected in [0, 1, total / 2, total - 2, total - 1, total + 50] {
            let window = picker_window(selected, total, 10);
            assert_eq!(window.len(), 10);
            assert!(window.end <= total);
            let clamped = selected.min(total - 1);
            assert!(window.contains(&clamped));
        }
        assert_eq!(picker_window(0, total, 0), 0..0);
    }
}

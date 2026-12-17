//! Local timestamps for every conversation, with extra cues for repeated introductions.
use super::{project_key, Group, Row};
use crate::tr;
use chrono::{DateTime, Datelike, Local, NaiveDate};
use std::collections::{BTreeMap, HashMap};
use unicode_segmentation::UnicodeSegmentation;

// Use a stable short prefix. Resizing the sidebar must not reshuffle the list
// or make supporting lines appear and disappear during its animation.
fn beginning(title: &str) -> &str {
    let title = title.trim();
    title
        .grapheme_indices(true)
        .nth(18)
        .map_or(title, |(end, _)| &title[..end])
}

fn time_label(row: &Row, today: NaiveDate) -> String {
    if row.updated_at_ms <= 0 {
        return String::new();
    }
    let Some(utc) = DateTime::from_timestamp_millis(row.updated_at_ms) else {
        return String::new();
    };
    let local = utc.with_timezone(&Local);
    let format = match row.group {
        Group::Today | Group::Yesterday => "%H:%M",
        _ if local.year() != today.year() => "%Y-%m-%d %H:%M",
        _ if tr("Today") == "Today" => "%b %d %H:%M",
        _ => "%d/%m %H:%M",
    };
    local.format(format).to_string()
}

// Run once per sorted result set. Every dated conversation gets a timestamp.
// Only collisions within the same section and project need an ordinal.
pub(super) fn mark(rows: &mut [Row], today: NaiveDate) {
    let mut groups = BTreeMap::new();
    for (i, row) in rows.iter().enumerate() {
        let project = row
            .cwd
            .as_deref()
            .filter(|p| !crate::spaces::managed(p))
            .map(project_key);
        let key = (row.group, project, beginning(&row.title).to_lowercase());
        groups.entry(key).or_insert_with(Vec::new).push(i);
    }
    for group in groups.into_values() {
        if let [i] = group[..] {
            let time = time_label(&rows[i], today);
            rows[i].time_hint = (!time.is_empty()).then_some(time);
            continue;
        }
        let times: Vec<_> = group.iter().map(|&i| time_label(&rows[i], today)).collect();
        let mut counts = HashMap::new();
        for time in &times {
            *counts.entry(time).or_insert(0) += 1;
        }
        let count = group.len();
        for (position, (&i, time)) in group.iter().zip(&times).enumerate() {
            // Equal minutes (including repeated local time at DST changes)
            // and missing clocks use the existing deterministic row order.
            rows[i].time_hint = Some(if time.is_empty() {
                format!("{}/{}", position + 1, count)
            } else if counts[time] > 1 {
                format!("{}/{}  ·  {time}", position + 1, count)
            } else {
                time.clone()
            });
        }
    }
}

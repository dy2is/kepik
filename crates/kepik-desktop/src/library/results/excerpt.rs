//! Single-line excerpts. Measure the actual styled text and keep the most
//! specific match in view, even when it follows a long sentence.
use super::*;
use egui::{text::LayoutJob, Galley, TextFormat};
use kepik_types::search::{Query, Text};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

pub(super) fn fit(
    painter: &Painter,
    raw: &str,
    query: &Query,
    width: f32,
    face: FontId,
    ink: Color32,
    highlight: (Color32, Color32),
) -> Option<Arc<Galley>> {
    if raw.is_empty() || width < 12. {
        return None;
    }
    let clean;
    let raw = if raw.contains(char::is_control) {
        clean = raw.replace(char::is_control, " ");
        clean.as_str()
    } else {
        raw
    };
    let prepared = (!query.is_empty()).then(|| Text::new(raw));
    let text = prepared.as_ref().map_or(raw, Text::as_str);
    let mut spans = prepared
        .as_ref()
        .map_or_else(Vec::new, |s| s.highlights(query));
    if spans.is_empty() {
        let plain = painter.layout_no_wrap(text.into(), face.clone(), ink);
        if plain.size().x <= width {
            return Some(plain);
        }
    }

    // Expand match boundaries before formatting. A family emoji or a base
    // with an accent must stay within one font section and one excerpt.
    let mut edges = text
        .grapheme_indices(true)
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    edges.push(text.len());
    let mut focus = 0..0;
    for (i, span) in spans.iter_mut().enumerate() {
        let from = edges
            .partition_point(|&b| b <= span.start)
            .saturating_sub(1);
        let to = edges.partition_point(|&b| b < span.end);
        if i == 0 {
            focus = from..to;
        }
        *span = edges[from]..edges[to];
    }
    spans.sort_unstable_by_key(|s| s.start);
    let normal = TextFormat {
        font_id: face.clone(),
        color: ink,
        ..Default::default()
    };
    let emphasized = TextFormat {
        font_id: type_scale::emphasized(face),
        color: highlight.1,
        background: highlight.0,
        ..Default::default()
    };
    let layout = |window: Range<usize>, ellipses: bool| {
        let mut job = LayoutJob::default();
        let mut at = edges[window.start];
        let end = edges[window.end];
        if ellipses && at != 0 {
            let prefix = if text[..at].ends_with(char::is_whitespace) {
                "… "
            } else {
                "…"
            };
            job.append(prefix, 0., normal.clone());
        }
        for span in &spans {
            let from = span.start.max(at);
            let to = span.end.min(end);
            if from >= to {
                continue;
            }
            if at < from {
                job.append(&text[at..from], 0., normal.clone());
            }
            job.append(&text[from..to], 0., emphasized.clone());
            at = to;
        }
        if at < end {
            job.append(&text[at..end], 0., normal.clone());
        }
        if ellipses && end < text.len() {
            job.append("…", 0., normal.clone());
        }
        painter.layout_job(job)
    };
    let length = edges.len() - 1;
    if !spans.is_empty() {
        let full = layout(0..length, false);
        if full.size().x <= width {
            return Some(full);
        }
    }

    // Growing from the hit keeps it on screen. Prefer following context to
    // preceding context. At the end of the line, spend spare room on the left.
    let mut low = 0;
    let mut high = length.saturating_sub(1);
    let mut best = None;
    while low < high {
        let count = (low + high).div_ceil(2);
        let before = count.saturating_sub(focus.len()) / 3;
        let start = focus.start.saturating_sub(before).min(length - count);
        let galley = layout(start..start + count, true);
        if galley.size().x <= width {
            low = count;
            best = Some((start..start + count, galley));
        } else {
            high = count - 1;
        }
    }
    if low < focus.len() {
        // Even when two ellipses would displace part of the phrase, show the
        // complete phrase if it fits on its own.
        let phrase = layout(focus.clone(), false);
        if phrase.size().x <= width {
            return Some(phrase);
        }
    }
    if let Some((window, line)) = best {
        if focus.is_empty() || low < focus.len() {
            return Some(line);
        }
        // Avoid fragments like “...rd’hui” at the start of the excerpt.
        // Limit the adjustment so an identifier without spaces still has
        // useful context, and never trim into the actual match.
        let space = |i: usize| text[edges[i]..].starts_with(char::is_whitespace);
        let start = (window.start..=focus.start.min(window.start + 12))
            .find(|&i| i == 0 || (space(i - 1) && !space(i)))
            .unwrap_or(window.start);
        let boundary = |&i: &usize| i == length || (space(i) && !space(i - 1));
        if let Some(end) = (window.end..=length.min(window.end + 12)).find(boundary) {
            if (start..end) == window {
                return Some(line);
            }
            // Spend room recovered on the left on the last complete word.
            let longer = layout(start..end, true);
            if longer.size().x <= width {
                return Some(longer);
            }
        }
        let end = (focus.end.max(window.end.saturating_sub(12))..=window.end)
            .rev()
            .find(boundary)
            .unwrap_or(window.end);
        let shorter = layout(start..end, true);
        return Some(if shorter.size().x <= width {
            shorter
        } else {
            line
        });
    }
    let dots = painter.layout_no_wrap("…".into(), normal.font_id, ink);
    (dots.size().x <= width).then_some(dots)
}

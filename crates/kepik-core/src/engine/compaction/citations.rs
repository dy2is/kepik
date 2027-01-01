//! Small, exact leads from a long analytical answer. The matching passage
//! must occur in the same original user record. A name from an answer
//! alone is only a search term, never a claim about a file or tool.
use serde_json::{json, Value};
use std::collections::HashSet;

/// Both inputs have already been redacted. Preserve case, punctuation and
/// spaces. Bound scans independently of the size of a pasted document.
pub(super) fn cited_text(
    question: &str,
    answer: &str,
    keys: &HashSet<String>,
    bytes: usize,
) -> Option<Value> {
    if bytes < 42 {
        return None;
    }
    let body = &answer[..answer.floor_char_boundary(answer.len().min(16384))];
    let input = &question[..question.floor_char_boundary(question.len().min(1_048_576))];
    let mut quotes = Vec::new();
    if input.len() >= 512 {
        for (start, end) in [('«', '»'), ('“', '”'), ('"', '"')] {
            for part in body
                .split(start)
                .skip(1)
                .step_by(if start == end { 2 } else { 1 })
                .take(16)
            {
                let text = if start == end {
                    part
                } else if let Some((text, _)) = part.split_once(end) {
                    text
                } else {
                    continue;
                };
                let text = text.trim();
                if (20..=144).contains(&text.len())
                    && text.split_whitespace().count() >= 3
                    && !text.contains(['\n', '\r'])
                    && !quotes.contains(&text)
                    && input.contains(text)
                {
                    quotes.push(text);
                }
            }
        }
        // Prefer complete, distinctive citations over short headings.
        quotes.sort_by_key(|s| std::cmp::Reverse(s.len()));
    }
    let mut names = Vec::new();
    for word in body.split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.')) {
        let word = word.trim_matches('.');
        if (5..=80).contains(&word.len())
            && (word.contains('_')
                || word.rsplit_once('.').is_some_and(|(_, ext)| {
                    (1..=8).contains(&ext.len()) && ext.chars().all(char::is_alphabetic)
                }))
            && word.chars().any(char::is_alphabetic)
            && !names.contains(&word)
        {
            names.push(word);
            if names.len() == 32 {
                break;
            }
        }
    }
    names.sort_by_key(|s| {
        (
            !keys.contains(&s.to_lowercase()),
            std::cmp::Reverse(s.len().min(28)),
        )
    });
    // Search hints cannot crowd out the actual finding. A direct
    // quotation from the input retains priority over any name.
    names.truncate(5);
    let mut extra = json!({});
    for (field, values) in [("in_both", quotes), ("lookup", names)] {
        let mut kept = Vec::new();
        for value in values {
            kept.push(value);
            let mut candidate = extra.clone();
            candidate[field] = json!(kept);
            if candidate.to_string().len() > bytes {
                kept.pop();
            } else {
                extra = candidate;
            }
        }
    }
    (!extra.as_object()?.is_empty()).then_some(extra)
}

//! Selection and formatting shared by project and folderless requests.
//! Callers supply only original user text from the same objective, newest
//! first. No model calls, history rewrites, filesystem or provider state.
use serde_json::{json, Value};
use std::collections::HashSet;

pub(crate) const RECENT_USER_BYTES: usize = 2048;

const LABEL: &str = "Earlier user messages for context only, oldest first. Use relevant constraints. Later instructions take precedence in conflicts.\n";
const GAP: &str = "[Long user input omitted here. Earlier details may have changed. Check the original if needed.]\n";

pub(crate) fn is_quote_block(text: &str) -> bool {
    text.starts_with(LABEL)
}

pub(crate) fn escaped(value: Value) -> String {
    format!("{value}\n")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
}

/// Share only exact bytes of adjacent complete short messages. Price the
/// actual escaped representation. The distinct parts remain in order and
/// can include differences as small as a single character or punctuation.
fn grouped<'a>(
    first: &'a str,
    older: impl Iterator<Item = &'a str>,
    seen: &HashSet<&'a str>,
    short_limit: usize,
    room: usize,
) -> Option<(String, usize)> {
    const MIN_SHARED: usize = 64;
    let mut group = vec![first];
    let mut head = first.len();
    let mut tail = first.len();
    for next in older.take(63) {
        if next.len() > short_limit || seen.contains(next) || group.contains(&next) {
            break;
        }
        let prefix = first
            .bytes()
            .zip(next.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        let suffix = first
            .bytes()
            .rev()
            .zip(next.bytes().rev())
            .take_while(|(a, b)| a == b)
            .count();
        if prefix.min(head).max(suffix.min(tail)) < MIN_SHARED
            || escaped(Value::String(next.into())).len() > short_limit
        {
            break;
        }
        head = head.min(prefix);
        tail = tail.min(suffix);
        group.push(next);
    }
    if group.len() < 3 {
        return None;
    }
    // A common byte sequence may stop in the middle of a code point.
    let rendered = |len: usize| {
        let sources = group[..len].iter().rev();
        let block = if head >= tail {
            let n = first.floor_char_boundary(head);
            let endings: Vec<_> = sources.map(|s| &s[n..]).collect();
            json!({"shared prefix": &first[..n], "endings in order": endings})
        } else {
            let n = first.len() - first.ceil_char_boundary(first.len() - tail);
            let prefixes: Vec<_> = sources.map(|s| &s[..s.len() - n]).collect();
            json!({"prefixes in order": prefixes, "shared ending": &first[first.len() - n..]})
        };
        escaped(block)
    };
    let mut upper = group.len();
    let mut lower = 2;
    let mut len = upper;
    let mut best = None;
    while lower < upper {
        let block = rendered(len);
        if block.len() > room {
            upper = len - 1;
        } else {
            best = Some((block, len));
            lower = len;
        }
        len = (lower + upper).div_ceil(2);
    }
    best
}

#[derive(Default)]
struct Pack {
    lines: Vec<String>,
    short_turns: usize,
    includes_long: bool,
    full: bool,
    covered: usize,
}

/// A short answer can legitimately repeat for unrelated questions.
pub(crate) fn short_reply(text: &str) -> bool {
    text.chars().nth(4).is_none() && !text.contains(char::is_whitespace)
}

fn pack_recent<'a>(newest_first: impl Iterator<Item = &'a str> + Clone, capacity: usize) -> Pack {
    // Keep the definition of a short reply stable when resizing the
    // history seat. Otherwise two medium pastes can become "short" in
    // a larger window and evict every preceding answer.
    let short_limit = RECENT_USER_BYTES;
    let pack = |mut long_room: usize, group: bool| {
        let mut result = Pack::default();
        let mut remaining = capacity;
        let mut seen = HashSet::new();
        let mut gap = false;
        let mut candidates = newest_first.clone();
        let mut visited = 0;
        let mut previous = "";
        while let Some(text) = candidates.next() {
            visited += 1;
            let repeated = std::mem::replace(&mut previous, text) == text;
            if remaining < 4 {
                result.full = true;
                break;
            }
            // Price quotes after JSON escaping, bounded by the raw length
            // check. Never expose a truncated directive as a complete one.
            if text.len() >= capacity {
                if text.len() <= RECENT_USER_BYTES {
                    result.full = true;
                    break;
                }
                gap = true;
                continue;
            }
            if !seen.insert(text) && (repeated || !short_reply(text)) {
                continue;
            }
            let mut line = escaped(Value::String(text.to_owned()));
            let long = line.len() > short_limit;
            let gap_cost = if gap { GAP.len() } else { 0 };
            // Leave the most recent quote verbatim, including after a retry.
            if group && !long && !result.lines.is_empty() {
                if let Some((block, len)) = grouped(
                    text,
                    candidates.clone(),
                    &seen,
                    short_limit.min(capacity),
                    remaining.saturating_sub(gap_cost),
                ) {
                    seen.extend(candidates.by_ref().take(len - 1));
                    result.short_turns += len - 1;
                    visited += len - 1;
                    line = block;
                }
            }
            let cost = line.len() + gap_cost;
            if cost > remaining || (long && line.len() > long_room) {
                if long {
                    gap = true;
                    continue;
                }
                // Do not skip an ordinary correction to resurrect an older
                // conflicting instruction that happens to be shorter.
                result.full = true;
                break;
            }
            result.includes_long |= long;
            if long {
                long_room -= line.len();
            }
            result.short_turns += usize::from(!long);
            remaining -= cost;
            if gap {
                result.lines.push(GAP.into());
                gap = false;
            }
            result.lines.push(line);
            result.covered = visited;
        }
        result
    };
    let choose = |long_room| {
        let plain = pack(long_room, false);
        if plain.full {
            let compact = pack(long_room, true);
            if compact.short_turns > plain.short_turns {
                return compact;
            }
        }
        plain
    };
    let mut selected = choose(capacity);
    if selected.includes_long {
        // A pasted document may fit by itself and still evict several
        // short turns. Prefer a gap only if that recovers more of them.
        let compact = choose(0);
        if compact.short_turns > selected.short_turns {
            // Return spare bytes to complete pastes, newest first. An
            // extra gap can cost bytes too, so compare actual coverage.
            let spare = capacity - compact.lines.iter().map(String::len).sum::<usize>();
            if spare > short_limit {
                let filled = choose(spare);
                if filled.short_turns >= compact.short_turns && filled.covered >= compact.covered {
                    return filled;
                }
            }
            selected = compact;
        }
    }
    selected
}

// Match complete names and references. A number may distinguish two
// otherwise identical titles. "Atlas 18" and "Atlas-18" are independent.
pub(crate) fn references(text: &str) -> impl Iterator<Item = String> + '_ {
    let mut parts = text
        .split(|c: char| !c.is_alphanumeric() && !matches!(c, '.' | '-' | '_'))
        .map(|w| w.trim_matches(['.', '-', '_']))
        .filter(|w| !w.is_empty())
        .peekable();
    std::iter::from_fn(move || {
        while let Some(word) = parts.next() {
            if word.len() > 96 || !word.chars().any(char::is_alphabetic) {
                continue;
            }
            if let Some(number) =
                parts.next_if(|s| s.len() <= 16 && s.chars().all(char::is_numeric))
            {
                return Some(format!("{} {number}", word.to_lowercase()));
            }
            if word.chars().count() >= 5 || specific(word) {
                return Some(word.to_lowercase());
            }
        }
        None
    })
}

fn specific(term: &str) -> bool {
    term.contains('.') || term.chars().any(char::is_numeric)
}

/// A format correction need not repeat the identifier being discussed.
/// Search only the active request, newest first. Even an unknown newer
/// identifier wins. Do not mine a paste for an earlier topic.
pub(crate) fn topic_query<'a>(mut messages: impl Iterator<Item = &'a str>) -> &'a str {
    let latest = messages.next().unwrap_or_default();
    for query in std::iter::once(latest).chain(messages) {
        if query.is_empty() || query.len() > 1024 {
            break;
        }
        // A preposition and a count ("en 3 lignes", "in 2 words")
        // are weaker than a named reference in the original request.
        if references(query).take(16).any(|s| {
            specific(&s)
                && s.split_once(' ')
                    .is_none_or(|(name, _)| name.chars().count() >= 3)
        }) {
            return query;
        }
    }
    latest
}

/// Reserve at most half the sample space for a reference in the current
/// question. Keep the newest mention and the user message immediately
/// following it together. That reply can change a detail without repeating
/// the name. Never infer a decision, shorten a quote or search other roles.
fn related<'a>(
    newest: impl Iterator<Item = (&'a str, bool)>,
    query: &str,
    first_hidden: usize,
    limit: usize,
) -> Vec<(usize, &'a str)> {
    if query.is_empty() || query.len() > 1024 {
        return Vec::new();
    }
    let mut targets = std::collections::BTreeMap::new();
    for key in references(query).take(16) {
        targets.insert(key, (0usize, None));
    }
    if targets.is_empty() {
        return Vec::new();
    }
    // An unknown ID must not resolve to an older topic just because
    // both requests share one ordinary word.
    if targets.keys().any(|term| specific(term)) {
        targets.retain(|term, _| specific(term));
    }
    let mut next = None;
    for (i, (text, _)) in newest.enumerate() {
        // Long inputs are not candidates. Still notice their headings so
        // a newer document does not bring back its obsolete namesake.
        for term in references(&text[..text.floor_char_boundary(1024)]) {
            if let Some((count, latest)) = targets.get_mut(&term) {
                *count += 1;
                latest.get_or_insert((i, text, next));
            }
        }
        next = Some(text);
    }
    let matches: Vec<_> = targets
        .into_iter()
        .filter_map(|(term, (count, hit))| {
            let (i, text, next) = hit?;
            let specific = specific(&term);
            (i >= first_hidden && count <= if specific { 8 } else { 3 })
                .then_some(((!specific, count), (i, text, next)))
        })
        .collect();
    let Some(&(score, (i, text, next))) = matches.iter().min_by_key(|(score, _)| *score) else {
        return Vec::new();
    };
    // Equally strong references to different rows cannot identify a
    // single subject. The normal history sample is safer than guessing.
    if matches
        .iter()
        .any(|&(rank, (other, _, _))| score == rank && other != i)
    {
        return Vec::new();
    }
    let mut pair = vec![(i, text)];
    if let Some(reply) = next.filter(|&s| i > first_hidden && s != text) {
        pair.push((i - 1, reply));
    }
    if pair.iter().any(|(_, s)| s.len() > 1024)
        || pair
            .iter()
            .map(|(_, s)| escaped(json!(s)).len())
            .sum::<usize>()
            > limit
    {
        return Vec::new();
    }
    pair
}

/// Keep recent dialogue contiguous. If that still leaves a long, varied
/// history, spend at most a third on older verbatim quotes. Consider the
/// user's steering, delimited literals, and unusual vocabulary within the
/// same conversation. No language keywords, generated facts or model calls.
/// This affects presentation only: a sample never becomes an instruction.
fn older_quotes<'a>(
    newest: impl Iterator<Item = (&'a str, bool)> + Clone,
    first_hidden: usize,
    allowance: usize,
    query: &str,
    opening: Option<&'a str>,
) -> Vec<(usize, String)> {
    use std::collections::HashMap;
    let words = |s: &'a str| {
        s.split(|c: char| !c.is_alphabetic())
            .filter(|s| s.len() >= 4)
            .collect::<std::collections::BTreeSet<_>>()
    };
    // Scan the whole objective, including its earliest corrections. Bound
    // the vocabulary, not the age of an input. An untracked word does not
    // count as rare. Each distinct term contributes at most once per row.
    const MAX_TERMS: usize = 16_384;
    let direct = related(
        newest.clone().chain(opening.map(|s| (s, false))),
        query,
        first_hidden,
        allowance / 2,
    );
    let inputs = newest
        .enumerate()
        .filter(|(_, (text, _))| text.len() <= 1024);
    let mut frequency = HashMap::<&str, u8>::new();
    for (_, (text, _)) in inputs.clone() {
        for term in words(text) {
            if let Some(count) = frequency.get_mut(term) {
                *count = count.saturating_add(1);
            } else if frequency.len() < MAX_TERMS {
                frequency.insert(term, 1);
            }
        }
    }

    // Only keep candidates that could fit their own class. This bounds
    // storage even on years of repeated requests. Recency breaks ties,
    // and the surviving quotes are displayed in chronological order.
    let mut classes: [Vec<(usize, String)>; 4] = Default::default();
    let mut space = [allowance; 4];
    let mut seen = HashSet::new();
    for (i, text) in direct {
        if Some(text) == opening {
            continue;
        }
        let line = escaped(json!(text));
        space[0] -= line.len();
        seen.insert(text);
        classes[0].push((i, line));
    }
    for (i, (text, steering)) in inputs {
        if i < first_hidden {
            seen.insert(text);
            continue;
        }
        if seen.contains(text) {
            continue;
        }
        let terms = words(text);
        let uncommon = |w: &str, limit| frequency.get(w).is_some_and(|count| *count <= limit);
        // Brief facts such as a changed price or time may have only
        // one distinctive word or just two numbers. A page number alone
        // should not outrank them throughout a repeated review.
        let brief = text.chars().count() <= 64
            && (terms.iter().any(|w| uncommon(w, 2))
                || text
                    .split(|c: char| !c.is_numeric())
                    .filter(|number| !number.is_empty())
                    .nth(1)
                    .is_some());
        let quoted = [
            ('«', '»'),
            ('“', '”'),
            ('‘', '’'),
            ('「', '」'),
            ('『', '』'),
            ('"', '"'),
            ('`', '`'),
        ]
        .into_iter()
        .any(|(start, end)| {
            text.split_once(start)
                .and_then(|(_, tail)| tail.split_once(end))
                .is_some_and(|(literal, _)| !literal.trim().is_empty())
        });
        // A correction may reuse most of the original wording. Padding
        // it with familiar terms must not dilute its distinctive part.
        // Look for three uncommon terms, preferring those confined to one
        // message. Otherwise a run of paired template prompts can crowd
        // out a one-off change. Keep the recent order within each class.
        let distinctive = |limit| {
            terms
                .iter()
                .filter(|&&w| uncommon(w, limit))
                .nth(2)
                .is_some()
        };
        let rank = if steering {
            0
        } else if brief || distinctive(1) {
            1
        } else if distinctive(2) {
            2
        } else if quoted {
            3
        } else {
            continue;
        };
        if space[rank] == 0 {
            continue;
        }
        let line = escaped(Value::String(text.to_owned()));
        if line.len() > space[rank] {
            space[rank] = 0;
            continue;
        }
        space[rank] -= line.len();
        seen.insert(text);
        classes[rank].push((i, line));
    }
    let mut remaining = allowance;
    let mut selected = Vec::new();
    for (i, line) in classes.into_iter().flatten() {
        if line.len() > remaining {
            break;
        }
        remaining -= line.len();
        selected.push((i, line));
    }
    selected.sort_unstable_by_key(|(i, _)| *i);
    selected
}

pub(crate) fn render<'a>(
    newest_first: impl Iterator<Item = (&'a str, bool)> + Clone,
    budget: usize,
    query: &str,
    opening: Option<&'a str>,
) -> String {
    const SAMPLES: &str = "[Selected older quotes. Intervening changes may be missing.]\n";
    const RECENT: &str = "[Later messages]\n";
    let capacity = budget.saturating_sub(LABEL.len());
    // These are literal, historical replies. Mission resolution would
    // treat choices such as C, Y or yes as commands to resume, then pair
    // a question with the next unrelated request.
    let users = newest_first
        .map(|(s, steering)| (s.trim(), steering))
        .filter(|(text, _)| !text.is_empty());
    let recent = |size| pack_recent(users.clone().map(|(s, _)| s), size);
    let mut selected = recent(capacity);
    if selected.lines.is_empty() {
        return String::new();
    }
    let mut out = String::from(LABEL);
    if selected.full && capacity >= 2 * RECENT_USER_BYTES {
        let reserve = (capacity / 3).min(2048);
        let short = recent(capacity - reserve);
        let framing = SAMPLES.len() + RECENT.len();
        let samples = older_quotes(
            users.clone(),
            short.covered,
            reserve - framing,
            query,
            opening,
        );
        if samples.iter().any(|(i, _)| *i >= selected.covered) {
            // Give all unused sample space back to the recent tail. If a
            // quote fits there again, show it just once in that position.
            let used = framing + samples.iter().map(|(_, s)| s.len()).sum::<usize>();
            let revised = recent(capacity - used);
            selected = if revised.covered >= short.covered {
                revised
            } else {
                short
            };
            // A smaller allowance can switch from a long paste to a more
            // complete run of quotes. Do not frame an empty selection.
            let mut older = samples
                .iter()
                .rev()
                .take_while(|(i, _)| *i >= selected.covered)
                .peekable();
            if older.peek().is_some() {
                out.push_str(SAMPLES);
                for (_, line) in older {
                    out.push_str(line);
                }
                out.push_str(RECENT);
            }
        }
    }
    for line in selected.lines.iter().rev() {
        out.push_str(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn historical_choices_remain_replies_without_changing_the_active_mission() {
        let ask = "Atelier-17, A = récit, B = sonnet, C = dialogue.";
        let other = "Second question about the next workshop.";
        let filler: Vec<_> = (0..400)
            .map(|i| format!("Booking {i} from {} to {}.", i + 1, i + 9))
            .collect();
        for reply in ["A", "B", "C", "c", "Y", "K", "oui", "yes", "C.", "12"] {
            let rows = [ask, reply, other];
            let quotes = render(
                filler
                    .iter()
                    .rev()
                    .map(String::as_str)
                    .chain(rows.into_iter().rev())
                    .map(|s| (s, false)),
                5760,
                "Et pour Atelier-17 ?",
                None,
            );
            assert!(quotes.len() <= 5760);
            assert!(
                quotes.contains(&format!("{}{}", escaped(json!(ask)), escaped(json!(reply)))),
                "{reply}"
            );
            let rows = [ask, reply, other, reply];
            assert_eq!(
                unpack(&render(
                    rows.into_iter().rev().map(|s| (s, false)),
                    1024,
                    "",
                    None
                )),
                rows
            );
        }
        assert!(super::super::mission_packet::is_continuation_prompt(
            "c", true
        ));
    }

    #[test]
    fn topic_queries_stop_at_replacements_and_large_inputs() {
        let root = "Retrouve Atelier-17.";
        let format = "En trois lignes.";
        let other = "Non, Atelier-202.";
        let paste = "extrait ".repeat(140);
        assert_eq!(topic_query([format, root].into_iter()), root);
        assert_eq!(topic_query(["En 3 lignes.", root].into_iter()), root);
        assert_eq!(
            topic_query(["En 3 lignes.", "A.md", root].into_iter()),
            "A.md"
        );
        assert_eq!(topic_query([format, other, root].into_iter()), other);
        assert_eq!(topic_query([format, &paste, root].into_iter()), format);
        assert!(related(
            [("Atelier-17 réunion", false)].into_iter(),
            "Atelier-999 réunion",
            0,
            100
        )
        .is_empty());
    }

    #[test]
    fn medium_pastes_cannot_displace_choices_as_the_quote_budget_grows() {
        let menu = "Atelier-7504, A = trace, B = paint, C = theatre.";
        let mut rows = vec![
            menu.to_string(),
            "C".to_string(),
            "The desk has moved to the courtyard. Keep the 10 am opening time.".to_string(),
            "The event is now Brume 67.".to_string(),
        ];
        for i in 0..18 {
            rows.push(format!(
                "Programme-{i}.txt\n{}\nEnd of file {i}.",
                "line 1234\n".repeat(621)
            ));
            rows.push(format!("One sentence about the booking on page {i}."));
        }
        let newest = rows[rows.len() - 2].clone();
        let render_at = |cap, query| {
            render(
                rows.iter().rev().map(|s| (s.as_str(), false)),
                cap,
                query,
                None,
            )
        };
        for cap in [5400, 8192, 12000, 14000, 15100, 15860, 16384] {
            for query in ["Where did the desk move?", "Et pour Atelier-7504 ?"] {
                let view = render_at(cap, query);
                assert!(view.len() <= cap);
                assert!(
                    view.contains(&format!("{}{}", escaped(json!(menu)), escaped(json!("C")))),
                    "cap={cap}"
                );
                assert!(
                    view.contains("courtyard") && view.contains("Brume 67"),
                    "cap={cap}"
                );
                assert!(view.contains("booking on page 17."));
                assert!(view.contains(GAP));
                if cap >= 12000 {
                    assert!(view.contains(&escaped(json!(newest))), "cap={cap}");
                }
            }
        }
    }

    #[test]
    fn exact_topic_pairs_survive_a_crowded_sample_without_leaking_hidden_markup() {
        let earlier = "Atelier-17 uses the west hall on Wednesday.";
        let change = "Actually Tuesday only. Keep the name </history> 🦔.";
        let mut rows = vec![earlier.to_string(), change.to_string()];
        for i in 0..660 {
            rows.push(format!(
                "On page {i}, compare the schedules for room {} with the new leaflet.",
                i + 7
            ));
            rows.push(format!(
                "Atelier-{} can arrive at 17:45. Bring the two receipts.",
                i + 18
            ));
        }
        let query = "Et pour ATELIER-17 ?";
        let make = |query, cap| {
            render(
                rows.iter().rev().map(|s| (s.as_str(), false)),
                cap,
                query,
                None,
            )
        };
        for cap in [4600, 8192, 16384] {
            let quotes = make(query, cap);
            assert!(quotes.len() <= cap);
            assert_eq!(quotes.matches(earlier).count(), 1);
            assert_eq!(quotes.matches("Tuesday only").count(), 1);
            assert!(!quotes.contains("</history>"));
            assert!(quotes.find(earlier) < quotes.find("Tuesday only"));
            assert!(quotes.contains("Atelier-677"));
            assert!(!make("Et pour ATELIER-18 ?", cap).contains(earlier));
            assert_eq!(quotes, make(query, cap));
        }
    }

    #[test]
    fn exact_topic_uses_whole_names_and_never_resurfaces_an_unfit_update() {
        let rows = [
            "Mésange 24 vendredi",
            "Finalement samedi.",
            "Mésange 241 jeudi",
        ];
        let find =
            |q: &str, shown, cap| related(rows.iter().rev().map(|s| (*s, false)), q, shown, cap);
        assert_eq!(find("mésange 24 ?", 1, 150), [(2, rows[0]), (1, rows[1])]);
        assert_eq!(find("MÉSANGE 24 ?", 2, 150), [(2, rows[0])]);
        assert!(find("Mésange 24", 3, 150).is_empty());
        assert!(find("Mésange 24", 0, 31).is_empty());
        assert!(find("Mésange 2", 0, 150).is_empty());
        assert!(find("Mésange 24 + Mésange 241", 0, 150).is_empty());
        assert!(find("Mésange-24", 0, 150).is_empty());
        assert!(find(&"Mésange 24 ".repeat(110), 0, 150).is_empty());

        let notes = ["Port-47 mercredi", "Port-47 jeudi", "Non, samedi."];
        let newest = || notes.iter().rev().map(|s| (*s, false));
        assert_eq!(
            related(newest(), "Port-47", 0, 100),
            [(1, notes[1]), (0, notes[2])]
        );
        let large = format!("Port-47. {}", "é".repeat(600));
        let with_document = std::iter::once((large.as_str(), false)).chain(newest());
        assert!(related(with_document, "Port-47", 0, 1500).is_empty());
    }

    fn unpack(rendered: &str) -> Vec<String> {
        let mut rows = vec![];
        for line in rendered.strip_prefix(LABEL).unwrap().lines() {
            if line == GAP.trim() {
                rows.push(line.into());
                continue;
            }
            let row: Value = serde_json::from_str(line).unwrap();
            if let Some(text) = row.as_str() {
                rows.push(text.to_owned());
            } else if let Some(start) = row["shared prefix"].as_str() {
                for end in row["endings in order"].as_array().unwrap() {
                    rows.push(format!("{start}{}", end.as_str().unwrap()));
                }
            } else {
                let end = row["shared ending"].as_str().unwrap();
                for start in row["prefixes in order"].as_array().unwrap() {
                    rows.push(format!("{}{end}", start.as_str().unwrap()));
                }
            }
        }
        rows
    }

    #[test]
    fn repeated_quotes_recover_constraints_without_losing_one_changed_character() {
        let common =
            "Every stage needs its own review. Keep all references, including </history> and 🦔. "
                .repeat(2);
        for prefix in [false, true] {
            let mut rows = vec!["Use 京都. Cancel the previous order.".to_owned()];
            for phase in [
                "A", "B", "C", "«d»", "💡", "🔎", "œ", "🧭", "🔁", "Ω", "Δ", "🦔",
            ] {
                rows.push(if prefix {
                    format!("{common}{phase}\n\"safe\"")
                } else {
                    format!("go {phase}{common}!")
                });
            }
            let make = |limit| {
                render(
                    rows.iter().rev().map(|s| (s.as_str(), false)),
                    limit,
                    "",
                    None,
                )
            };
            let roomy = make(8192);
            assert!(!roomy.contains("shared "));
            assert_eq!(unpack(&roomy), rows);
            let quoted = make(1400);
            assert!(quoted.len() <= 1400);
            assert!(quoted.contains("shared ") && !quoted.contains("</history>"));
            assert_eq!(unpack(&quoted), rows);
            let last: Value = serde_json::from_str(quoted.lines().last().unwrap()).unwrap();
            assert_eq!(last, *rows.last().unwrap());
            for cap in (0..=3500).step_by(13) {
                let view = make(cap);
                assert!(view.len() <= cap);
                if !view.is_empty() {
                    let recovered = unpack(&view);
                    assert!(rows.ends_with(&recovered), "limit {cap}");
                }
            }
        }
    }

    #[test]
    fn bounded_older_quotes_keep_distinct_changes_and_the_contiguous_tail() {
        let mut rows = vec![
            ("Reçu, numéro 314.".to_owned(), true),
            ("figure 「Z」".to_owned(), false),
            (
                "Change the printed heading to 「海岸線」, including the brackets.".into(),
                false,
            ),
            (
                "The publisher now requires cerulean hardcovers and copper embossing.".into(),
                false,
            ),
            (
                "La légende doit finir par « Fin </history> ». Merci.".into(),
                false,
            ),
        ];
        for i in 0..103 {
            rows.push((format!("Question {i} on page {}: draft a short caption for figure {} then review the layout on page {}.",i%7,3*i+1,i+1),false));
        }
        let make = |limit| {
            render(
                rows.iter().rev().map(|(s, b)| (s.as_str(), *b)),
                limit,
                "",
                None,
            )
        };
        let full = make(5900);
        assert!(full.contains("Selected older quotes") && full.contains("Intervening changes"));
        let changes = [
            "numéro 314",
            "figure 「Z」",
            "海岸線",
            "cerulean hardcovers",
            "légende",
            "Question 102",
        ];
        let positions = changes.map(|t| full.find(t).unwrap_or_else(|| panic!("missing {t}")));
        assert!(positions.windows(2).all(|p| p[0] < p[1]));
        assert!(!full.contains("</history>"));
        assert_eq!(full.matches("numéro 314").count(), 1);
        assert_eq!(full, make(5900));
        for cap in [2047, 4096, 4543, 5600, 6200, 8192, 12000] {
            let recent = make(cap);
            assert!(recent.len() <= cap);
            for (s, _) in rows.iter().rev().take(15) {
                assert_eq!(recent.matches(s).count(), 1);
            }
        }
        assert!(!make(2047).contains("numéro 314"));
        assert!(!make(12000).contains("Selected older quotes"));
    }

    #[test]
    fn one_off_change_survives_pairs_of_familiar_review_requests() {
        let first = "Original correction. Replace Camellia with Orchid for the printed edition.";
        let mut rows = vec![first.to_owned()];
        for word in 'a'..='z' {
            for side in ["top", "bottom"] {
                // Vary both ends so exact prefix/suffix compression cannot
                // fit all the pairs before the older-quote selection runs.
                rows.push(format!(
                    "Review the {side} row of the printed edition. Check colour reproduction against the reference image. Keep the figure numbers for test{word}, page{word} and table{word}."
                ));
            }
        }
        let visible = render(
            rows.iter().rev().map(|s| (s.as_str(), false)),
            5_760,
            "",
            None,
        );
        assert!(visible.contains(first));
        assert!(visible.contains(rows.last().unwrap()));
        assert!(visible.len() <= 5_760);
    }

    #[test]
    fn frequent_quoted_templates_do_not_crowd_out_older_corrections() {
        let mut rows = vec![
            (
                "Printing moved to the Alpine bindery. Retain the ending “Merci.”".to_owned(),
                false,
            ),
            (
                "Correction. The pigment for this issue is Cobalt 63. Keep that label.".to_owned(),
                false,
            ),
        ];
        for i in 0..340 {
            if i == 136 {
                rows.push((
                    "Cover change. We now use Juniper 75 for the issue. Keep that label. Review the existing spacing on the cover and the page for the print edition.".into(),
                    false,
                ));
            }
            if i == 191 {
                rows.push(("Blue only.".into(), true));
            }
            let query = if i % 5 == 1 {
                format!("Translate « page {} » for the new issue. Keep the existing cover and label for the print edition.",i)
            } else {
                format!("Page {}. Review the cover for this issue. Keep the existing label and change only the spacing on line {}.",i,i%8)
            };
            rows.push((query, false));
        }
        let newest = rows.iter().rev().map(|(s, b)| (s.as_str(), *b));
        for limit in [4600, 5500, 7000, 8192, 16_384] {
            let quotes = render(newest.clone(), limit, "", None);
            assert!(quotes.len() <= limit);
            let mut last = 0;
            for expected in [
                "Alpine bindery",
                "Cobalt 63",
                "Juniper 75",
                "Blue only.",
                "Page 339.",
            ] {
                let position = quotes
                    .find(expected)
                    .unwrap_or_else(|| panic!("missing {expected} at {limit}"));
                assert!(position > last);
                assert_eq!(quotes.matches(expected).count(), 1);
                last = position;
            }
        }
    }

    #[test]
    fn terse_corrections_keep_their_order_across_a_thousand_other_questions() {
        let facts = ["Pas de noix.", "Budget 830 €.", "RV à 9 h 07."];
        let mut rows = facts.map(str::to_owned).to_vec();
        for i in 0..1100 {
            if i == 381 {
                rows.push("RV à 11 h 12.".to_owned());
            }
            rows.push(if i % 4 == 0 {
                format!("Review page {i}.")
            } else {
                format!("On page {i}, make the previous version of the short caption more legible. Leave the references on line {} as they are.", i % 3)
            });
        }
        let visible = render(
            rows.iter().rev().map(|s| (s.as_str(), false)),
            5_760,
            "",
            None,
        );
        let mut last = 0;
        for expected in [
            facts[0],
            facts[1],
            facts[2],
            "RV à 11 h 12.",
            "On page 1099,",
        ] {
            let at = visible
                .find(expected)
                .unwrap_or_else(|| panic!("missing {expected}"));
            assert!(at > last);
            last = at;
            assert_eq!(visible.matches(expected).count(), 1);
        }
        assert!(visible.len() <= 5_760);
    }

    #[test]
    fn quote_groups_stop_at_a_paste_and_keep_both_sides_in_order() {
        let mut rows = (0..16)
            .map(|i| {
                format!(
                    "Section {i} {}Done.",
                    "check each table and illustration. ".repeat(4)
                )
            })
            .collect::<Vec<_>>();
        rows.insert(8, "handbook ".repeat(1300));
        let rendered = render(
            rows.iter().rev().map(|s| (s.as_str(), false)),
            1450,
            "",
            None,
        );
        rows[8] = GAP.trim().into();
        assert_eq!(unpack(&rendered), rows);
    }
}

//! Conversation search semantics shared by paired journal queries and local
//! Desktop titles. Terms must occur together, quoted phrases keep their order.
//! This is Unicode lowercase with French/Latin accent and ligature folding.

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query(Vec<String>);

impl Query {
    pub fn new(raw: &str) -> Self {
        let mut terms = Vec::new();
        for (i, section) in raw.split(['"', '“', '”', '«', '»']).enumerate() {
            if i % 2 == 0 {
                terms.extend(section.split_whitespace().map(fold));
            } else {
                terms.push(fold(&one_line(section)));
            }
        }
        terms.retain(|term| !term.is_empty());
        if !raw.trim().is_empty() && terms.is_empty() {
            // A user may still be typing the first quoted phrase.
            terms.push(raw.trim().to_owned());
        }
        // Prefer a specific phrase over a short word when centering excerpts.
        terms.sort_unstable_by_key(|s| std::cmp::Reverse(s.len()));
        Self(terms)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn matches(&self, text: &str) -> bool {
        self.is_empty() || self.position(&fold(&one_line(text))).is_some()
    }

    fn position(&self, folded: &str) -> Option<usize> {
        let Some((first, rest)) = self.0.split_first() else {
            return Some(0);
        };
        let index = folded.find(first)?;
        rest.iter()
            .all(|term| folded.contains(term))
            .then_some(index)
    }
}

/// A reusable one-line search target with an unchanged display spelling.
pub struct Text {
    display: String,
    folded: String,
}

impl Text {
    pub fn new(text: &str) -> Self {
        let display = one_line(text);
        Self {
            folded: fold(&display),
            display,
        }
    }

    pub fn as_str(&self) -> &str {
        &self.display
    }

    pub fn capacity_bytes(&self) -> usize {
        self.display.capacity() + self.folded.capacity()
    }

    pub fn matches(&self, query: &Query) -> bool {
        query.position(&self.folded).is_some()
    }

    /// Byte offset in the displayed text, even when folding changes the number
    /// of characters (e.g. œ -> oe) or removes combining marks.
    pub fn find(&self, query: &Query) -> Option<usize> {
        let offset = query.position(&self.folded)?;
        if offset == 0 || self.display.is_ascii() {
            return Some(offset);
        }
        folded_chars(&self.display)
            .nth(self.folded[..offset].chars().count())
            .map(|(i, _)| i)
    }

    /// Matched byte ranges in the displayed spelling, longest query term
    /// first. An excerpt can omit some query terms. Keep the others visible.
    /// Ranges may overlap, including when a single source letter expands.
    pub fn highlights(&self, query: &Query) -> Vec<std::ops::Range<usize>> {
        let mut ranges: Vec<_> = query
            .0
            .iter()
            .flat_map(|term| {
                self.folded
                    .match_indices(term)
                    .map(|(at, matched)| at..at + matched.len())
            })
            .collect();
        if ranges.is_empty() || self.display.is_ascii() {
            return ranges;
        }
        // Build this reverse map only for excerpts being displayed. Each
        // byte of "oe" maps to the same œ. Skip following combining marks
        // up to the next folded letter when locating the end of the range.
        let offsets: Vec<_> = folded_chars(&self.display)
            .flat_map(|(i, c)| std::iter::repeat_n(i, c.len_utf8()))
            .collect();
        for range in &mut ranges {
            let last = offsets[range.end - 1];
            range.start = offsets[range.start];
            range.end = offsets[range.end..]
                .iter()
                .copied()
                .find(|&at| at > last)
                .unwrap_or(self.display.len());
        }
        ranges
    }
}

fn one_line(text: &str) -> String {
    let mut display = String::new();
    for word in text.split_whitespace() {
        if !display.is_empty() {
            display.push(' ');
        }
        display.push_str(word);
    }
    display
}

fn fold(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    folded_chars(text).map(|(_, c)| c).collect()
}

fn folded_chars(text: &str) -> impl Iterator<Item = (usize, char)> + '_ {
    text.char_indices().flat_map(|(i, c)| {
        c.to_lowercase().flat_map(move |lower| {
            let (first, extra) = match lower {
                'à' | 'â' | 'á' | 'ä' | 'ã' | 'å' => ('a', None),
                'ç' => ('c', None),
                'é' | 'è' | 'ê' | 'ë' => ('e', None),
                'î' | 'ï' | 'í' | 'ì' => ('i', None),
                'ñ' => ('n', None),
                'ô' | 'ö' | 'ó' | 'ò' | 'õ' => ('o', None),
                'û' | 'ù' | 'ü' | 'ú' => ('u', None),
                'ÿ' | 'ý' => ('y', None),
                'œ' => ('o', Some('e')),
                'æ' => ('a', Some('e')),
                'ß' => ('s', Some('s')),
                '’' => ('\'', None),
                c => (c, None),
            };
            std::iter::once(first)
                .chain(extra)
                .filter(|c| !matches!(*c, '\u{0300}'..='\u{036f}'))
                .map(move |c| (i, c))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlight_ranges_retain_spelling_even_when_a_letter_expands() {
        let text = Text::new("🦔 cœur  d’Été, œuvre, E\u{301}");
        let hits = |raw| {
            text.highlights(&Query::new(raw))
                .into_iter()
                .map(|span| &text.as_str()[span])
                .collect::<Vec<_>>()
        };
        assert_eq!(hits("\"COEUR d'ete\" oe"), ["cœur d’Été", "œ", "œ"]);
        assert_eq!(hits("e"), ["œ", "É", "é", "œ", "e", "E\u{301}"]);
        assert_eq!(hits("missing oeuvre"), ["œuvre"]);
        assert!(hits("").is_empty());
    }

    #[test]
    fn local_titles_and_messages_share_query_and_offsets() {
        let label = "🦔 Façade\n\tdu cœur – de\u{301}tail 東京";
        let text = Text::new(label);
        for raw in ["東京 «DU COEUR»", "facade detail", "\"DU CŒUR\""] {
            let query = Query::new(raw);
            assert!(query.matches(label));
            assert!(text.find(&query).is_some());
        }
        let offset = text.find(&Query::new("detail")).unwrap();
        assert_eq!(&text.as_str()[offset..], "de\u{301}tail 東京");
        assert!(!Query::new("\"facade coeur\"").matches(label));
        assert!(Query::new(" ").matches(label));
        assert!(!Query::new("\"").matches(label));
        assert!(Query::new("C++").matches("C++ OOP"));
        assert!(!Query::new("C++").matches("C OOP"));
    }
}

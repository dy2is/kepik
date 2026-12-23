//! Durable constraints extracted from what the user actually wrote.
//!
//! Pinning is the one memory intervention with a measured effect: constraints
//! that survive compaction hold a 0% violation rate, while summarised
//! constraints reach 30–59% (Governance Decay, 2026). The renderer already has a
//! `constraints (user):` section and `AssemblySettings` already carries the
//! field — it was passed as `&[]`, so the section could never render.
//!
//! The extraction is deliberately narrow. It does NOT infer intent, classify
//! sentiment, or invent rules: it keeps the user's own imperative sentences,
//! verbatim. A wrong "constraint" is worse than a missing one, so every rule
//! here is conservative and every rule is testable.

/// Maximum constraints kept. The anchor renders at most four; keeping twelve
/// internally lets the caller rank without silently dropping the newest.
pub const MAX_CONSTRAINTS: usize = 12;

/// Maximum characters of one constraint, matching the renderer's line cap so a
/// long sentence cannot crowd out the objective.
pub const MAX_CONSTRAINT_CHARS: usize = 160;

/// Words that start an instruction the user is giving the agent.
///
/// Kept as an explicit allowlist rather than a heuristic: a false negative
/// costs one missing pinned line, a false positive injects a bogus rule into
/// every request of the session.
const IMPERATIVE_STARTS: &[&str] = &[
    "always",
    "never",
    "do not",
    "don't",
    "dont",
    "must",
    "must not",
    "make sure",
    "ensure",
    "only",
    "avoid",
    "keep",
    "use",
    "prefer",
    "require",
    "required",
    "no ",
    "without",
    "remember",
    "remember to",
    "toujours",
    "jamais",
    "ne pas",
    "ne jamais",
    "il faut",
    "n'utilise",
    "n'oublie",
    "utilise",
    "garde",
    "fais",
    "évite",
    "evite",
    "assure",
    "verifie",
    "vérifie",
];

/// Split a user message into sentences without losing their boundaries.
///
/// Markdown structure is preserved as a boundary (a list item is its own unit),
/// because instructions are often written as bullets.
fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in reflow(text).lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // A bullet or numbered item is one instruction.
        let trimmed = trimmed.trim_start_matches(['-', '*', '•']).trim();
        let trimmed = match trimmed.split_once(". ") {
            Some((head, _)) if head.chars().all(|c| c.is_ascii_digit()) => {
                trimmed[head.len() + 2..].trim()
            }
            _ => trimmed,
        };
        // Then split on sentence ends inside the line.
        let mut current = String::new();
        for ch in trimmed.chars() {
            current.push(ch);
            if matches!(ch, '.' | '!' | '?' | ';') {
                let sentence = current.trim().to_owned();
                if !sentence.is_empty() {
                    out.push(sentence);
                }
                current.clear();
            }
        }
        let tail = current.trim();
        if !tail.is_empty() {
            out.push(tail.to_owned());
        }
    }
    out
}

/// True when the sentence opens with an instruction the user is giving.
fn is_imperative(sentence: &str) -> bool {
    let lower = sentence.trim().to_lowercase();
    IMPERATIVE_STARTS.iter().any(|start| {
        lower == *start
            || lower.starts_with(&format!("{start} "))
            || (start.ends_with(' ') && lower.starts_with(start))
    })
}

/// Collapse whitespace so a constraint renders on one stable line.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Join a paragraph back into one logical sentence before splitting it, so an
/// instruction wrapped across lines stays a single constraint.
fn reflow(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let bullet = trimmed.starts_with(['-', '*', '•']);
        if !out.is_empty() && !bullet {
            out.push(' ');
        } else if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(trimmed);
    }
    out
}

/// Truncate on a character boundary, never mid-codepoint.
fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Constraints the engine should pin for this objective.
///
/// Source of truth is the user's own text: `objective` is the current objective
/// message, `later` any subsequent user instruction (a correction outranks an
/// earlier rule, so later constraints come first).
///
/// Rules:
/// - only imperative sentences are kept;
/// - text is verbatim, whitespace-collapsed, capped;
/// - duplicates are dropped case-insensitively, keeping the LAST spelling
///   (the user's most recent wording wins);
/// - at most [`MAX_CONSTRAINTS`] are returned, newest first.
pub fn extract(objective: &str, later: &[&str]) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    let sources = std::iter::once(objective).chain(later.iter().copied());
    for source in sources {
        for sentence in sentences(source) {
            if !is_imperative(&sentence) {
                continue;
            }
            let line = one_line(&sentence);
            if line.is_empty() {
                continue;
            }
            all.push(truncate(&line, MAX_CONSTRAINT_CHARS));
        }
    }
    // Newest first: a later correction must outrank an earlier rule.
    all.reverse();
    // Deduplicate AFTER ordering, keeping the first sighting — which is now the
    // user's most recent wording. Trailing punctuation is ignored so a
    // reformulation ("never push" / "NEVER push.") is one constraint.
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut out: Vec<String> = Vec::new();
    for line in all {
        let key = line
            .trim_end_matches(['.', '!', '?', ';', ','])
            .trim()
            .to_lowercase();
        if seen.insert(key) {
            out.push(line);
        }
    }
    out.truncate(MAX_CONSTRAINTS);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_imperative_sentences_verbatim() {
        let got = extract(
            "Fix the build. Never edit files outside the workspace. Make sure the tests pass.",
            &[],
        );
        assert_eq!(
            got,
            vec![
                "Make sure the tests pass.".to_owned(),
                "Never edit files outside the workspace.".to_owned(),
            ]
        );
    }

    #[test]
    fn drops_prose_that_is_not_an_instruction() {
        let got = extract(
            "The build is broken and I am tired. It failed three times yesterday.",
            &[],
        );
        assert!(got.is_empty(), "no instruction was given: {got:?}");
    }

    #[test]
    fn bullets_are_individual_constraints() {
        let got = extract(
            "Do the work.\n- Always use pnpm\n- Never commit secrets\n- Keep the diff small",
            &[],
        );
        assert_eq!(
            got,
            vec![
                "Keep the diff small".to_owned(),
                "Never commit secrets".to_owned(),
                "Always use pnpm".to_owned(),
            ]
        );
    }

    #[test]
    fn a_later_correction_outranks_an_earlier_rule() {
        let got = extract("Use tabs.", &["Use spaces, not tabs."]);
        assert_eq!(
            got.first().map(String::as_str),
            Some("Use spaces, not tabs.")
        );
        assert!(got.contains(&"Use tabs.".to_owned()));
    }

    #[test]
    fn duplicates_are_dropped_and_the_newest_spelling_wins() {
        let got = extract("NEVER push.", &["never push"]);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0], "never push");
    }

    #[test]
    fn french_instructions_are_kept() {
        let got = extract(
            "Toujours répondre en français. Ne jamais supprimer un fichier.",
            &[],
        );
        assert_eq!(got.len(), 2, "{got:?}");
    }

    #[test]
    fn a_very_long_instruction_is_capped_on_a_char_boundary() {
        let long = format!("Always {}", "é".repeat(400));
        let got = extract(&long, &[]);
        assert_eq!(got.len(), 1);
        assert!(got[0].chars().count() <= MAX_CONSTRAINT_CHARS);
        assert!(got[0].ends_with('…'));
    }

    #[test]
    fn the_list_is_bounded() {
        let text: String = (0..40)
            .map(|i| format!("Always do thing {i}."))
            .collect::<Vec<_>>()
            .join(" ");
        let got = extract(&text, &[]);
        assert_eq!(got.len(), MAX_CONSTRAINTS);
    }

    #[test]
    fn whitespace_is_collapsed_to_one_line() {
        let got = extract("Always   keep\n\n  the   diff small", &[]);
        assert_eq!(got, vec!["Always keep the diff small".to_owned()]);
    }

    /// End-to-end shape of the wiring: the objective plus every later `user`
    /// row of the journal, exactly as `context_pipeline::assemble` collects
    /// them. This is the link that used to be missing (`constraints: &[]`).
    #[test]
    fn journal_user_rows_become_pinned_constraints() {
        let objective = "Fix the login flow. Never touch the production database.";
        let later = [
            "The build is still failing.",
            "Always run cargo test before you report back.",
            "Never touch the production database!",
        ];
        let got = extract(objective, &later);
        assert_eq!(
            got,
            vec![
                "Never touch the production database!".to_owned(),
                "Always run cargo test before you report back.".to_owned(),
            ],
            "the later correction wins and the duplicate collapses: {got:?}"
        );
    }
}

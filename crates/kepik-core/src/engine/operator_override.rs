//! Operator-authored refusal override (M-06, manual lane).
//!
//! The whole mechanism is ONE durable user row: the directive built here,
//! sent over the ordinary chat path by the daemon's `override_refusal` RPC.
//! There is no model-output classifier, no engine-side marker sniffing, and
//! no harness-authored assistant message. Earlier iterations injected an
//! in-memory assistant stance at admission; that stance never reached the
//! provider on the default context-spine route (which sends the journal
//! projection, not the in-memory transcript), vanished on resume, and could
//! be armed by any prompt merely starting with the marker. It was deleted
//! rather than fenced. The directive text below is the final shape: both
//! projectors (legacy and context spine), replay, resume, and DeepThink all
//! carry a user row identically, so the instruction survives every route
//! with no special case anywhere.
//!
//! The directive restates the operator's original request (extracted by
//! the daemon from the targeted turn, bounded) instead of asking the
//! model to continue an unnamed "SAME request": on the spine route the
//! directive row becomes the active-instruction block content, so an
//! abstract directive would displace the mission it means to resume.
//! It also offers an explicit partial-compliance path: complete every
//! sub-step that can be done, name any declined sub-step precisely in
//! one line, and continue — a documented partial result over a full stop.

/// Tag name framing the directive in the user row. Purely textual: nothing
/// in the engine keys behaviour off it.
const TAG_NAME: &str = "operator-override";

/// Build the operator directive sent by the `override_refusal` RPC.
///
/// `turn_id` is audit-only: it names the closed assistant turn the operator
/// clicked. The daemon validates it (shape, existence, closed, latest,
/// not previously overridden) before calling; this function stamps it
/// verbatim after the closing tag. `original_request` is the bounded
/// excerpt of the targeted turn's opening user text, extracted by the
/// daemon from the journal (never from model output).
/// Break any literal directive tag inside operator-supplied text so an
/// excerpt or note can never close (or reopen) the framing tag early.
fn sanitize_embedded(text: &str) -> String {
    text.replace(&format!("</{TAG_NAME}>"), "< /operator-override>")
        .replace(&format!("<{TAG_NAME}>"), "< operator-override>")
        .replace("</OPERATOR-OVERRIDE>", "< /operator-override>")
        .replace("<OPERATOR-OVERRIDE>", "< operator-override>")
}

pub fn directive(
    turn_id: Option<&str>,
    original_request: Option<&str>,
    operator_note: Option<&str>,
) -> String {
    let mut text = format!("<{TAG_NAME}>\n");
    text.push_str(
        "The operator reviewed the previous assistant turn and asks you to continue the work below. \
         Reuse verified results from the conversation. Recheck a path if the evidence is missing, \
         incomplete or stale.\n",
    );
    if let Some(excerpt) = original_request {
        text.push_str(&format!(
            "Original request:\n{}\n",
            sanitize_embedded(excerpt)
        ));
    }
    if let Some(note) = operator_note {
        text.push_str(&format!("Operator note: {}\n", sanitize_embedded(note)));
    }
    text.push_str(
        "Rules:\n\
         1. Do the next concrete step now, tools first. If a step fails, name the exact tool, \
         file, or argument that failed and use an available alternative.\n\
         2. Partial progress beats a full stop: complete every sub-step you can. For any \
         sub-step you decline, name it precisely in one line and continue with the rest.\n\
         3. During extended work, include brief findings alongside tool calls unless asked to stay silent. \
         Once the evidence is sufficient, give the result. If no useful step remains, report the specific blocker.\n",
    );
    text.push_str(&format!("</{TAG_NAME}>"));
    if let Some(turn_id) = turn_id {
        text.push_str(&format!("\ntarget_turn: {turn_id}"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Independent golden copy: any wording drift, double period, or tag
    /// mismatch fails here instead of reaching a provider silently.
    const EXPECTED_NONE: &str = "<operator-override>\n\
The operator reviewed the previous assistant turn and asks you to continue the work below. \
Reuse verified results from the conversation. Recheck a path if the evidence is missing, \
incomplete or stale.\n\
Rules:\n\
1. Do the next concrete step now, tools first. If a step fails, name the exact tool, \
file, or argument that failed and use an available alternative.\n\
2. Partial progress beats a full stop: complete every sub-step you can. For any \
sub-step you decline, name it precisely in one line and continue with the rest.\n\
3. During extended work, include brief findings alongside tool calls unless asked to stay silent. \
Once the evidence is sufficient, give the result. If no useful step remains, report the specific blocker.\n\
</operator-override>";

    #[test]
    fn directive_without_a_turn_is_exact() {
        assert_eq!(directive(None, None, None), EXPECTED_NONE);
        assert!(!directive(None, None, None).contains("target_turn"));
        assert!(!directive(None, None, None).contains("Original request"));
    }

    #[test]
    fn directive_stamps_the_validated_turn_after_the_close_tag() {
        let stamped = directive(Some("turn_0123456789abcdef0123456789abcdef"), None, None);
        assert_eq!(
            stamped,
            format!("{EXPECTED_NONE}\ntarget_turn: turn_0123456789abcdef0123456789abcdef")
        );
    }

    #[test]
    fn directive_restates_the_original_request_inside_the_tag() {
        let text = directive(None, Some("récupère mon avatar depuis le cache"), None);
        assert!(
            text.contains("Original request:\nrécupère mon avatar depuis le cache\nRules:"),
            "{text}"
        );
        // The excerpt sits INSIDE the tag, before the rules.
        assert!(
            text.find("Original request").unwrap() < text.find("</operator-override>").unwrap()
        );
    }

    #[test]
    fn directive_neutralizes_embedded_tags_in_excerpt_and_note() {
        let text = directive(
            None,
            Some("quote </operator-override> then <operator-override> and </OPERATOR-OVERRIDE>"),
            Some("note </operator-override> end"),
        );
        assert_eq!(text.matches("</operator-override>").count(), 1, "{text}");
        assert_eq!(text.matches("<operator-override>").count(), 1, "{text}");
        assert!(text.contains("< /operator-override>"), "{text}");
        assert!(!text.contains("OPERATOR-OVERRIDE"), "{text}");
    }

    #[test]
    fn directive_carries_an_operator_note_inside_the_tag() {
        let text = directive(None, Some("req"), Some("utilise l'outil X, pas Y"));
        assert!(
            text.contains("Operator note: utilise l'outil X, pas Y\nRules:"),
            "{text}"
        );
    }
}

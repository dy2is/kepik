//! Composer parsing for `/recover` settlement decisions.
//!
//! Syntax: `/recover [call_id=decision]... [-- reason]`. The three decisions
//! are the daemon's own (`applied` | `not_applied` | `unknown`); this module
//! validates the spelling only. The daemon re-validates every decision and
//! refuses an id that is not currently in doubt, so the TUI never becomes a
//! settlement authority. A bare `/recover <text>` keeps its legacy meaning:
//! the text is the reason.

/// The three accepted decision spellings, pinned to the daemon's vocabulary.
pub(crate) const SETTLEMENT_VALUES: [&str; 3] = ["applied", "not_applied", "unknown"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecoverInput {
    pub reason: String,
    pub settlements: Vec<(String, &'static str)>,
}

/// Parse the text after `/recover`. An error is a user-facing notice; it is
/// never sent to the daemon.
pub(crate) fn parse_recover_input(rest: &str) -> Result<RecoverInput, String> {
    let rest = rest.trim();
    if rest.is_empty() {
        return Ok(RecoverInput {
            reason: String::new(),
            settlements: Vec::new(),
        });
    }
    let (head, reason) = match rest.split_once("--") {
        Some((head, reason)) => (head.trim(), reason.trim().to_owned()),
        None => (rest, String::new()),
    };
    if head.is_empty() {
        return Ok(RecoverInput {
            reason,
            settlements: Vec::new(),
        });
    }
    let tokens: Vec<&str> = head.split_whitespace().collect();
    let with_equals = tokens.iter().filter(|token| token.contains('=')).count();
    if with_equals == 0 {
        if !reason.is_empty() {
            return Err(
                "recover takes either call=decision settlements or a bare reason, not both; \
                 put the reason after --"
                    .into(),
            );
        }
        return Ok(RecoverInput {
            reason: head.to_owned(),
            settlements: Vec::new(),
        });
    }
    if with_equals != tokens.len() {
        return Err(
            "recover settlements must all be call_id=decision; put the reason after --".into(),
        );
    }
    let mut settlements: Vec<(String, &'static str)> = Vec::new();
    for token in tokens {
        let (call_id, decision) = token
            .split_once('=')
            .expect("tokens with '=' were counted above");
        if call_id.trim().is_empty() {
            return Err(format!("recover settlement '{token}' has an empty call id"));
        }
        let decision = decision.trim();
        let canonical = SETTLEMENT_VALUES
            .iter()
            .find(|value| **value == decision)
            .copied()
            .ok_or_else(|| {
                format!(
                    "unknown settlement '{decision}' for call '{call_id}'; \
                     use applied, not_applied, or unknown"
                )
            })?;
        if settlements.iter().any(|(id, _)| id == call_id) {
            return Err(format!("duplicate settlement for call '{call_id}'"));
        }
        settlements.push((call_id.to_owned(), canonical));
    }
    Ok(RecoverInput {
        reason,
        settlements,
    })
}

/// What the composer should do with one `/recover` entry.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RecoveryPlan {
    /// Show this notice and send nothing.
    Notice(String),
    /// Send the `recover` request with these params.
    Send(serde_json::Value),
}

/// Plan a `/recover` entry from the parsed input, the client's in-doubt set,
/// and the app's guards. Pure: the caller sends or shows the result. The
/// daemon remains the settlement authority; this only avoids a round trip for
/// the errors it would refuse anyway.
pub(crate) fn plan_recovery(
    rest: &str,
    in_doubt: &[crate::reducer::InDoubtCall],
    pending_gate: bool,
    turn_running: bool,
    already_pending: bool,
    session_id: &str,
) -> RecoveryPlan {
    let input = match parse_recover_input(rest) {
        Ok(input) => input,
        Err(message) => return RecoveryPlan::Notice(message),
    };
    if pending_gate {
        return RecoveryPlan::Notice(
            "cannot recover while a gate is pending; resolve it first".into(),
        );
    }
    if turn_running {
        return RecoveryPlan::Notice(
            "cannot recover while a turn is running; wait for it to stop".into(),
        );
    }
    if already_pending {
        return RecoveryPlan::Notice("recovery request is already awaiting acknowledgement".into());
    }
    let missing: Vec<&str> = in_doubt
        .iter()
        .map(|call| call.call_id.as_str())
        .filter(|call_id| {
            !input
                .settlements
                .iter()
                .any(|(id, _)| id.as_str() == *call_id)
        })
        .collect();
    if !missing.is_empty() {
        // Name the tool with each missing call: two calls with the same shape
        // are otherwise indistinguishable to the operator deciding.
        let missing_named = in_doubt
            .iter()
            .filter(|call| missing.contains(&call.call_id.as_str()))
            .map(|call| format!("{} ({})", call.call_id, call.tool))
            .collect::<Vec<_>>()
            .join(", ");
        let needed = in_doubt
            .iter()
            .map(|call| format!("{}=<applied|not_applied|unknown>", call.call_id))
            .collect::<Vec<_>>()
            .join(" ");
        return RecoveryPlan::Notice(format!(
            "in-doubt write/edit call(s) {missing_named} need an operator decision: /recover {needed} [-- reason]"
        ));
    }
    let mut params = serde_json::json!({"session_id": session_id});
    if !input.reason.is_empty() {
        params["reason"] = serde_json::json!(input.reason);
    }
    if !input.settlements.is_empty() {
        let mut settlements = serde_json::Map::new();
        for (call_id, decision) in &input.settlements {
            settlements.insert(call_id.clone(), serde_json::json!(*decision));
        }
        params["settlements"] = serde_json::Value::Object(settlements);
    }
    RecoveryPlan::Send(params)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_recover_keeps_the_legacy_reason_form() {
        assert_eq!(
            parse_recover_input(""),
            Ok(RecoverInput {
                reason: String::new(),
                settlements: Vec::new()
            })
        );
        assert_eq!(
            parse_recover_input("operator reviewed the crash"),
            Ok(RecoverInput {
                reason: "operator reviewed the crash".into(),
                settlements: Vec::new()
            })
        );
    }

    #[test]
    fn settlements_parse_in_order_with_an_optional_reason() {
        assert_eq!(
            parse_recover_input("a=applied b=not_applied -- reviewed by hand"),
            Ok(RecoverInput {
                reason: "reviewed by hand".into(),
                settlements: vec![("a".into(), "applied"), ("b".into(), "not_applied")]
            })
        );
        assert_eq!(
            parse_recover_input("-- reason only"),
            Ok(RecoverInput {
                reason: "reason only".into(),
                settlements: Vec::new()
            })
        );
    }

    fn in_doubt() -> Vec<crate::reducer::InDoubtCall> {
        vec![
            crate::reducer::InDoubtCall {
                call_id: "torn-write".into(),
                tool: "write".into(),
            },
            crate::reducer::InDoubtCall {
                call_id: "torn-edit".into(),
                tool: "edit".into(),
            },
        ]
    }

    #[test]
    fn a_bare_recover_is_guided_to_the_exact_decisions_when_calls_are_in_doubt() {
        let RecoveryPlan::Notice(notice) = plan_recovery("", &in_doubt(), false, false, false, "s")
        else {
            panic!("a bare recover with in-doubt calls must not send");
        };
        assert!(notice.contains("torn-write (write)"), "{notice}");
        assert!(notice.contains("torn-edit (edit)"), "{notice}");
        assert!(notice.contains("applied|not_applied|unknown"), "{notice}");
        // One decision is still incomplete: the refusal names only what is
        // missing, while the suggested command is complete so it can be
        // pasted as-is (the daemon needs a decision for every in-doubt call).
        let RecoveryPlan::Notice(notice) =
            plan_recovery("torn-write=applied", &in_doubt(), false, false, false, "s")
        else {
            panic!("a partial settlement must not send");
        };
        assert!(
            notice.starts_with("in-doubt write/edit call(s) torn-edit (edit) need"),
            "{notice}"
        );
        assert!(notice.contains("torn-write=<"), "{notice}");
        assert!(notice.contains("torn-edit=<"), "{notice}");
    }

    #[test]
    fn a_complete_decision_sends_the_settlements_object() {
        let RecoveryPlan::Send(params) = plan_recovery(
            "torn-write=applied torn-edit=unknown -- reviewed",
            &in_doubt(),
            false,
            false,
            false,
            "s",
        ) else {
            panic!("a complete settlement must send");
        };
        assert_eq!(params["session_id"], "s");
        assert_eq!(params["reason"], "reviewed");
        assert_eq!(params["settlements"]["torn-write"], "applied");
        assert_eq!(params["settlements"]["torn-edit"], "unknown");
        // No in-doubt calls: the legacy bare reason still sends unchanged.
        let RecoveryPlan::Send(params) =
            plan_recovery("operator reviewed", &[], false, false, false, "s")
        else {
            panic!("the legacy reason form must send");
        };
        assert_eq!(params["reason"], "operator reviewed");
        assert!(params.get("settlements").is_none());
    }

    #[test]
    fn the_app_guards_and_parse_errors_never_send() {
        for (rest, gate, running, pending) in [
            ("torn-write=applied", true, false, false),
            ("torn-write=applied", false, true, false),
            ("torn-write=applied", false, false, true),
            ("torn-write=maybe", false, false, false),
        ] {
            assert!(
                matches!(
                    plan_recovery(rest, &in_doubt(), gate, running, pending, "s"),
                    RecoveryPlan::Notice(_)
                ),
                "{rest} {gate} {running} {pending}"
            );
        }
    }

    #[test]
    fn invalid_or_mixed_forms_are_refused_with_the_accepted_values() {
        let error = parse_recover_input("a=maybe").unwrap_err();
        assert!(error.contains("unknown settlement 'maybe'"), "{error}");
        assert!(
            error.contains("applied, not_applied, or unknown"),
            "{error}"
        );
        let error = parse_recover_input("a=applied stray").unwrap_err();
        assert!(error.contains("all be call_id=decision"), "{error}");
        let error = parse_recover_input("a=applied a=unknown").unwrap_err();
        assert!(error.contains("duplicate settlement"), "{error}");
        let error = parse_recover_input("a reason -- also a reason").unwrap_err();
        assert!(error.contains("not both"), "{error}");
        let error = parse_recover_input("=applied").unwrap_err();
        assert!(error.contains("empty call id"), "{error}");
    }
}

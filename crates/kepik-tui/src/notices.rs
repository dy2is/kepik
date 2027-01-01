//! Bounded, user-facing notice builders for routine command feedback.

use crate::commands::is_clear_command;
use crate::state::{GenerationState, ReviewSnapshot, TaskItem, ViewState};
use serde_json::Value;

/// Local lifecycle aliases are exact-only. Arguments remain ordinary daemon prompts.
pub(crate) fn is_quit_command(input: &str) -> bool {
    input == "/quit"
}

pub(crate) fn is_detach_command(input: &str) -> bool {
    input == "/detach"
}

/// `/find` is intentionally exact: arguments remain ordinary daemon prompts.
pub(crate) fn is_find_command(input: &str) -> bool {
    input == "/find"
}

/// Read-only projection aliases are intentionally exact: arguments and
/// prefixes remain ordinary daemon prompts.
pub(crate) fn is_tasks_command(input: &str) -> bool {
    input == "/tasks"
}

pub(crate) fn is_review_command(input: &str) -> bool {
    input == "/review"
}

/// `/info` (and its `/debug` alias) is a local, read-only diagnostics HUD.
/// Keep the match exact so arguments remain ordinary prompts, just like the
/// other local aliases. Marty UX wave D5: `/info` is the canonical name; the
/// `/debug` alias stays so existing muscle memory and fixtures keep working.
pub(crate) fn is_debug_command(input: &str) -> bool {
    input == "/info" || input == "/debug"
}

pub(crate) const MAX_DEBUG_NOTICE_CHARS: usize = 768;

pub(crate) fn generation_label(generation: GenerationState) -> &'static str {
    match generation {
        GenerationState::Idle => "idle",
        GenerationState::Waiting => "waiting",
        GenerationState::Generating => "generating",
        GenerationState::Suspended => "suspended",
        GenerationState::Error => "error",
    }
}

/// Reduce a free-form notice to a stable class. Diagnostics must not echo the
/// notice: daemon errors can contain transcript text, IDs, URLs, or secrets.
pub(crate) fn debug_notice_class(notice: Option<&str>) -> &'static str {
    // Error text is intentionally discarded after a small scan window; this
    // keeps diagnostics bounded even if a daemon supplied an oversized error.
    let notice = notice
        .unwrap_or_default()
        .chars()
        .take(256)
        .flat_map(char::to_lowercase)
        .collect::<String>();
    if notice.is_empty() {
        "none"
    } else if notice.contains("reconnect") || notice.contains("reattach") {
        "reconnect"
    } else if notice.contains("gate") {
        "gate"
    } else if notice.contains("model") {
        "model"
    } else if notice.contains("context") {
        "context"
    } else if notice.contains("send") || notice.contains("deliver") {
        "delivery"
    } else if notice.contains("error")
        || notice.contains("fail")
        || notice.contains("refus")
        || notice.contains("uncertain")
    {
        "error"
    } else {
        "other"
    }
}

/// Format local UI state only. This deliberately accepts scalar counts and
/// booleans rather than daemon payloads, and includes no transcript content,
/// IDs, endpoint data, model names, provider data, or journal rows.
#[allow(clippy::too_many_arguments)]
pub(crate) fn debug_notice(
    connection_label: &str,
    generation: GenerationState,
    entry_count: usize,
    task_count: usize,
    queue_count: usize,
    wrapped_lines: usize,
    viewport_height: usize,
    max_scroll: usize,
    find_hits: usize,
    focus_mode: bool,
    pending_gate: bool,
    pending_model: bool,
    pending_context: bool,
    pending_chat: bool,
    reconnect_attempt: u32,
    last_notice: Option<&str>,
) -> String {
    // Connection labels are local state, but only the two labels produced by
    // the reducer are meaningful. Unknown input is intentionally collapsed.
    let connection = match connection_label {
        "connected" | "disconnected" => connection_label,
        _ => "unknown",
    };
    let notice = format!(
        "info: conn={connection} gen={} entries={entry_count} tasks={task_count} queue={queue_count} wrapped={wrapped_lines} viewport={viewport_height} max_scroll={max_scroll} find={find_hits} focus={} gate={} model={} context={} chat={} reconnect={} notice={}",
        generation_label(generation),
        if focus_mode { "focus" } else { "transcript" },
        pending_gate,
        pending_model,
        pending_context,
        pending_chat,
        reconnect_attempt,
        debug_notice_class(last_notice),
    );
    notice.chars().take(MAX_DEBUG_NOTICE_CHARS).collect()
}

/// `/queue` is a local read-only HUD. Arguments and prefixes remain ordinary
/// daemon prompts, so only the exact token is consumed.
pub(crate) fn is_queue_command(input: &str) -> bool {
    input == "/queue"
}

/// Consume commands that are listed for discoverability but have no safe
/// implementation in an attached TUI. All registered slash commands are now
/// supported locally or via the daemon, so this returns `None`.
pub(crate) fn unsupported_command_notice(_input: &str) -> Option<&'static str> {
    None
}

pub(crate) fn format_undo_notice(result: &Value) -> String {
    let undone = result
        .get("undone_turns")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    let remaining = result
        .get("remaining_events")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mutations = result
        .get("file_mutations_present")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if mutations {
        format!(
            "undid {undone} turn ({remaining} events left); workspace file edits remain on disk"
        )
    } else {
        format!("undid {undone} turn ({remaining} events left)")
    }
}

pub(crate) fn format_rewind_notice(result: &Value) -> String {
    let rewound = result
        .get("rewound_turns")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    let remaining = result
        .get("remaining_events")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mutations = result
        .get("file_mutations_present")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let noun = if rewound == 1 { "turn" } else { "turns" };
    if mutations {
        format!(
            "rewound {rewound} {noun} ({remaining} events left); workspace file edits remain on disk"
        )
    } else {
        format!("rewound {rewound} {noun} ({remaining} events left)")
    }
}

pub(crate) fn format_fork_notice(result: &Value) -> Option<(String, String)> {
    let new_id = result
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())?
        .to_owned();
    let copied = result
        .get("copied_events")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let notice = format!("Forked session -> {new_id} ({copied} events)");
    Some((new_id, notice))
}

pub(crate) fn format_tools_notice(result: &Value) -> String {
    let posture = result
        .get("effects_posture")
        .and_then(Value::as_str)
        .unwrap_or("off");
    let read_only = result
        .get("read_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let tools = result
        .get("tools")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(crate::tool_grouping::tool_word)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let tools_label = if tools.is_empty() {
        "none".to_owned()
    } else {
        tools
    };
    let mode = if read_only { " (read-only)" } else { "" };
    format!("tools [{posture}{mode}]: {tools_label}")
}

pub(crate) fn format_history_notice(result: &Value) -> String {
    let total_turns = result
        .get("total_turns")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let turns = result
        .get("turns")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if turns.is_empty() {
        return "No turns in this session yet".to_owned();
    }
    let mut lines = Vec::with_capacity(turns.len() + 1);
    lines.push(format!("history ({} of {total_turns} turns):", turns.len()));
    for turn in turns.iter().rev().take(8).rev() {
        let idx = turn.get("turn_index").and_then(Value::as_u64).unwrap_or(0);
        let user = turn
            .get("user_preview")
            .and_then(Value::as_str)
            .unwrap_or("");
        let assistant = turn
            .get("assistant_preview")
            .and_then(Value::as_str)
            .unwrap_or("");
        if assistant.is_empty() {
            lines.push(format!("  #{idx}: {user}"));
        } else {
            lines.push(format!("  #{idx}: {user} -> {assistant}"));
        }
    }
    lines.join("\n")
}

pub(crate) fn format_agent_notice(result: &Value) -> String {
    let model = result
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let posture = result
        .get("effects_posture")
        .and_then(Value::as_str)
        .unwrap_or("off");
    let spine = result
        .get("context_spine")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let honesty = result
        .get("completion_honesty_gate")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let subagents = result
        .get("subagents_enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let deepthink = result
        .get("deepthink_enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let protocol = result
        .get("protocol")
        .and_then(Value::as_str)
        .unwrap_or("kepik.ws.v1");
    let flag = |on: bool| if on { "on" } else { "off" };
    format!(
        "agent: model={model} posture={posture} honesty_gate={} spine={} subagents={} deepthink={} proto={protocol}",
        flag(honesty),
        flag(spine),
        flag(subagents),
        flag(deepthink),
    )
}

/// Unknown slash input is consumed locally instead of being sent as a model
/// prompt. This prevents typos from becoming daemon turns while preserving
/// ordinary non-slash prompts and known commands with their own boundaries.
///
/// Python's oracle answers unknown slash input with a local
/// `unknown command '<cmd>' — /help` note rather than a model turn. A
/// registered command used with arguments it does not accept (bare `/theme`,
/// `/model name`) is reported as a usage problem, not as an unknown command,
/// so the notice never contradicts the help listing.
pub(crate) fn unknown_slash_notice(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if !trimmed.starts_with('/') || trimmed == "/" {
        return None;
    }
    let command = trimmed.split_ascii_whitespace().next().unwrap_or(trimmed);
    if crate::commands::commands()
        .iter()
        .any(|(name, _)| name.split_ascii_whitespace().next() == Some(command))
    {
        return Some(format!(
            "{command} does not accept those arguments; use /help {command}"
        ));
    }
    Some(format!(
        "{command} is not a recognized command; use /help for commands"
    ))
}

/// `/usage` is a local read-only report built only from daemon-reported
/// values. Native provider usage may be per request, not a session total.
/// A dimension the daemon never reported is `unavailable`, never `0`,
/// and cost is never invented: this client has no pricing catalog.
pub(crate) fn usage_notice(
    model: Option<&str>,
    usage_in: Option<u64>,
    usage_out: Option<u64>,
    requests: Option<u64>,
) -> String {
    let model = model
        .map(|model| {
            model
                .chars()
                .filter(|character| !character.is_control())
                .take(MAX_USAGE_STRING_CHARS)
                .collect::<String>()
        })
        .filter(|model| !model.trim().is_empty())
        .unwrap_or_else(|| "unknown".to_owned());
    let dimension = |value: Option<u64>| {
        value.map_or_else(|| "unavailable".to_owned(), |value| value.to_string())
    };
    let mut notice = format!(
        "usage (latest reported): model {model}\n  tokens: ↑{} in · ↓{} out · {} requests\n  cost: pricing not reported by the daemon",
        dimension(usage_in),
        dimension(usage_out),
        dimension(requests),
    );
    if notice.chars().count() > MAX_USAGE_NOTICE_CHARS {
        notice = notice
            .chars()
            .take(MAX_USAGE_NOTICE_CHARS.saturating_sub(1))
            .collect();
        notice.push('…');
    }
    notice
}

/// Attached-session aliases are exact-only. Arguments and prefixes remain
/// ordinary prompts, and recognized aliases reuse the keyboard action paths.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SlashAliasDispatch {
    NotCommand,
    Model,
    Context,
}

pub(crate) fn slash_alias_dispatch(input: &str) -> SlashAliasDispatch {
    match input {
        // Python's palette advertises `/models`; `/model` remains the short
        // alias. Both open the same daemon-backed picker.
        "/model" | "/models" => SlashAliasDispatch::Model,
        "/context" => SlashAliasDispatch::Context,
        _ => SlashAliasDispatch::NotCommand,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ReadOnlyAliasDispatch {
    NotCommand,
    Tasks,
    Queue,
    Review,
}

/// Resolve read-only aliases before chat/queue dispatch. This helper accepts
/// no sender, making the no-RPC boundary explicit and testable.
pub(crate) fn read_only_alias_dispatch(input: &str) -> ReadOnlyAliasDispatch {
    if is_tasks_command(input) {
        ReadOnlyAliasDispatch::Tasks
    } else if is_queue_command(input) {
        ReadOnlyAliasDispatch::Queue
    } else if is_review_command(input) {
        ReadOnlyAliasDispatch::Review
    } else {
        ReadOnlyAliasDispatch::NotCommand
    }
}

/// One-line form of the read-only views. The TUI now opens the inspector
/// island; this stays as the bounded text contract for tiny terminals.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn read_only_alias_notice(
    input: &str,
    view_state: &ViewState,
    queue: &[Value],
) -> Option<String> {
    match read_only_alias_dispatch(input) {
        ReadOnlyAliasDispatch::Tasks => Some(task_notice(&view_state.tasks)),
        ReadOnlyAliasDispatch::Queue => Some(queue_notice(queue)),
        ReadOnlyAliasDispatch::Review => Some(review_notice(view_state.review.as_ref())),
        ReadOnlyAliasDispatch::NotCommand => None,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FindDispatch {
    NotCommand,
    Find,
}

/// Resolve the local `/find` alias before the prompt can be dispatched to the
/// daemon. A separate result makes the no-RPC boundary explicit and testable.
pub(crate) fn find_dispatch(input: &str) -> FindDispatch {
    if is_find_command(input) {
        FindDispatch::Find
    } else {
        FindDispatch::NotCommand
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ClearDispatch {
    NotCommand,
    Clear,
    Blocked,
}

/// Decide whether a local transcript clear may proceed. A pending daemon gate
/// keeps the current view and composer intact so the unresolved decision cannot
/// be hidden accidentally.
pub(crate) fn clear_dispatch(input: &str, pending_gate: bool) -> ClearDispatch {
    if !is_clear_command(input) {
        ClearDispatch::NotCommand
    } else if pending_gate {
        ClearDispatch::Blocked
    } else {
        ClearDispatch::Clear
    }
}

pub(crate) const CLEAR_NOTICE: &str = "visible transcript cleared; daemon history unchanged";
pub(crate) const CLEAR_BLOCKED_NOTICE: &str =
    "cannot clear transcript while a daemon gate is pending";
pub(crate) const FIND_NOTICE: &str = "find: type a query · Enter to keep · Esc to clear";
pub(crate) const MAX_HELP_NOTICE_CHARS: usize = 768;

/// Copy only bounded model IDs, never provider metadata or credentials.
/// Context is a read-only daemon report. Keep the notice deliberately smaller
/// than a terminal line budget and copy only the scalar fields below; never
/// render the daemon's journal payload or arbitrary metadata.
pub(crate) const MAX_CONTEXT_NOTICE_CHARS: usize = 512;
pub(crate) const MAX_CONTEXT_STRING_CHARS: usize = 160;

pub(crate) const MAX_TASK_NOTICE_CHARS: usize = 512;
pub(crate) const MAX_TASK_NOTICE_ROWS: usize = 16;
pub(crate) const MAX_REVIEW_NOTICE_CHARS: usize = 512;
pub(crate) const MAX_USAGE_NOTICE_CHARS: usize = 512;
pub(crate) const MAX_USAGE_STRING_CHARS: usize = 120;

/// The queue HUD is a read-only projection of the daemon's authoritative
/// snapshot. It copies only bounded identity fields already present and never
/// infers queue state, payloads, credentials, or ordering.
pub(crate) const MAX_QUEUE_NOTICE_CHARS: usize = 512;
pub(crate) const MAX_QUEUE_NOTICE_ROWS: usize = 16;
pub(crate) const MAX_QUEUE_FIELD_CHARS: usize = 96;

/// Format only the latest daemon-projected completion review. This is a
/// read-only display of daemon-owned fields: the TUI does not infer a verdict
/// or request a new review.
pub(crate) fn review_notice(review: Option<&ReviewSnapshot>) -> String {
    let Some(review) = review else {
        return "review: daemon has not reported a completion review".to_owned();
    };

    let sanitize = |value: &str| {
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
    };
    let mut notice = format!(
        "review: verdict={} reason={} next_step={}",
        sanitize(&review.verdict),
        sanitize(&review.reason),
        sanitize(&review.next_step),
    );
    if let Some(error) = &review.review_error {
        notice.push_str(" review_error=");
        notice.push_str(&sanitize(error));
    }
    if notice.chars().count() > MAX_REVIEW_NOTICE_CHARS {
        notice = notice
            .chars()
            .take(MAX_REVIEW_NOTICE_CHARS.saturating_sub(1))
            .collect();
        notice.push('…');
    }
    notice
}

/// Format only the latest daemon-projected task rows. This is deliberately a
/// read-only view: status and text are copied as projected, never inferred or
/// changed by the TUI.
pub(crate) fn task_notice(tasks: &[TaskItem]) -> String {
    if tasks.is_empty() {
        return "plan: daemon has not reported tasks".to_owned();
    }

    let mut notice = String::from("plan:");
    for task in tasks.iter().take(MAX_TASK_NOTICE_ROWS) {
        let status = task
            .status
            .chars()
            .map(|character| {
                if character.is_control() {
                    ' '
                } else {
                    character
                }
            })
            .collect::<String>();
        let text = task
            .text
            .chars()
            .map(|character| {
                if character.is_control() {
                    ' '
                } else {
                    character
                }
            })
            .collect::<String>();
        let line = format!("\n  {status}: {text}");
        if notice.chars().count() + line.chars().count() > MAX_TASK_NOTICE_CHARS {
            break;
        }
        notice.push_str(&line);
    }
    notice
}

/// Format a single daemon-reported queue identity field. Only scalar strings
/// and numbers already present in the snapshot are copied; objects, arrays,
/// booleans, and missing fields are omitted. Controls become spaces and the
/// value is bounded before it can grow the notice.
pub(crate) fn bounded_queue_field(value: &Value) -> Option<String> {
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => return None,
    };
    let text = text
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>();
    if text.trim().is_empty() {
        return None;
    }
    let truncated = text.chars().count() > MAX_QUEUE_FIELD_CHARS;
    let limit = MAX_QUEUE_FIELD_CHARS.saturating_sub(usize::from(truncated));
    let mut bounded = text.chars().take(limit).collect::<String>();
    if truncated {
        bounded.push('…');
    }
    Some(bounded)
}

/// Format the reducer's authoritative daemon queue snapshot. This is the
/// local read-only `/queue` HUD: it copies only `qid`/`state`/`text` scalars
/// that the daemon already reported and never inspects arbitrary payload keys.
pub(crate) fn queue_notice(queue: &[Value]) -> String {
    if queue.is_empty() {
        return "queue: daemon has not reported queued items".to_owned();
    }

    let mut notice = String::from("queue:");
    for item in queue.iter().take(MAX_QUEUE_NOTICE_ROWS) {
        let mut fields = Vec::new();
        for key in ["qid", "state", "text"] {
            let Some(field) = item.get(key).and_then(bounded_queue_field) else {
                continue;
            };
            fields.push(format!("{key}={field}"));
        }
        if fields.is_empty() {
            continue;
        }
        let line = format!(
            "
  {}",
            fields.join(" ")
        );
        if notice.chars().count() + line.chars().count() > MAX_QUEUE_NOTICE_CHARS {
            break;
        }
        notice.push_str(&line);
    }
    if notice == "queue:" {
        return "queue: daemon reported only non-displayable items".to_owned();
    }
    notice
}

pub(crate) fn bounded_context_string(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    let truncated = text.chars().count() > MAX_CONTEXT_STRING_CHARS;
    let limit = MAX_CONTEXT_STRING_CHARS.saturating_sub(usize::from(truncated));
    let mut bounded = text.chars().take(limit).collect::<String>();
    if truncated {
        bounded.push('…');
    }
    // Context reports are displayed in the terminal. Convert every control
    // character to a space before making it part of a notice.
    Some(
        bounded
            .chars()
            .map(|character| {
                if character.is_control() {
                    ' '
                } else {
                    character
                }
            })
            .collect(),
    )
}

pub(crate) fn context_notice(result: &Value) -> String {
    let Some(result) = result.as_object() else {
        return "context unavailable: daemon returned no bounded report".into();
    };
    let mut fields = Vec::new();
    for key in [
        "events",
        "user_messages",
        "assistant_messages",
        "tool_receipts",
    ] {
        if let Some(value) = result.get(key).and_then(Value::as_u64) {
            fields.push(format!("{key}={value}"));
        }
    }
    if let Some(value) = result.get("token_estimate") {
        if let Some(number) = value.as_u64() {
            fields.push(format!("token_estimate={number}"));
        } else if let Some(text) = bounded_context_string(value) {
            fields.push(format!("token_estimate={text}"));
        }
    }
    if let Some(authoritative) = result.get("authoritative").and_then(Value::as_bool) {
        fields.push(format!("authoritative={authoritative}"));
    }
    if let Some(reason) = result.get("reason").and_then(bounded_context_string) {
        fields.push(format!("reason={reason}"));
    }
    let mut notice = if fields.is_empty() {
        "context unavailable: daemon returned no bounded fields".to_owned()
    } else {
        format!("context: {}", fields.join(" "))
    };
    if notice.chars().count() > MAX_CONTEXT_NOTICE_CHARS {
        notice = notice
            .chars()
            .take(MAX_CONTEXT_NOTICE_CHARS.saturating_sub(1))
            .collect();
        notice.push('…');
    }
    notice
}

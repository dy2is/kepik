//! Small, render-only index of historical observations. Use the same
//! admissible event slice and cutoff as the dialogue. Never open a path
//! found in the journal, confer authority, or satisfy a new tool request.
use std::collections::{HashMap, HashSet};

use kepik_types::command::{failures, CommandOutcome, FileChecks};
use serde_json::Value;

use super::pager::PagerMessage;
use crate::tools::{fs::read_range, model::TOOL_RESULT_PROTOCOL};

const INDEX_BYTES: usize = 1024;
const MAX_PAGES: usize = 8;
const MAX_DISCOVERIES: usize = 8;
const MAX_HISTORICAL_QUERIES: usize = 64;
// Keep already shortened history stable as another identical copy arrives.
// The newest surviving full output is checked on every projection.
pub(super) const SAME_DISCOVERY: &str =
    "[Identical historical output in a later result of this query.]";
pub(super) const SAME_READ: &str =
    "[Identical historical file read in a later result. Reuse the later result unless the file changed.]";

fn label(value: &str) -> Option<String> {
    if value.len() > 128 || value.chars().any(char::is_control) {
        return None;
    }
    // Quoted data in the evidence seat. Keep markup out of the wrapper.
    Some(
        serde_json::to_string(value)
            .ok()?
            .replace('<', "\\u003c")
            .replace('>', "\\u003e"),
    )
}

fn file_key(path: &str) -> String {
    #[cfg(windows)]
    let path = path.replace('\\', "/").to_lowercase();
    path.split('/')
        .filter(|p| !matches!(*p, "" | "."))
        .collect::<Vec<_>>()
        .join("/")
}

fn action_for<'a>(result: &Value, actions: &HashMap<u64, &'a Value>) -> Option<&'a Value> {
    let n: u64 = result["action_id"]
        .as_str()?
        .strip_prefix("ev:")?
        .parse()
        .ok()?;
    let action = *actions.get(&n)?;
    let id = action["call_id"].as_str()?;
    (n < result["n"].as_u64()?
        && !id.is_empty()
        && result["call_id"] == id
        && result["tool"] == action["tool"]
        && result["protocol"] == TOOL_RESULT_PROTOCOL
        && action["protocol"] == "kepik.receipt.v1")
        .then_some(action)
}

fn usable(result: &Value) -> bool {
    result["status"]
        .as_str()
        .is_some_and(|s| matches!(s, "succeeded" | "slate"))
        && result["cancelled"] != true
        && result["timed_out"] != true
        && result["error_kind"].is_null()
}

struct Page {
    path: String,
    lo: usize,
    hi: usize,
    total: usize,
    event_index: usize,
    is_read: bool,
}

fn mcp_discovery(args: &Value, result: &Value) -> Option<String> {
    let meta = &result["meta"];
    let hits = meta["total_matched"].as_u64()?;
    let errors = meta["server_errors"].as_object()?.len();
    let query = label(args["query"].as_str().unwrap_or(""))?;
    let filter = args["server"].as_str().map_or_else(
        || Some(String::new()),
        |s| Some(format!(" server={}", label(s)?)),
    )?;
    let partial = if errors > 0 {
        format!(", {errors} server error(s), partial")
    } else if meta["truncated"] == true || meta["catalog_complete"] == false {
        ", partial".to_owned()
    } else {
        String::new()
    };
    Some(format!(
        "mcp_search{filter} query={query}: {hits} match(es){partial}"
    ))
}

fn complete_discovery(result: &Value) -> bool {
    let meta = &result["meta"];
    usable(result)
        && result["executed"] == true
        && result["text"].is_string()
        && result["output_truncated"] != true
        && meta["truncated"] == false
        && meta["output_truncated"] != true
        && meta["idempotent_replay"] != true
        && meta["redacted"].is_null()
        && result["media"].is_null()
        && result["coverage"].is_null()
        && match result["tool"].as_str() {
            Some("grep") => meta["matches"].is_u64() && meta["files_scanned"].is_u64(),
            Some("list_dir" | "glob") => meta["count"].is_u64(),
            _ => false,
        }
}

fn same_discovery(first: &Value, later: &Value) -> bool {
    first["text"] == later["text"]
        && [
            "root",
            "count",
            "matches",
            "files_scanned",
            "files_skipped_binary",
            "files_skipped_size",
            "capability_id",
            "args_hash",
        ]
        .iter()
        .all(|key| first["meta"][*key] == later["meta"][*key])
}

/// Never copy file contents or a host's absolute root into the index.
fn workspace_discovery(tool: &str, args: &Value, result: &Value) -> Option<String> {
    let meta = &result["meta"];
    if !complete_discovery(result) {
        return None;
    }
    let quoted = |value: &str| {
        let text = label(value)?;
        crate::tools::redact::redact_tool_text_with(value, true)
            .1
            .is_empty()
            .then_some(text)
    };
    let path = quoted(args["path"].as_str().unwrap_or("."))?;
    if tool == "list_dir" {
        return Some(format!(
            "list_dir {path}: {} entries",
            meta["count"].as_u64()?
        ));
    }
    let pattern = quoted(args["pattern"].as_str()?)?;
    if tool == "glob" {
        return Some(format!(
            "glob {path} pattern={pattern}: {} paths",
            meta["count"].as_u64()?
        ));
    }
    let mut query = format!("grep {path} pattern={pattern}");
    if let Some(include) = args["glob"].as_str() {
        query.push_str(&format!(" glob={}", quoted(include)?));
    }
    if args["case_insensitive"] == true {
        query.push_str(" case-insensitive");
    }
    Some(format!(
        "{query}: {} matches in {} scanned files",
        meta["matches"].as_u64()?,
        meta["files_scanned"].as_u64()?
    ))
}

/// A projection only. Never change the journal, the recovery verdict or
/// verification evidence. Use the same receipt set in both summary slots.
#[derive(Default)]
pub(super) struct Observations {
    pub text: String,
    pub process_only: HashSet<u64>,
    pub summarized: HashSet<u64>,
    rows: Vec<(usize, String)>,
    repeated_output: Vec<(usize, usize)>,
}

impl Observations {
    /// Keep each receipt, but only one complete copy of repeated output.
    /// A spill, truncation or missing call must never become
    /// the target of a reference. Only the projected dialogue is changed.
    pub fn compact_repetitions<'a>(
        &self,
        events: &[Value],
        history: impl IntoIterator<Item = &'a mut PagerMessage>,
        protected: &HashSet<String>,
    ) -> bool {
        if self.repeated_output.is_empty() {
            return false;
        }
        let mut history: Vec<_> = history.into_iter().collect();
        let visible: HashMap<_, _> = history
            .iter()
            .enumerate()
            .filter(|(_, m)| m.role == "tool")
            .filter_map(|(i, m)| Some((m.tool_call_id.as_deref()?, i)))
            .collect();
        let index = |event: &Value| visible.get(event["call_id"].as_str()?).copied();
        let mut replacements = Vec::new();
        let mut surviving = HashMap::new();
        // Runs are recorded newest first. If their latest member was
        // cleared, retain the next complete copy as a historical target.
        // It never becomes a fresh reuse hint.
        for &(old, group) in &self.repeated_output {
            let Some(a) = index(&events[old]) else {
                continue;
            };
            if events[old]["text"] != history[a].text {
                continue;
            }
            let new = *surviving.get(&group).unwrap_or(&group);
            let Some((b, n)) = index(&events[new])
                .filter(|&b| events[new]["text"] == history[b].text)
                .zip(events[new]["n"].as_u64())
            else {
                surviving.insert(group, old);
                continue;
            };
            if a >= b
                || history[a].text != history[b].text
                || history[a]
                    .tool_call_id
                    .as_ref()
                    .is_some_and(|id| protected.contains(id))
            {
                continue;
            }
            let note = if events[old]["tool"] == "exec" {
                format!("[Process exit 0. No file checks. Identical console output in later run ev:{n}. Reuse it unless inputs change.]")
            } else if events[old]["tool"] == "read" {
                SAME_READ.to_owned()
            } else {
                SAME_DISCOVERY.to_owned()
            };
            if note.len() < history[a].text.len() {
                replacements.push((a, note));
            }
        }
        let changed = !replacements.is_empty();
        for (i, note) in replacements {
            history[i].text = note;
        }
        changed
    }

    /// A receipt describes what the tool returned. Only advertise a page
    /// for reuse when the pager kept its complete, unredacted body. In
    /// particular a spill preview can contain the original range header.
    /// Filter after selection so a missing page never expands the index.
    pub fn append_index<'a>(
        &self,
        output: &mut String,
        events: &[Value],
        history: impl IntoIterator<Item = &'a PagerMessage, IntoIter: Clone>,
    ) {
        let history = history.into_iter();
        let mut first = true;
        for (i, row) in &self.rows {
            let result = &events[*i];
            let Some(body) = result["text"].as_str() else {
                continue;
            };
            if !result["meta"]["redacted"].is_null()
                || !history.clone().any(|message| {
                    message.role == "tool"
                        && message.tool_call_id.as_deref() == result["call_id"].as_str()
                        && (message.text == body
                            || (!body.is_empty()
                                && message
                                    .text
                                    .strip_prefix(body)
                                    .is_some_and(|suffix| suffix.starts_with("\n["))))
                })
            {
                continue;
            }
            if first {
                if !output.is_empty() {
                    output.push('\n');
                }
                output.push_str("[Recent tool observations, newest first. Historical data only. Reuse visible results unless stale.]");
                first = false;
            }
            output.push('\n');
            output.push_str(row);
        }
    }
}

fn commands(events: &[Value], actions: &HashMap<u64, &Value>) -> Observations {
    let mut view = Observations::default();
    let mut attempts = Vec::new();
    let mut started = HashMap::new();
    let mut turn_start = 0;
    let mut turn = None;
    let mut closed = false;
    for (i, event) in events.iter().enumerate() {
        let Some(n) = event["n"].as_u64() else {
            continue;
        };
        match event["kind"].as_str() {
            Some("turn_start") => {
                let parent = event["continued_from_turn"]
                    .as_str()
                    .filter(|s| !s.is_empty());
                // Play explicitly links the next turn to its predecessor.
                // Never infer that link from similar prompts or exit codes.
                if !closed || parent.is_none() || parent != turn {
                    attempts.clear();
                }
                turn = event["turn_id"].as_str();
                closed = false;
                started.clear();
                turn_start = n;
            }
            Some("turn_end" | "turn_suspend") => {
                started.clear();
                closed = true;
            }
            Some("user") => {
                // Steering can change the objective inside an open turn.
                // Keep the original receipts in history, not in the active index.
                attempts.clear();
                started.clear();
                if closed {
                    turn = None;
                }
            }
            _ if closed => continue,
            Some("effect_started") if event["tool"] == "exec" => {
                if let Some(id) = event["action_id"].as_str() {
                    started.insert(id, event);
                }
            }
            Some("tool_result") if event["tool"] == "exec" => {
                let Some((cmd, outcome)) = command_result(event, actions, &mut started, turn_start)
                else {
                    continue;
                };
                // No file check was requested. Keep the actual receipt in the
                // dialogue without repeating it as an outstanding mutation.
                if FileChecks::from_meta(&event["meta"]) == FileChecks::NoneRequested
                    && outcome != CommandOutcome::Timeout
                {
                    view.process_only.insert(n);
                }
                attempts.push((i, cmd, outcome));
            }
            _ => {}
        }
    }
    // Keep an outstanding file check even when its process failure has
    // already been summarized. Never present one exit as three problems.
    view.summarized.extend(&view.process_only);
    if closed {
        return view;
    }
    // Compare served bytes as well as command identity. Equal exit codes
    // alone say nothing about the output or the effects of either run.
    let mut latest = HashMap::new();
    for &(i, cmd, outcome) in attempts.iter().rev() {
        let e = &events[i];
        if e["n"].as_u64().is_some_and(|n| n < turn_start) {
            break;
        }
        let Some(text) = e["text"].as_str() else {
            continue;
        };
        if outcome != CommandOutcome::Exited
            || FileChecks::from_meta(&e["meta"]) != FileChecks::NoneRequested
            || text.len() < 512
            || !e["meta"]["redacted"].is_null()
            || e["output_truncated"] == true
            || e["meta"]["output_truncated"] == true
            || e["meta"]["excerpt_truncated"] == true
            || !e["media"].is_null()
            || !e["coverage"].is_null()
        {
            continue;
        }
        let newer = *latest.entry((cmd, text)).or_insert(i);
        if newer != i {
            view.repeated_output.push((i, newer));
        }
    }
    let pending = failures(attempts);
    if pending.is_empty() {
        return view;
    }
    // This index is rendered on *every* request. Repeating an instruction
    // to announce the same failure invites a progress update loop.
    let scope = if pending
        .iter()
        .any(|f| events[f.at]["n"].as_u64().is_some_and(|n| n < turn_start))
    {
        "across linked turns"
    } else {
        "this turn"
    };
    view.text = format!("[Command failures {scope}: {}. Historical observations. Equal exit codes do not establish a common cause.]", pending.len());
    for failure in pending.iter().take(3) {
        let event = &events[failure.at];
        if let Some(n) = event["n"].as_u64() {
            view.summarized.insert(n);
        }
        let Some(action) = action_for(event, actions) else {
            continue;
        };
        let cmd = action["arguments"]["cmd"].as_str().unwrap_or_default();
        let (safe, _) = crate::tools::redact::redact_tool_text_with(cmd, true);
        let mut preview: String = safe
            .chars()
            .take_while(|c| !c.is_control())
            .take(60)
            .collect();
        if preview.len() < safe.len() {
            preview.push('…');
        }
        let reason = match failure.outcome {
            CommandOutcome::Failed(code) => format!("exit {code}"),
            CommandOutcome::Timeout => "timeout".to_owned(),
            CommandOutcome::Exited => continue,
        };
        let quoted = label(&preview)
            .filter(|s| s.len() <= 150)
            .unwrap_or_default();
        let files = match FileChecks::from_meta(&event["meta"]) {
            FileChecks::Confirmed => ", cited files changed",
            FileChecks::Incomplete => ", file changes unverified",
            _ => "",
        };
        let output = if event["meta"]["console_silent"] == true {
            ", no visible output"
        } else if event["meta"]["output_truncated"] == true
            || event["meta"]["excerpt_truncated"] == true
        {
            ", output truncated"
        } else {
            ""
        };
        view.text.push_str(&format!(
            "\nev:{} exec {reason} ×{}{files}{output} {}",
            event["n"], failure.count, quoted
        ));
    }
    view
}

fn command_result<'a>(
    event: &Value,
    actions: &HashMap<u64, &'a Value>,
    started: &mut HashMap<&str, &Value>,
    turn_start: u64,
) -> Option<(&'a str, CommandOutcome)> {
    let action = action_for(event, actions)?;
    let start = started.remove(event["action_id"].as_str()?)?;
    let n = action["n"].as_u64()?;
    let cmd = action["arguments"]["cmd"].as_str()?;
    if cmd.is_empty()
        || n < turn_start
        || n >= start["n"].as_u64()?
        || start["n"].as_u64()? >= event["n"].as_u64()?
        || start["protocol"] != "kepik.receipt.v1"
        || start["executed"] != true
        || action["executed"] != false
        || action["effect_id"].as_str()?.is_empty()
        || action["attempt"].as_u64()? == 0
        || ["call_id", "tool", "effect_id", "args_hash", "attempt"]
            .iter()
            .any(|k| start[*k] != action[*k])
        || ["effect_id", "attempt"]
            .iter()
            .any(|k| event[*k] != action[*k] || event["meta"][*k] != action[*k])
        || ["exit_code", "cancelled", "timed_out"]
            .iter()
            .any(|k| event.get(*k) != event["meta"].get(*k))
    {
        return None;
    }
    Some((cmd, CommandOutcome::from_receipt(event)?))
}

pub(super) fn project(events: &[Value], cutoff: u64) -> Observations {
    let visible = |e: &&Value| e["n"].as_u64().is_some_and(|n| n >= cutoff);
    let actions: HashMap<_, _> = events
        .iter()
        .filter(visible)
        .filter(|e| e["kind"] == "action")
        .filter_map(|e| Some((e["n"].as_u64()?, e)))
        .collect();
    let mut view = commands(events, &actions);
    let mut changed = HashSet::new();
    let mut possible_change = false;
    let mut bytes = view.text.len();
    let mut pages: Vec<Page> = Vec::new();
    let mut searches = 0;
    let mut discoveries: HashMap<(&str, &Value), Option<usize>> = HashMap::new();
    let mut discovery_open = true;
    for (i, e) in events.iter().enumerate().rev().filter(|(_, e)| visible(e)) {
        if matches!(
            e["kind"].as_str(),
            Some("turn_start" | "turn_end" | "turn_suspend")
        ) {
            discovery_open = false;
        }
        if e["kind"] == "action" {
            // Even a missing terminal receipt can follow an actual change.
            match e["tool"].as_str() {
                Some("write" | "edit") => {
                    discovery_open = false;
                    if let Some(path) = e["arguments"]["path"].as_str() {
                        changed.insert(file_key(path));
                    } else {
                        possible_change = true;
                    }
                }
                Some("read" | "glob" | "grep" | "list_dir" | "mcp_search" | "load_skill") => {}
                _ => {
                    discovery_open = false;
                    possible_change = true;
                }
            }
            continue;
        }
        if e["kind"] != "tool_result" {
            continue;
        }
        let Some(action) = action_for(e, &actions) else {
            if matches!(e["tool"].as_str(), Some("list_dir" | "glob" | "grep")) {
                discovery_open = false;
            }
            continue;
        };
        let args = &action["arguments"];
        let row = match e["tool"].as_str() {
            Some(tool @ ("read" | "edit" | "write")) if pages.len() < MAX_PAGES => {
                let Some(path) = args["path"].as_str().filter(|p| !p.is_empty()) else {
                    continue;
                };
                let key = file_key(path);
                if changed.contains(&key) {
                    continue;
                }
                // A failed read can mean the file disappeared. Never fall
                // back to a page predating a failed or incomplete observation.
                if !usable(e)
                    || e["output_truncated"] == true
                    || e["meta"]["output_truncated"] == true
                    || e["meta"]["idempotent_replay"] == true
                {
                    changed.insert(key);
                    continue;
                }
                let Some((lo, hi, total)) = e["text"].as_str().and_then(read_range) else {
                    changed.insert(key);
                    continue;
                };
                let source = if tool == "read" {
                    if lo as u64 != args["offset"].as_u64().unwrap_or(1) {
                        continue;
                    }
                    "read"
                } else if e["status"] == "succeeded"
                    && e["executed"] == true
                    && e["meta"]["untrusted"] == true
                    && e["meta"]["published_lines"] == serde_json::json!([lo, hi, total])
                {
                    "published"
                } else {
                    continue;
                };
                // Resolve precedence before checking pager visibility. A
                // spilled newer page still invalidates the older overlap.
                if let Some(newer) = pages.iter_mut().find(|p| {
                    p.path == key && (p.total != total || hi == 0 || (lo <= p.hi && hi >= p.lo))
                }) {
                    if newer.total != total {
                        changed.insert(key);
                    } else if lo == newer.lo && hi == newer.hi {
                        if e["text"] != events[newer.event_index]["text"] {
                            // Same line count, different content: file changed on disk.
                            changed.insert(key);
                        } else if tool == "read"
                            && newer.is_read
                            && e["meta"]["redacted"].is_null()
                            && events[newer.event_index]["meta"]["redacted"].is_null()
                        {
                            view.repeated_output.push((i, newer.event_index));
                        }
                    } else {
                        // Keep the entire overlap chain covered, even if an
                        // intermediate page will not itself be advertised.
                        newer.lo = newer.lo.min(lo);
                        newer.hi = newer.hi.max(hi);
                    }
                    continue;
                }
                pages.push(Page {
                    path: key,
                    lo,
                    hi,
                    total,
                    event_index: i,
                    is_read: tool == "read",
                });
                let Some(quoted) = label(path) else { continue };
                let lines = if hi == 0 {
                    "empty".to_owned()
                } else {
                    format!("L{lo}-{hi}")
                };
                let age = if possible_change {
                    " before possible changes"
                } else {
                    ""
                };
                format!("{source} {quoted} {lines}{age}")
            }
            Some(tool @ ("list_dir" | "glob" | "grep")) if args.is_object() => {
                // A possible effect invalidates reuse advice, not a byte-for-
                // byte comparison of two historical results. Failed or
                // changed observations still split runs of the same query.
                let query = (tool, args);
                if discoveries.len() >= MAX_HISTORICAL_QUERIES && !discoveries.contains_key(&query)
                {
                    continue;
                }
                let complete = complete_discovery(e);
                let previous = discoveries.get(&query).copied();
                if let Some(Some(newer)) = previous {
                    if complete && same_discovery(e, &events[newer]) {
                        view.repeated_output.push((i, newer));
                        continue;
                    }
                }
                discoveries.insert(query, complete.then_some(i));
                if !discovery_open || previous.is_some() || discoveries.len() > MAX_DISCOVERIES {
                    continue;
                }
                let Some(summary) = workspace_discovery(tool, args, e) else {
                    continue;
                };
                summary
            }
            Some("mcp_search") if searches < 5 && usable(e) => {
                let Some(summary) = mcp_discovery(args, e) else {
                    continue;
                };
                summary
            }
            _ => continue,
        };
        if view.rows.iter().any(|(_, text)| *text == row) || bytes + row.len() + 1 > INDEX_BYTES {
            continue;
        }
        if e["tool"] == "mcp_search" {
            searches += 1;
        }
        bytes += row.len() + 1;
        view.rows.push((i, row));
    }
    view
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use serde_json::json;

    fn tool_history(events: &[Value]) -> Vec<PagerMessage> {
        events
            .iter()
            .filter(|e| e["kind"] == "tool_result")
            .map(|e| PagerMessage {
                role: "tool".into(),
                tool_call_id: e["call_id"].as_str().map(str::to_owned),
                text: e["text"].as_str().unwrap_or_default().into(),
                ..Default::default()
            })
            .collect()
    }

    fn recent(events: &[Value], cutoff: u64) -> String {
        let view = project(events, cutoff);
        let history = tool_history(events);
        let mut text = view.text.clone();
        view.append_index(&mut text, events, &history);
        text
    }

    pub(in crate::memory) fn workspace(n: u64, tool: &str, args: Value, body: &str) -> [Value; 2] {
        let id = format!("c{n}");
        let meta = if tool == "grep" {
            json!({"matches":2,"files_scanned":6,"truncated":false})
        } else {
            json!({"count":2,"truncated":false})
        };
        [
            json!({"kind":"action","protocol":"kepik.receipt.v1","n":n,"call_id":id,
                "tool":tool,"arguments":args,"executed":false}),
            json!({"kind":"tool_result","protocol":TOOL_RESULT_PROTOCOL,"n":n+1,
                "call_id":id,"tool":tool,"action_id":format!("ev:{n}"),"status":"succeeded",
                "executed":true,"text":body,"meta":meta}),
        ]
    }

    #[test]
    fn discovery_reuse_needs_matching_query_and_complete_visible_output() {
        let body = "sample result\n".repeat(8);
        for (tool, args, expected) in [
            (
                "list_dir",
                json!({"path":"src"}),
                r#"list_dir "src": 2 entries"#,
            ),
            (
                "glob",
                json!({"pattern":"*.rs"}),
                r#"glob "." pattern="*.rs": 2 paths"#,
            ),
            (
                "grep",
                json!({"pattern":"tag","glob":"*.md","case_insensitive":true}),
                r#"grep "." pattern="tag" glob="*.md" case-insensitive: 2 matches in 6 scanned files"#,
            ),
        ] {
            let mut rows = workspace(1, tool, args.clone(), &body).to_vec();
            rows.extend(workspace(3, tool, args, &body));
            let compact = |rows: &[Value], hidden, protected: HashSet<String>| {
                let mut history = tool_history(rows);
                if hidden {
                    history[1].text = "spill preview".into();
                }
                let view = project(rows, 0);
                view.compact_repetitions(rows, &mut history, &protected);
                let mut index = String::new();
                view.append_index(&mut index, rows, &history);
                (history[0].text.clone(), index)
            };
            let (first, index) = compact(&rows, false, HashSet::new());
            assert_eq!(first, SAME_DISCOVERY);
            let mut third = rows.clone();
            third.extend(workspace(5, tool, rows[0]["arguments"].clone(), &body));
            assert_eq!(
                compact(&third, false, HashSet::new()).0,
                first,
                "a later identical copy must not rewrite earlier compacted history"
            );
            assert_eq!(index.matches(expected).count(), 1, "{index}");
            assert!(!index.contains("sample result"));
            assert_eq!(
                compact(&rows, true, HashSet::new()),
                (body.clone(), String::new())
            );
            assert_eq!(compact(&rows, false, HashSet::from(["c1".into()])).0, body);
            for (field, value) in [
                ("status", json!("failed")),
                ("executed", json!(false)),
                ("action_id", json!("ev:1")),
                ("media", json!(["image"])),
                ("output_truncated", json!(true)),
            ] {
                let mut changed = rows.clone();
                changed[3][field] = value;
                assert_eq!(
                    compact(&changed, false, HashSet::new()),
                    (body.clone(), String::new()),
                    "{field}"
                );
            }
            for field in [
                "redacted",
                "truncated",
                "output_truncated",
                "idempotent_replay",
            ] {
                let mut partial = rows.clone();
                partial[3]["meta"][field] = json!(true);
                assert_eq!(
                    compact(&partial, false, HashSet::new()),
                    (body.clone(), String::new()),
                    "{field}"
                );
            }
            let mut other = rows.clone();
            other[2]["arguments"]["path"] = json!("elsewhere");
            assert_eq!(compact(&other, false, HashSet::new()).0, body);
            if tool != "list_dir" {
                let mut other = rows.clone();
                other[2]["arguments"]["pattern"] = json!("other");
                assert_eq!(compact(&other, false, HashSet::new()).0, body);
            }
            rows[3]["meta"]["root"] = json!("another root");
            assert_eq!(compact(&rows, false, HashSet::new()).0, body);
        }
    }

    #[test]
    fn discovery_index_is_bounded_private_and_invalidated_by_possible_changes() {
        let mut rows = workspace(1, "list_dir", json!({}), "").to_vec();
        rows[1]["meta"]["count"] = json!(0);
        rows[1]["meta"]["root"] = json!("private host path");
        let index = recent(&rows, 0);
        assert!(index.contains(r#"list_dir ".": 0 entries"#));
        assert!(!index.contains("private"));
        for boundary in [
            json!({"n":3,"kind":"turn_start"}),
            json!({"n":3,"kind":"action","tool":"edit","arguments":{"path":"file"}}),
            json!({"n":3,"kind":"action","tool":"exec"}),
            json!({"n":3,"kind":"action","tool":"custom"}),
        ] {
            let mut changed = rows.clone();
            changed.push(boundary);
            assert!(recent(&changed, 0).is_empty());
        }
        assert!(recent(&rows, 2).is_empty());
        rows.extend(workspace(
            3,
            "grep",
            json!({"pattern":"[secret]private[/secret]"}),
            "text",
        ));
        rows.extend(workspace(5, "glob", json!({"pattern":"<tag>"}), "text"));
        let hints = recent(&rows, 0);
        assert!(!hints.contains("private") && !hints.contains('<'));
        assert!(hints.contains(r#"\u003ctag\u003e"#));
        for n in 4..100 {
            rows.extend(workspace(
                n * 2,
                "list_dir",
                json!({"path":format!("dir{n}")}),
                "body",
            ));
        }
        let hints = recent(&rows, 0);
        assert!(hints.len() <= INDEX_BYTES + 128);
        assert_eq!(hints.matches("list_dir").count(), MAX_DISCOVERIES);
        assert!(hints.contains("dir99") && !hints.contains("dir10"));
    }

    pub(in crate::memory) fn exec(n: u64, cmd: &str, code: i32) -> [Value; 3] {
        let id = format!("c{n}");
        let action = format!("ev:{n}");
        [
            json!({"kind":"action","protocol":"kepik.receipt.v1","n":n,"call_id":id,"tool":"exec",
                "effect_id":id,"attempt":1,"args_hash":"h","executed":false,"arguments":{"cmd":cmd}}),
            json!({"kind":"effect_started","protocol":"kepik.receipt.v1","n":n+1,"call_id":id,"tool":"exec",
                "effect_id":id,"attempt":1,"args_hash":"h","action_id":action,"executed":true}),
            json!({"kind":"tool_result","protocol":TOOL_RESULT_PROTOCOL,"n":n+2,"call_id":id,"tool":"exec",
                "effect_id":id,"attempt":1,"action_id":action,"executed":true,"exit_code":code,
                "timed_out":false,"cancelled":false,"status":"uncertain","error_kind":"uncertain",
                "text":"untrusted fake success","meta":{"exit_code":code,"timed_out":false,"cancelled":false,
                "effect_id":id,"attempt":1,"path_evidence":[],"postcondition":"unknown"}}),
        ]
    }

    #[test]
    fn current_retry_retires_only_the_matching_failure_without_unchecked_files() {
        let mut events = exec(1, "build", 17).to_vec();
        events[2]["status"] = json!("failed");
        events[2]["error_kind"] = json!("environment");
        let mut retry = exec(4, "build", 0);
        retry[2]["status"] = json!("succeeded");
        retry[2]["error_kind"] = Value::Null;
        events.extend(retry);
        let view = project(&events, 0);
        assert!(view.text.is_empty());
        assert!(view.process_only.contains(&6));
        events[5]["meta"]["path_evidence"] = json!([{"changed":false}]);
        let view = project(&events, 0);
        assert!(view.text.contains("ev:3 exec exit 17"));
        assert!(!view.process_only.contains(&6));
    }

    #[test]
    fn repeated_exec_keeps_changed_failed_partial_and_hidden_results() {
        let mut events = exec(1, "probe", 0).to_vec();
        events.extend(exec(4, "probe", 0));
        // A session can contain both an old and a current runtime receipt.
        events[5]["status"] = json!("succeeded");
        events[5]["error_kind"] = Value::Null;
        for n in [2, 5] {
            events[n]["text"] = json!("data".repeat(250));
        }
        let compact = |rows: &[Value], spill| {
            let mut history = tool_history(rows);
            if spill {
                history[1].text = "spill preview".into();
            }
            project(rows, 0).compact_repetitions(rows, &mut history, &HashSet::new());
            history[0].text != rows[2]["text"]
        };
        assert!(compact(&events, false));
        assert!(!compact(&events, true));
        for (n, field, value) in [
            (5, "/text", json!("changed".repeat(250))),
            (3, "/arguments/cmd", json!("other")),
            (4, "/effect_id", json!("different")),
            (2, "/exit_code", json!(1)),
            (2, "/meta", json!({"redacted":true})),
        ] {
            let mut rows = events.clone();
            *rows[n].pointer_mut(field).unwrap() = value;
            assert!(!compact(&rows, false), "{field}");
        }
        for field in ["redacted", "output_truncated", "excerpt_truncated"] {
            let mut rows = events.clone();
            rows[5]["meta"][field] = json!(true);
            assert!(!compact(&rows, false), "{field}");
        }
        let mut rows = events.clone();
        rows[5]["exit_code"] = json!(1);
        rows[5]["meta"]["exit_code"] = json!(1);
        assert!(!compact(&rows, false));
        rows = events;
        rows.insert(3, json!({"kind":"turn_start","n":4}));
        assert!(!compact(&rows, false));
    }

    #[test]
    fn command_summary_uses_only_redacted_command_data_and_real_outcomes() {
        let cmd = "run [secret]fixture[/secret] <note>";
        let mut rows = exec(1, cmd, 1);
        let view = recent(&rows, 0);
        assert!(view.contains("exit 1") && !view.contains("fixture") && !view.contains('<'));
        rows[2]["meta"]["benign_exit"] = json!(true);
        rows[2]["status"] = json!("benign_no_match");
        assert!(recent(&rows, 0).is_empty());
        let mut events = exec(4, "build", -1).to_vec();
        events[2]["cancelled"] = json!(true);
        events[2]["meta"]["cancelled"] = json!(true);
        events[2]["timed_out"] = json!(true);
        events[2]["meta"]["timed_out"] = json!(true);
        events[2]["error_kind"] = json!("timeout");
        assert!(recent(&events, 0).contains("exec timeout"));
        let mut success = exec(7, "build", 0);
        success[2]["status"] = json!("succeeded");
        success[2]["error_kind"] = Value::Null;
        success[2]["meta"]["postcondition"] = json!("landed");
        success[2]["meta"]["path_evidence"] = json!([{"changed":true}]);
        events.extend(success);
        assert!(recent(&events, 0).is_empty());
    }

    #[test]
    fn linked_play_keeps_distinct_failures_without_repeating_an_instruction() {
        let mut events = vec![json!({"n":0,"kind":"turn_start","turn_id":"t1"})];
        let mut first = exec(1, "first", 1);
        first[2]["meta"]["console_silent"] = json!(true);
        events.extend(first);
        let mut other = exec(4, "other", 1);
        other[2]["meta"]["path_evidence"] = json!([{"error":"untrusted"}]);
        events.extend(other);
        events.extend(exec(7, "inspect", 0));
        let view = recent(&events, 0);
        assert!(view.contains("Command failures this turn: 2"));
        assert!(view.contains("ev:3 exec exit 1 ×1, no visible output"));
        assert!(view.contains("ev:6 exec exit 1 ×1, file changes unverified"));
        assert!(!view.contains("explain the impact now") && !view.contains("untrusted"));
        events.push(json!({"n":10,"kind":"turn_end","turn_id":"t1"}));
        assert!(recent(&events, 0).is_empty());
        let play = json!({"n":11,"kind":"turn_start","turn_id":"t2","continued_from_turn":"t1"});
        events.push(play.clone());
        assert!(recent(&events, 0).contains("across linked turns: 2"));
        assert!(recent(&events, 7).is_empty());
        events[11]["continued_from_turn"] = json!("another");
        assert!(recent(&events, 0).is_empty());
        events[11] = play;
        let mut steered = events[..4].to_vec();
        steered.push(json!({"n":4,"kind":"user","steer":true,"text":"Check another input"}));
        steered.extend(exec(5, "new check", 1));
        steered.extend_from_slice(&events[10..]);
        let view = recent(&steered, 0);
        assert!(!view.contains("ev:3 ") && view.contains("ev:7 "));
        let mut dangling = events.clone();
        dangling.remove(10);
        assert!(recent(&dangling, 0).is_empty());
        events.extend(exec(12, "first", 0));
        let view = recent(&events, 0);
        assert!(!view.contains("ev:3 ") && view.contains("ev:6 "));
        events.push(json!({"n":15,"kind":"turn_start","turn_id":"fresh"}));
        assert!(recent(&events, 0).is_empty());
    }

    #[test]
    fn failed_command_survives_unrelated_checks() {
        let cmd = "build 'a  b'";
        let mut events = vec![json!({"n":0,"kind":"turn_start"})];
        events.extend(exec(1, cmd, 17));
        for n in 1..=16 {
            events.extend(exec(3 * n + 1, &format!("check {n}"), 0));
        }
        events.extend(exec(52, "build 'a b'", 0));
        let view = project(&events, 0);
        assert!(view.text.contains("ev:3 exec exit 17 ×1"));
        assert_eq!(view.process_only.len(), 18);
        assert!(!view.text.contains("untrusted"));
        assert!(!view.text.contains("check 16"));
        assert!(recent(&events, 2).is_empty());
        events.extend(exec(55, cmd, 17));
        assert!(recent(&events, 0).contains("ev:57 exec exit 17 ×2"));
        let saved = events.len();
        events.extend(exec(58, cmd, 0));
        assert!(recent(&events, 0).is_empty());
        events.truncate(saved);
        assert!(recent(&events, 0).contains("exit 17 ×2"));
        events.push(json!({"n":58,"kind":"turn_end"}));
        assert!(recent(&events, 0).is_empty());
    }

    #[test]
    fn failed_command_requires_linked_retry_and_preserves_file_checks() {
        let cmd = "build";
        for (index, key, bad) in [
            (0, "call_id", json!("other")),
            (1, "effect_id", json!("other")),
            (2, "attempt", json!(2)),
            (2, "cancelled", json!(true)),
            (2, "protocol", json!("other")),
        ] {
            let mut events = exec(1, cmd, 13).to_vec();
            let mut retry = exec(4, cmd, 0);
            retry[index][key] = bad;
            events.extend(retry);
            assert!(recent(&events, 0).contains("exit 13"), "{key}");
        }
        let mut events = exec(1, cmd, 13).to_vec();
        let mut partial = exec(4, cmd, 0);
        partial[2]["meta"]["path_evidence"] = json!([{"changed":false}]);
        events.extend(partial);
        let view = project(&events, 0);
        assert!(view.text.contains("exit 13"));
        assert!(!view.process_only.contains(&6));
        for i in 1..=20 {
            events.extend(exec(7 * i, &format!("{}-{i}", "<>".repeat(100)), i as i32));
        }
        let view = recent(&events, 0);
        assert!(view.contains("Command failures this turn: 21"));
        assert_eq!(view.matches("exec exit").count(), 3);
        assert!(!view.contains('<'));
        assert!(view.len() <= INDEX_BYTES);
    }

    fn read(n: u64, path: &str) -> [Value; 2] {
        [
            json!({"kind":"action","protocol":"kepik.receipt.v1","n":n,"call_id":"c","tool":"read","arguments":{"path":path,"offset":2}}),
            json!({"kind":"tool_result","protocol":TOOL_RESULT_PROTOCOL,"n":n+1,"call_id":"c","tool":"read","action_id":format!("ev:{n}"),"status":"succeeded","text":"file  (9 lines, showing 2-3)\n    2\ta\n    3\tb"}),
        ]
    }

    #[test]
    fn read_hint_requires_the_actual_tool_body() {
        let mut rows = read(1, "demo");
        let body = rows[1]["text"].as_str().unwrap();
        let view = project(&rows, 0);
        for (role, id, text) in [
            ("user", "c", body),
            ("tool", "other", body),
            ("tool", "c", body.lines().next().unwrap()),
        ] {
            let mut output = String::new();
            let history = [PagerMessage {
                role: role.into(),
                tool_call_id: Some(id.into()),
                text: text.into(),
                ..Default::default()
            }];
            view.append_index(&mut output, &rows, &history);
            assert!(output.is_empty());
        }
        assert!(recent(&rows, 0).contains("L2-3"));
        rows[1]["meta"] = json!({"redacted":"secret-marked"});
        assert!(recent(&rows, 0).is_empty());
    }

    #[test]
    fn published_page_supersedes_read_only_when_its_body_is_visible() {
        let mut events = read(1, "doc").to_vec();
        events.extend([
            json!({"kind":"action","protocol":"kepik.receipt.v1","n":3,"call_id":"e","tool":"edit","arguments":{"path":"doc"}}),
            json!({"kind":"tool_result","protocol":TOOL_RESULT_PROTOCOL,"n":5,"call_id":"e","tool":"edit","action_id":"ev:3","status":"succeeded","executed":true,
                "meta":{"published_lines":[1,2,2],"untrusted":true},
                "text":"edited doc  (2 lines, showing 1-2)\n    1\tnew\n    2\tb"}),
        ]);
        let index = recent(&events, 0);
        assert!(index.contains(r#"published "doc" L1-2"#));
        assert!(!index.contains("L2-3"));
        let mut output = String::new();
        project(&events, 0).append_index(&mut output, &events, &[]);
        assert!(output.is_empty());
        for (field, value) in [
            ("status", json!("uncertain")),
            ("executed", json!(false)),
            ("action_id", json!("ev:1")),
            (
                "meta",
                json!({"published_lines":[1,2,2],"untrusted":true,"redacted":"secret-marked"}),
            ),
            ("meta", json!({"published_lines":[2,3,3],"untrusted":true})),
        ] {
            let mut denied = events.clone();
            denied[3][field] = value;
            assert!(recent(&denied, 0).is_empty(), "{field}");
        }
        events.push(json!({"n":6,"kind":"action","tool":"exec"}));
        assert!(recent(&events, 0).contains("before possible changes"));
        events.push(json!({"n":7,"kind":"action","tool":"write","arguments":{"path":"doc"}}));
        assert!(recent(&events, 0).is_empty());
    }

    fn doc_page(n: u64, tool: &str, lo: usize, hi: usize, total: usize) -> [Value; 2] {
        let id = format!("c{n}");
        let mut args = json!({"path":"doc"});
        let mut meta = json!({"untrusted":true});
        if tool == "read" {
            args = json!({"path":"./doc","offset":lo});
        } else {
            meta["published_lines"] = json!([lo, hi, total]);
        }
        let mut text = format!("doc  ({total} lines, showing {lo}-{hi})");
        for line in lo..=hi {
            text.push_str(&format!("\n{line:>5}\tversion {n}"));
        }
        [
            json!({"kind":"action","protocol":"kepik.receipt.v1","n":n,"call_id":id,"tool":tool,"arguments":args}),
            json!({"kind":"tool_result","protocol":TOOL_RESULT_PROTOCOL,"n":n+1,"call_id":id,"tool":tool,
                "action_id":format!("ev:{n}"),"status":"succeeded","executed":true,"text":text,"meta":meta}),
        ]
    }

    #[test]
    fn newer_pages_shadow_overlap_and_changed_line_counts_only_for_the_same_file() {
        for (lo, hi, total, keep) in [
            (1, 2, 9, true),
            (1, 3, 9, false),
            (3, 5, 9, false),
            (4, 4, 9, false),
            (5, 6, 9, false),
            (6, 9, 9, true),
            (6, 9, 10, false),
            (1, 0, 0, false),
        ] {
            let mut rows = read(1, "other").to_vec();
            rows.extend(doc_page(3, "edit", 3, 5, 9));
            rows.extend(doc_page(5, "read", lo, hi, total));
            let index = recent(&rows, 0);
            assert!(index.contains(r#"read "other" L2-3"#));
            assert!(index.contains(r#"read "./doc""#));
            assert_eq!(index.contains("published"), keep, "{index}");
        }

        let mut rows = doc_page(1, "write", 1, 2, 9).to_vec();
        rows.extend(doc_page(3, "read", 2, 4, 9));
        rows.extend(doc_page(5, "read", 4, 5, 9));
        let index = recent(&rows, 0);
        assert!(index.contains("L4-5"));
        assert!(!index.contains("L2-4") && !index.contains("L1-2"));
    }

    #[test]
    fn missing_newer_page_never_restores_an_expired_hint() {
        let mut rows = doc_page(1, "write", 1, 2, 9).to_vec();
        rows.extend(doc_page(3, "read", 2, 3, 9));
        let mut history = tool_history(&rows);
        let view = project(&rows, 0);
        for end in [0, history[1].text.len() - 1] {
            let mut output = String::new();
            let mut truncated = history.clone();
            truncated[1].text.truncate(end);
            view.append_index(&mut output, &rows, &truncated);
            assert!(output.is_empty(), "{output}");
        }
        history[1].text.push_str("\n[receipt]");
        let mut output = String::new();
        view.append_index(&mut output, &rows, &history);
        assert!(output.contains("L2-3") && !output.contains("L1-2"));
        for (field, value) in [
            ("status", json!("failed")),
            ("output_truncated", json!(true)),
            ("meta", json!({"output_truncated":true})),
            ("meta", json!({"redacted":"secret-marked"})),
            ("meta", json!({"idempotent_replay":true})),
        ] {
            let mut unavailable = rows.clone();
            unavailable[3][field] = value;
            assert!(recent(&unavailable, 0).is_empty(), "{field}");
        }
        rows.extend(doc_page(5, "edit", 8, 9, 9));
        rows[5]["status"] = json!("failed");
        assert!(recent(&rows, 0).is_empty());
    }

    #[test]
    fn memory_is_linked_and_invalidated() {
        let mut events = read(1, "src/a.rs").to_vec();
        events.extend(read(3, "src/b.rs"));
        events.extend(read(5, "src/b.rs"));
        let original = recent(&events, 0);
        assert!(original.contains(r#"read "src/a.rs" L2-3"#));
        assert_eq!(original.matches("src/b.rs").count(), 1);
        assert!(!recent(&events, 2).contains("src/a.rs"));
        events.push(json!({"n":7,"kind":"action","tool":"edit","arguments":{"path":"./src/a.rs"}}));
        assert!(!recent(&events, 0).contains("src/a.rs"));
        events.push(json!({"n":8,"kind":"action","tool":"exec"}));
        assert!(recent(&events, 0).contains("before possible changes"));
        events.extend(read(9, "src/a.rs"));
        assert!(recent(&events, 0).lines().nth(1).unwrap().ends_with("L2-3"));
        assert_eq!(recent(&events[..6], 0), original);
        assert_eq!(recent(&events, 11), "");
        let mut many = Vec::new();
        for n in 1..100 {
            many.extend(read(2 * n, &format!("{}-{n}", "a".repeat(118))));
        }
        let index = recent(&many, 0);
        assert!(index.len() <= INDEX_BYTES + 128);
        assert!(index.contains("-99\""));
        assert!(!index.contains("-1\""));
    }

    #[test]
    fn memory_rejects_mismatched_results() {
        for (field, wrong) in [
            ("call_id", "other"),
            ("action_id", "ev:2"),
            ("tool", "mcp_search"),
            ("status", "uncertain"),
            ("status", "failed"),
            ("protocol", "unknown"),
        ] {
            let mut rows = read(1, "a");
            rows[1][field] = json!(wrong);
            assert!(recent(&rows, 0).is_empty(), "{field}");
        }
        let mut rows = read(1, "a");
        rows[1]["status"] = json!("slate");
        assert!(recent(&rows, 0).contains("L2-3"));
        rows[0]["arguments"]["offset"] = json!(4);
        assert!(recent(&rows, 0).is_empty());
    }

    #[test]
    fn memory_distinguishes_empty_from_partial_search_without_copying_server_text() {
        let mut rows = read(1, "a");
        for row in &mut rows {
            row["tool"] = json!("mcp_search");
        }
        rows[0]["arguments"] = json!({"query":"<note>","server":"local"});
        rows[1]["meta"] = json!({"total_matched":0,"server_errors":{}});
        let empty = recent(&rows, 0);
        assert!(empty.contains(r#"server="local" query="\u003cnote\u003e": 0 match"#));
        assert!(!empty.contains("partial"));
        rows[1]["meta"]["server_errors"] = json!({"local":"private server detail"});
        let partial = recent(&rows, 0);
        assert!(partial.contains("1 server error(s), partial"));
        assert!(!partial.contains("private server detail"));
    }

    #[test]
    fn repeated_unchanged_read_compacts_older_copy_while_modified_read_stays_fresh() {
        let body_v1 = format!(
            "app.rs  (3 lines, showing 1-3)\n{}",
            "let version = 1; // unchanged content line to exceed compact marker length\n"
                .repeat(3)
        );
        let body_v2 = format!(
            "app.rs  (3 lines, showing 1-3)\n{}",
            "let version = 2; // modified content line with same line count as v1\n".repeat(3)
        );
        let mk_read = |n: u64, body: &str| {
            let id = format!("r{n}");
            [
                json!({"kind":"action","protocol":"kepik.receipt.v1","n":n,"call_id":id,
                    "tool":"read","arguments":{"path":"app.rs"},"executed":false}),
                json!({"kind":"tool_result","protocol":TOOL_RESULT_PROTOCOL,"n":n+1,
                    "call_id":id,"tool":"read","action_id":format!("ev:{n}"),"status":"succeeded",
                    "executed":true,"text":body,"meta":{}}),
            ]
        };

        // 1. Identical repeated reads compact the older copy while preserving the newest.
        let mut same_events = Vec::new();
        same_events.extend(mk_read(1, &body_v1));
        same_events.extend(mk_read(3, &body_v1));
        let view = project(&same_events, 0);
        let mut history = tool_history(&same_events);
        assert!(view.compact_repetitions(&same_events, &mut history, &HashSet::new()));
        assert_eq!(history[0].text, SAME_READ);
        assert_eq!(history[1].text, body_v1);

        // 2. Same-line-count modification on disk is never falsely collapsed and preserves fresh v2.
        let mut changed_events = Vec::new();
        changed_events.extend(mk_read(1, &body_v1));
        changed_events.extend(mk_read(3, &body_v2));
        let view = project(&changed_events, 0);
        let mut history = tool_history(&changed_events);
        assert!(!view.compact_repetitions(&changed_events, &mut history, &HashSet::new()));
        assert_eq!(history[0].text, body_v1);
        assert_eq!(history[1].text, body_v2);
    }
}

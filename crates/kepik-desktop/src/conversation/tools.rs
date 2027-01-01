//! The words shown for built-in tools, and for the reports of sub-agents.
use super::*;

/// A tool that is not built in keeps its own name.
pub(crate) fn tool_label(name: &str) -> &str {
    tr(match name {
        "spawn" => "Sub-agent",
        "wait_agent" => "Wait for reports",
        "send_message" => "Message between agents",
        "mcp_call" => "External tool",
        "mcp_search" => "Search external tools",
        "mcp_install" => "Install an external tool",
        "read" => "Read",
        "write" => "Write",
        "edit" => "Edit",
        "list" | "list_dir" => "List files",
        "glob" => "Find files",
        "search" | "grep" => "Search",
        "exec" => "Command",
        "proc" => "Background command",
        "fetch" => "Read a web page",
        "computer" => "Use the computer",
        "ask" => "Question",
        "update_plan" => "Update plan",
        "load_skill" => "Load skill",
        name => return name,
    })
}

fn strings(value: &Value) -> Vec<&str> {
    let list = value.as_array().into_iter().flatten();
    list.filter_map(Value::as_str).collect()
}

/// A handle can come back in a later turn. The newest agent owns it.
fn agent_name<'a>(agents: &'a [Agent], id: &'a str) -> &'a str {
    let known = agents.iter().rev().find(|a| a.handle == id);
    known.map_or(id, |a| a.name.as_str())
}

pub(super) fn agent_target(agents: &[Agent], tool: &str, args: &Value) -> Option<String> {
    let ids = match tool {
        "send_message" => vec![args["to"].as_str()?],
        "wait_agent" => match args["id"].as_str() {
            Some(id) => vec![id],
            None => strings(&args["ids"]),
        },
        _ => return None,
    };
    if ids.is_empty() {
        return Some(tr("All sub-agents").into());
    }
    let names: Vec<_> = ids.iter().map(|id| agent_name(agents, id)).collect();
    Some(names.join(", "))
}

fn report_name<'a>(agents: &'a [Agent], report: &'a Value) -> &'a str {
    match report["name"].as_str().filter(|s| !s.trim().is_empty()) {
        Some(name) => name,
        None => agent_name(agents, field(report, "id")),
    }
}

/// The result of `wait_agent` as text. Its JSON is never shown.
pub(super) fn waited(agents: &[Agent], text: &str) -> Option<String> {
    let result = match serde_json::from_str::<Value>(text) {
        Ok(value) if value.is_object() => value,
        _ if text.trim_start().starts_with('{') => {
            return Some(
                tr("These reports cannot be shown here. Copy the receipt to read them.").into(),
            )
        }
        _ => return None,
    };
    let mut parts: Vec<String> = Vec::new();
    match field(&result, "state") {
        "user_message" => {
            parts.push(tr("The wait ended early because you wrote a message.").into())
        }
        "timeout" => parts.push(tr("The time limit of this wait was reached.").into()),
        "cancelled" => parts.push(tr("Stopped").into()),
        _ => {}
    }
    for report in result["reports"].as_array().into_iter().flatten() {
        let name = report_name(agents, report);
        let status = Status::from_result(report, true).label();
        parts.push(format!(
            "{name} · {status}\n{}",
            field(report, "text").trim()
        ));
    }
    for (key, caption) in [("more", "Also finished:"), ("pending", "Still running:")] {
        let ids = strings(&result[key]);
        if !ids.is_empty() {
            let names: Vec<_> = ids.iter().map(|id| agent_name(agents, id)).collect();
            parts.push(format!("{} {}", tr(caption), names.join(", ")));
        }
    }
    if parts.is_empty() {
        parts.push(tr("No new report.").into());
    }
    Some(parts.join("\n\n"))
}

/// Reports the engine handed over without a `wait_agent` call. Older sessions
/// only have the JSON meant for the model.
pub(super) fn collected(agents: &[Agent], event: &Value) -> Option<String> {
    if event["source"] != "collected" && event["from_name"] != "wait_agent" {
        return None;
    }
    let old: Value;
    let ids = strings(&event["ids"]);
    let mut names = strings(&event["names"]);
    if names.len() < ids.len() {
        names = ids.iter().map(|id| agent_name(agents, id)).collect();
    }
    if names.is_empty() {
        old = serde_json::from_str(field(event, "text")).unwrap_or_default();
        let reports = old["reports"].as_array().into_iter().flatten();
        names = reports.map(|r| report_name(agents, r)).collect();
    }
    names.retain(|name| !name.is_empty());
    Some(if names.is_empty() {
        tr("Reports received").into()
    } else {
        format!("{} {}", tr("Reports received:"), names.join(", "))
    })
}

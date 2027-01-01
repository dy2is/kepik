//! What a tool call acts on, and the reports of sub-agents as text. The JSON
//! that `wait_agent` returns is for the model and is never shown.

use crate::state::SwarmView;
use serde_json::Value;

const TARGET_MAX: usize = 240;

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    let text = value[key].as_str()?.trim();
    (!text.is_empty()).then_some(text)
}

fn strings(value: &Value) -> Vec<&str> {
    let list = value.as_array().into_iter().flatten();
    list.filter_map(Value::as_str).collect()
}

fn names(swarm: &SwarmView, ids: &[&str]) -> String {
    let names: Vec<_> = ids.iter().map(|id| swarm.agent_name(id)).collect();
    names.join(", ")
}

fn one_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim_end();
    let mut out: String = line.chars().take(TARGET_MAX).collect();
    if out.len() < text.len() {
        out.push_str("...");
    }
    out
}

/// The part of a card's headline after the tool.
pub(crate) fn target(swarm: &SwarmView, tool: &str, args: &Value) -> String {
    let first = |keys: &[&str]| keys.iter().find_map(|key| field(args, key));
    match tool {
        "wait_agent" => {
            let ids = field(args, "id").map_or_else(|| strings(&args["ids"]), |id| vec![id]);
            if ids.is_empty() {
                "all agents".into()
            } else {
                names(swarm, &ids)
            }
        }
        "send_message" => field(args, "to").map_or_else(String::new, |id| names(swarm, &[id])),
        "mcp_call" => [field(args, "server"), field(args, "tool")]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("/"),
        "spawn" => one_line(first(&["objective", "task"]).unwrap_or_default()),
        _ => one_line(first(&["path", "cmd", "url", "query", "pattern"]).unwrap_or_default()),
    }
}

fn report_name<'a>(swarm: &'a SwarmView, report: &'a Value) -> &'a str {
    field(report, "name")
        .or_else(|| Some(swarm.agent_name(field(report, "id")?)))
        .unwrap_or("sub-agent")
}

/// The result of `wait_agent`. `None` when the text is already readable.
pub(crate) fn waited(swarm: &SwarmView, text: &str) -> Option<String> {
    let result = match serde_json::from_str::<Value>(text) {
        Ok(value) if value.is_object() => value,
        _ if text.trim_start().starts_with('{') => {
            return Some("These reports are too long to show here.".into());
        }
        _ => return None,
    };
    let mut parts: Vec<String> = Vec::new();
    match result["state"].as_str() {
        Some("user_message") => {
            parts.push("The wait ended early because you wrote a message.".into())
        }
        Some("timeout") => parts.push("The time limit of this wait was reached.".into()),
        Some("cancelled") => parts.push("Stopped".into()),
        _ => {}
    }
    for report in result["reports"].as_array().into_iter().flatten() {
        let status = field(report, "status").unwrap_or("finished");
        let body = field(report, "text").unwrap_or_default();
        parts.push(format!("{} ({status})\n{body}", report_name(swarm, report)));
    }
    for (key, caption) in [("more", "Also finished"), ("pending", "Still running")] {
        let ids = strings(&result[key]);
        if !ids.is_empty() {
            parts.push(format!("{caption}: {}", names(swarm, &ids)));
        }
    }
    if parts.is_empty() {
        parts.push("No new report.".into());
    }
    Some(parts.join("\n\n"))
}

/// Reports the engine handed over without a `wait_agent` call. Older sessions
/// only have the JSON meant for the model.
pub(crate) fn collected(swarm: &SwarmView, event: &Value) -> Option<String> {
    if event["source"] != "collected" && event["from_name"] != "wait_agent" {
        return None;
    }
    let old: Value;
    let ids = strings(&event["ids"]);
    let mut agents = strings(&event["names"]);
    if agents.len() < ids.len() {
        agents = ids.iter().map(|id| swarm.agent_name(id)).collect();
    }
    if agents.is_empty() {
        old = serde_json::from_str(event["text"].as_str().unwrap_or_default()).unwrap_or_default();
        let reports = old["reports"].as_array().into_iter().flatten();
        agents = reports.map(|r| report_name(swarm, r)).collect();
    }
    agents.retain(|name| !name.trim().is_empty());
    Some(if agents.is_empty() {
        "Reports received".into()
    } else {
        format!("Reports received: {}", agents.join(", "))
    })
}

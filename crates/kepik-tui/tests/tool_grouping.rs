//! Quiet tool grouping tests (Lane E2).
//!
//! Specification: TUI-LIVING-FIELD-FINAL.md §7.2
//! Oracle: kern/tui.py:3048–3073, 3076–3098, 3266–3321
//!
//! 12 test cases covering:
//! 1. 1 quiet tool alone (shows target, not count: "read src/tui.py")
//! 2. 1 quiet tool without target shows count ("1 read")
//! 3. Multiple same quiet tools tally ("Explored 3 reads")
//! 4. Multiple different quiet tools tally ("Explored 3 reads · 2 greps")
//! 5. Tally preserves order of first appearance
//! 6. Irregular plurals (search -> searches, fetch -> fetches)
//! 7. Loud command tools (exec, spawn, computer, proc) break groups
//! 8. Mutation with diff/details breaks groups
//! 9. Failures never collapse and break groups
//! 10. Refusals, denials, and uncertain outcomes never collapse
//! 11. Prose, user messages, gates/approvals, and thinking close groups
//! 12. Chatty verbosity disables grouping (all tools expanded)

use std::collections::HashMap;

/// Outcome classification matching kern/tui.py and tool_card.rs
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Running,
    Ok,
    Failed,
    Refused,
    Stopped,
    Uncertain,
}

pub fn classify_status(status: Option<&str>) -> Outcome {
    let Some(status) = status else {
        return Outcome::Uncertain;
    };
    match status.trim().to_ascii_lowercase().as_str() {
        "running" | "pending" | "queued" | "started" => Outcome::Running,
        "succeeded" | "success" | "complete" | "completed" | "ok" | "done" | "cached"
        | "benign_no_match" | "dry_run" => Outcome::Ok,
        "failed" | "failure" | "error" | "rejected" | "timeout" => Outcome::Failed,
        "denied" | "refused" | "deny" => Outcome::Refused,
        "aborted" | "cancelled" | "canceled" | "not executed" | "not_executed" | "not_started"
        | "interrupted" => Outcome::Stopped,
        _ => Outcome::Uncertain,
    }
}

/// Noun mapping from kern/tui.py:3020
pub fn tool_noun(name: &str) -> String {
    match name.to_lowercase().as_str() {
        "read" => "read".to_owned(),
        "grep" => "grep".to_owned(),
        "glob" => "glob".to_owned(),
        "fetch" => "fetch".to_owned(),
        "list" => "list".to_owned(),
        "search" => "search".to_owned(),
        _ => name.to_lowercase(),
    }
}

/// Irregular plurals from kern/tui.py:3024
pub fn tool_plural(noun: &str, count: u32) -> String {
    if count == 1 {
        return noun.to_owned();
    }
    match noun {
        "search" => "searches".to_owned(),
        "fetch" => "fetches".to_owned(),
        _ => format!("{}s", noun),
    }
}

/// Loud tools from kern/tui.py:3016: exec, write, edit, spawn, computer, proc.
/// Note: write/edit without diff/details are quiet; with diff/details they are loud.
pub fn is_quiet_tool_call(name: &str, has_diff: bool) -> bool {
    let lower = name.to_lowercase();
    match lower.as_str() {
        "exec" | "spawn" | "computer" | "proc" => false,
        "write" | "edit" => !has_diff,
        "read" | "search" | "fetch" | "list" | "glob" | "grep" => true,
        _ => true,
    }
}

/// Python oracle: run_summary (kern/tui.py:3048–3073)
/// Single tool: shows target ("read src/tui.py") or "1 read" if empty target.
/// Multiple tools: tallies in order of first appearance ("3 reads · 2 greps").
pub fn run_summary(entries: &[(&str, &str)]) -> String {
    if entries.is_empty() {
        return String::new();
    }
    if entries.len() == 1 {
        let (name, target) = entries[0];
        let noun = tool_noun(name);
        if !target.is_empty() {
            return format!("{} {}", noun, target);
        }
        return format!("1 {}", noun);
    }
    let mut counts: HashMap<String, u32> = HashMap::new();
    let mut order = Vec::new();
    for (name, _) in entries {
        let noun = tool_noun(name);
        if !counts.contains_key(&noun) {
            order.push(noun.clone());
        }
        *counts.entry(noun).or_insert(0) += 1;
    }
    let tally = order
        .iter()
        .map(|noun| format!("{} {}", counts[noun], tool_plural(noun, counts[noun])))
        .collect::<Vec<_>>()
        .join(" · ");
    format!("Explored {tally}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TestEntryKind {
    Speech { is_user: bool },
    Activity { marker: char },
    Gate,
    Thinking,
}

#[derive(Debug, Clone)]
pub struct TestEntry {
    pub id: String,
    pub tool: Option<String>,
    pub target: Option<String>,
    pub status: Option<String>,
    pub kind: TestEntryKind,
    pub has_diff: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestGroup {
    pub summary: String,
    pub entry_indices: Vec<usize>,
}

/// Oracle grouping logic simulating kern/tui.py and TUI-LIVING-FIELD-FINAL.md §7.2
pub fn oracle_group_entries(entries: &[TestEntry], chatty: bool) -> Vec<TestGroup> {
    if chatty || entries.is_empty() {
        return Vec::new();
    }
    let mut groups = Vec::new();
    let mut current_group: Vec<(usize, &str, &str)> = Vec::new();

    let flush_group = |groups: &mut Vec<TestGroup>, current: &mut Vec<(usize, &str, &str)>| {
        if current.is_empty() {
            return;
        }
        let items: Vec<(&str, &str)> = current.iter().map(|(_, t, tg)| (*t, *tg)).collect();
        let summary = run_summary(&items);
        let indices = current.iter().map(|(idx, _, _)| *idx).collect();
        groups.push(TestGroup {
            summary,
            entry_indices: indices,
        });
        current.clear();
    };

    for (idx, entry) in entries.iter().enumerate() {
        match entry.kind {
            TestEntryKind::Speech { .. } | TestEntryKind::Gate | TestEntryKind::Thinking => {
                // Non-activity rows close the quiet group
                flush_group(&mut groups, &mut current_group);
            }
            TestEntryKind::Activity { marker } => {
                if marker == '~' {
                    // Thinking closes the group
                    flush_group(&mut groups, &mut current_group);
                    continue;
                }
                let Some(tool) = entry.tool.as_deref() else {
                    flush_group(&mut groups, &mut current_group);
                    continue;
                };
                let outcome = classify_status(entry.status.as_deref());
                // Failures, denials, uncertainty, and stopped never collapse
                if outcome != Outcome::Ok {
                    flush_group(&mut groups, &mut current_group);
                    continue;
                }
                // Check if quiet tool
                if is_quiet_tool_call(tool, entry.has_diff) {
                    let target = entry.target.as_deref().unwrap_or("");
                    current_group.push((idx, tool, target));
                } else {
                    // Loud tool breaks group
                    flush_group(&mut groups, &mut current_group);
                }
            }
        }
    }
    flush_group(&mut groups, &mut current_group);
    groups
}

fn make_tool_entry(
    id: &str,
    tool: &str,
    target: &str,
    status: &str,
    marker: char,
    has_diff: bool,
) -> TestEntry {
    TestEntry {
        id: id.to_owned(),
        tool: Some(tool.to_owned()),
        target: Some(target.to_owned()),
        status: Some(status.to_owned()),
        kind: TestEntryKind::Activity { marker },
        has_diff,
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 12 Test Cases from Plan
// ─────────────────────────────────────────────────────────────────────────────

/// Test Case 1: 1 quiet tool alone shows target, not count.
/// Python reference: run_summary([('read', 'src/tui.py')]) -> "read src/tui.py"
#[test]
fn test_case_1_single_quiet_tool_shows_target() {
    let entries = vec![make_tool_entry(
        "c1",
        "read",
        "src/tui.py",
        "succeeded",
        '>',
        false,
    )];
    let groups = oracle_group_entries(&entries, false);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].summary, "read src/tui.py");
    assert_eq!(groups[0].entry_indices, vec![0]);
}

/// Test Case 2: 1 quiet tool without target shows count ("1 read").
/// Python reference: run_summary([('read', '')]) -> "1 read"
#[test]
fn test_case_2_single_quiet_tool_without_target_shows_count() {
    let entries = vec![make_tool_entry("c1", "read", "", "succeeded", '>', false)];
    let groups = oracle_group_entries(&entries, false);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].summary, "1 read");
    assert_eq!(groups[0].entry_indices, vec![0]);
}

/// Test Case 3: Multiple same quiet tools tally ("Explored 3 reads").
/// Python reference: run_summary([('read','a'), ('read','b'), ('read','c')]) -> "Explored 3 reads"
#[test]
fn test_case_3_multiple_same_quiet_tools_tally() {
    let entries = vec![
        make_tool_entry("c1", "read", "a.py", "succeeded", '>', false),
        make_tool_entry("c2", "read", "b.py", "succeeded", '>', false),
        make_tool_entry("c3", "read", "c.py", "succeeded", '>', false),
    ];
    let groups = oracle_group_entries(&entries, false);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].summary, "Explored 3 reads");
    assert_eq!(groups[0].entry_indices, vec![0, 1, 2]);
}

/// Test Case 4: Multiple different quiet tools tally ("Explored 3 reads · 2 greps").
/// Spec §7.2: ">  Explored 3 reads · 2 greps"
#[test]
fn test_case_4_multiple_different_quiet_tools_tally() {
    let entries = vec![
        make_tool_entry("c1", "read", "a.py", "succeeded", '>', false),
        make_tool_entry("c2", "read", "b.py", "succeeded", '>', false),
        make_tool_entry("c3", "grep", "pattern1", "succeeded", '>', false),
        make_tool_entry("c4", "read", "c.py", "succeeded", '>', false),
        make_tool_entry("c5", "grep", "pattern2", "succeeded", '>', false),
    ];
    let groups = oracle_group_entries(&entries, false);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].summary, "Explored 3 reads · 2 greps");
    assert_eq!(groups[0].entry_indices, vec![0, 1, 2, 3, 4]);
}

/// Test Case 5: Tally preserves order of first appearance.
/// Grep appears first, then read -> "Explored 2 greps · 2 reads"
#[test]
fn test_case_5_tally_preserves_order_of_first_appearance() {
    let entries = vec![
        make_tool_entry("c1", "grep", "p1", "succeeded", '>', false),
        make_tool_entry("c2", "read", "a.py", "succeeded", '>', false),
        make_tool_entry("c3", "grep", "p2", "succeeded", '>', false),
        make_tool_entry("c4", "read", "b.py", "succeeded", '>', false),
    ];
    let groups = oracle_group_entries(&entries, false);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].summary, "Explored 2 greps · 2 reads");
    assert_eq!(groups[0].entry_indices, vec![0, 1, 2, 3]);
}

/// Test Case 6: Irregular plural forms (search -> searches, fetch -> fetches).
#[test]
fn test_case_6_irregular_plural_forms() {
    let entries = vec![
        make_tool_entry("c1", "search", "q1", "succeeded", '>', false),
        make_tool_entry("c2", "search", "q2", "succeeded", '>', false),
        make_tool_entry("c3", "fetch", "u1", "succeeded", '>', false),
        make_tool_entry("c4", "fetch", "u2", "succeeded", '>', false),
    ];
    let groups = oracle_group_entries(&entries, false);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].summary, "Explored 2 searches · 2 fetches");
    assert_eq!(groups[0].entry_indices, vec![0, 1, 2, 3]);
}

/// Test Case 7: Loud command tools (exec, spawn, computer, proc) break groups.
#[test]
fn test_case_7_loud_command_tool_breaks_group() {
    let entries = vec![
        make_tool_entry("c1", "read", "a.py", "succeeded", '>', false),
        make_tool_entry("c2", "read", "b.py", "succeeded", '>', false),
        make_tool_entry("c3", "exec", "cargo test", "succeeded", '$', false),
        make_tool_entry("c4", "read", "c.py", "succeeded", '>', false),
    ];
    let groups = oracle_group_entries(&entries, false);
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].summary, "Explored 2 reads");
    assert_eq!(groups[0].entry_indices, vec![0, 1]);
    assert_eq!(groups[1].summary, "read c.py");
    assert_eq!(groups[1].entry_indices, vec![3]);
}

/// Test Case 8: Mutation with diff/details breaks groups.
#[test]
fn test_case_8_mutation_with_diff_breaks_group() {
    let entries = vec![
        make_tool_entry("c1", "read", "a.py", "succeeded", '>', false),
        make_tool_entry("c2", "edit", "a.py", "succeeded", '<', true),
        make_tool_entry("c3", "read", "b.py", "succeeded", '>', false),
    ];
    let groups = oracle_group_entries(&entries, false);
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].summary, "read a.py");
    assert_eq!(groups[0].entry_indices, vec![0]);
    assert_eq!(groups[1].summary, "read b.py");
    assert_eq!(groups[1].entry_indices, vec![2]);
}

/// Test Case 9: Failures never collapse and break groups.
#[test]
fn test_case_9_failure_never_collapses() {
    let entries = vec![
        make_tool_entry("c1", "read", "a.py", "succeeded", '>', false),
        make_tool_entry("c2", "read", "b.py", "failed", '>', false),
        make_tool_entry("c3", "read", "c.py", "succeeded", '>', false),
    ];
    let groups = oracle_group_entries(&entries, false);
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].summary, "read a.py");
    assert_eq!(groups[0].entry_indices, vec![0]);
    assert_eq!(groups[1].summary, "read c.py");
    assert_eq!(groups[1].entry_indices, vec![2]);
}

/// Test Case 10: Refusals, denials, and uncertain outcomes never collapse.
#[test]
fn test_case_10_denial_or_uncertainty_breaks_group() {
    let entries = vec![
        make_tool_entry("c1", "read", "a.py", "succeeded", '>', false),
        make_tool_entry("c2", "read", "b.py", "denied", '>', false),
        make_tool_entry("c3", "read", "c.py", "outcome unknown", '>', false),
        make_tool_entry("c4", "read", "d.py", "succeeded", '>', false),
    ];
    let groups = oracle_group_entries(&entries, false);
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].summary, "read a.py");
    assert_eq!(groups[0].entry_indices, vec![0]);
    assert_eq!(groups[1].summary, "read d.py");
    assert_eq!(groups[1].entry_indices, vec![3]);
}

/// Test Case 11: Prose, user messages, gates/approvals, and thinking close groups.
#[test]
fn test_case_11_prose_user_gate_thinking_closes_group() {
    let entries = vec![
        make_tool_entry("c1", "read", "a.py", "succeeded", '>', false),
        make_tool_entry("c2", "read", "b.py", "succeeded", '>', false),
        TestEntry {
            id: "s1".into(),
            tool: None,
            target: None,
            status: None,
            kind: TestEntryKind::Speech { is_user: false },
            has_diff: false,
        },
        make_tool_entry("c3", "read", "c.py", "succeeded", '>', false),
        TestEntry {
            id: "g1".into(),
            tool: None,
            target: None,
            status: Some("pending".into()),
            kind: TestEntryKind::Gate,
            has_diff: false,
        },
        make_tool_entry("c4", "read", "d.py", "succeeded", '>', false),
        TestEntry {
            id: "t1".into(),
            tool: None,
            target: None,
            status: Some("thinking".into()),
            kind: TestEntryKind::Thinking,
            has_diff: false,
        },
        make_tool_entry("c5", "read", "e.py", "succeeded", '>', false),
        TestEntry {
            id: "u1".into(),
            tool: None,
            target: None,
            status: None,
            kind: TestEntryKind::Speech { is_user: true },
            has_diff: false,
        },
        make_tool_entry("c6", "read", "f.py", "succeeded", '>', false),
    ];
    let groups = oracle_group_entries(&entries, false);
    assert_eq!(groups.len(), 5);
    assert_eq!(groups[0].summary, "Explored 2 reads");
    assert_eq!(groups[0].entry_indices, vec![0, 1]);
    assert_eq!(groups[1].summary, "read c.py");
    assert_eq!(groups[1].entry_indices, vec![3]);
    assert_eq!(groups[2].summary, "read d.py");
    assert_eq!(groups[2].entry_indices, vec![5]);
    assert_eq!(groups[3].summary, "read e.py");
    assert_eq!(groups[3].entry_indices, vec![7]);
    assert_eq!(groups[4].summary, "read f.py");
    assert_eq!(groups[4].entry_indices, vec![9]);
}

/// Test Case 12: Chatty verbosity disables grouping (all tools expanded).
#[test]
fn test_case_12_verbosity_chatty_disables_grouping() {
    let entries = vec![
        make_tool_entry("c1", "read", "a.py", "succeeded", '>', false),
        make_tool_entry("c2", "read", "b.py", "succeeded", '>', false),
        make_tool_entry("c3", "grep", "foo", "succeeded", '>', false),
    ];
    let groups = oracle_group_entries(&entries, true);
    assert!(groups.is_empty());
}

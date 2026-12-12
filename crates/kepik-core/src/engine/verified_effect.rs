//! H0 — the single, never-forked verified-effect predicate.
//!
//! Ports BOTH Python predicates, in Python's order and with Python's regexes:
//!
//! * `LoopMixin._is_verified_effect` (`kern/engine/loop.py:573`) — did this
//!   call CHANGE THE WORLD with evidence? (not merely intend to)
//! * `Engine._step_is_progress` (`kern/engine/core.py:209`) — progress-INTENT:
//!   a call that mutates, advances the plan, or delegates.
//!
//! The five exec/py regexes are ported from their single declaration site
//! `kern/syscalls.py` (`_MUTATING_CMD_RE:2744`, `_QUOTED_RE:2758`,
//! `_exec_surface:2761`, `_strip_py_comments:2765`, `_PY_MUTATING_RE:2798`).
//!
//! # Reuse, never fork
//!
//! The Rust side of the test-suite receipt ALREADY exists and is consumed
//! here, never re-ported: [`crate::memory::evidence::is_test_cmd`]
//! (`VERIFY_RX_CMD`) and [`crate::memory::evidence::verification_receipt`]
//! (negative-first, exit-code authoritative). This mirrors the Python
//! never-fork precedent in `kern/sync.py:1038-1049`, where sync calls the
//! loop's own predicate unbound rather than defining a second copy.
//!
//! # Consumers (consume this, do NOT fork a copy)
//!
//! * M7 — the `no_effect` turn-budget axis (`TurnBudget` has only
//!   `steps|requests|wall_time` today; Python `loop.py:241/420-422`).
//! * M8a — review-skip (WP6).
//! * M8e-e1 — sync `on_verified()` (`kern/sync.py:1077`).
//!
//! Every one of them must call [`is_verified_effect`] / [`step_is_progress`]
//! rather than re-deriving the predicate, or the h194 negative-first fix
//! drifts (`sync.py:1038` precedent).
//!
//! # Hoist obligation for a future syscalls port
//!
//! Python keeps the exec/py mutation predicates at ONE declaration site
//! (`syscalls.py:2730-2732`) precisely so `TOOL_ANNOTATIONS` and the engine
//! share them. A future `syscalls`/`TOOL_ANNOTATIONS` port (ro-sensor +
//! approve/prewarm gate semantics, M5/M6 territory) MUST HOIST the symbols in
//! this module, not re-declare them — including the imperative look-around
//! spellings below.
//!
//! # Look-around spelling
//!
//! The Rust `regex` crate has no look-around (the codebase-wide constraint —
//! see `pager.rs`/`ledger.rs`), so the two branches of `_MUTATING_CMD_RE` that
//! use it are reproduced exactly:
//!
//! * `tee(?=\s+(?!/dev/null\b)\S)` → the `tee` alternative is removed from the
//!   regex alternation and decided by [`tee_branch_matches`]; the `\b`
//!   alternatives use the consuming `PY_WORD_CLASS` boundaries
//!   ([`py_word_start`]/[`py_word_end`]) exactly like the shipped ports.
//! * `(?<![->|])(?:>>|>)(?!&)(?!>?\s*/dev/null)` → [`redirect_branch_matches`]
//!   scans each `>`/`>>` candidate and applies the look-behind/look-ahead
//!   conditions by hand, in Python's `>>`-then-`>` order.
//!
//! # Fidelity notes (frozen-oracle corrections vs the recon prose)
//!
//! Captured from the checked-in Python via `.venv` (`KEPIK_LOCAL=1
//! KEPIK_SANDBOX=0`, disposable `KEPIK_HOME`); see the H0 evidence dir:
//!
//! * `_strip_py_comments` strips COMMENTS only — it does NOT strip string
//!   literals. So a mutating token inside a string literal still fires:
//!   `x = 'os.remove(f)'` → progress `True`. (The recon prose's "string
//!   literal containing `os.remove` … false" is wrong; the frozen oracle is
//!   `True`. Pinned by the H0 suite.)
//! * `_MUTATING_CMD_RE`'s first branch is a bare `cargo\b` package-manager
//!   token, so `cargo build` / `cargo test` count as mutating `True` even
//!   though they only read state. This is deliberate Python conservatism: the
//!   negative regex feeds the SENSOR only (`syscalls.py:2736-2742`).

use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;

use crate::memory::evidence::{
    collected_a_test, exit_status_is_authoritative, is_direct_test_command, is_test_cmd, py_str,
    verification_receipt,
};
use crate::memory::pager::{is_py_space, py_truthy, py_word_end, py_word_start, PY_SPACE_CLASS};

/// `LoopMixin._is_verified_effect` (`loop.py:573`).
///
/// `status` is the receipt status as a STRING blacklist — deliberately NOT the
/// typed `ToolStatus`, because folded journal rows carry Python-foreign
/// statuses (`"ok"`, `"succeeded"`, `"error"`; `consolidation.rs:773`) that a
/// typed enum could not represent.
///
/// The blacklist includes every canonical non-success `ToolStatus` and the
/// `"error"` and `"refused"` receipt spellings. Neither progress intent nor a
/// success-looking receipt overrides a known non-landed status.
///
/// `exit_code` is supplied by the CALLER (`meta["exit_code"]` on the live
/// site, top-level on folded rows) — this predicate reads no `Value` meta of
/// its own, exactly as the orchestrator's settled contract requires. A
/// non-zero code is authoritative and rejects before any name test.
///
/// Python order (`loop.py:585-605`): status blacklist → text `error`/`denied`
/// prefix → non-zero exit → `write`/`edit` → `exec`/`py` (progress-intent OR
/// an `exec` test-cmd with a green receipt) → false.
#[allow(dead_code)]
pub(crate) fn is_verified_effect(
    name: &str,
    args: &Value,
    text: &str,
    status: Option<&str>,
    exit_code: Option<i64>,
) -> bool {
    if let Some(status) = status {
        if matches!(
            status,
            "failed"
                | "denied"
                | "rejected"
                | "refused"
                | "error"
                | "uncertain"
                | "benign_no_match"
                | "running"
                | "cached"
                | "slate"
                | "dry_run"
                | "inconclusive"
                | "not_started"
                | "aborted"
                | "not_executed"
        ) {
            return false;
        }
    }
    if text.starts_with("error") || text.starts_with("denied") {
        return false;
    }
    if let Some(code) = exit_code {
        if code != 0 {
            return false;
        }
    }
    if matches!(name, "write" | "edit") {
        return true;
    }
    if matches!(name, "exec" | "py") {
        if step_is_progress(name, args) {
            return true;
        }
        if name == "exec" {
            // Python `str((args or {}).get("cmd", ""))` then `VERIFY_RX_CMD`
            // + `verification_receipt(text)` (single-arg, `None` exit).
            // Passing `exit_code` is behaviorally identical: a non-zero code
            // already returned above, and `0` never short-circuits the
            // receipt, so the two calls agree on every input.
            let cmd = arg_str(args, "cmd");
            if is_test_cmd(&cmd)
                && is_direct_test_command(&cmd)
                && exit_status_is_authoritative(&cmd)
                && verification_receipt(text, exit_code)
                && collected_a_test(text)
            {
                return true;
            }
        }
    }
    false
}

/// `Engine._step_is_progress` (`core.py:209`): progress-INTENT — mutates,
/// advances the plan, or delegates. Observation calls return false.
#[allow(dead_code)]
pub(crate) fn step_is_progress(name: &str, args: &Value) -> bool {
    if matches!(name, "write" | "edit" | "todo" | "spawn") {
        return true;
    }
    if name == "memory" {
        return matches!(
            args.get("action").and_then(Value::as_str),
            Some("remember" | "write" | "forget" | "pin" | "unpin")
        );
    }
    if name == "deepthink" {
        // `act = str(args.get("action") or "")`.
        let act = match args.get("action") {
            Some(value) if py_truthy(value) => py_str(value),
            _ => String::new(),
        };
        if act == "probe" && args.get("cmd").is_some_and(py_truthy) {
            return mutating_cmd_matches(&exec_surface(&arg_str(args, "cmd")));
        }
        return matches!(
            act.as_str(),
            "open" | "propose" | "kill" | "lemma" | "close"
        );
    }
    if name.contains("__") {
        // Mounted MCP tools may have effects; never stall-break on them.
        return true;
    }
    if name == "exec" {
        return mutating_cmd_matches(&exec_surface(&arg_str(args, "cmd")));
    }
    if name == "py" {
        return py_mutating_re().is_match(&strip_py_comments(&arg_str(args, "code")));
    }
    false
}

/// Python `str(args.get(key, ""))`: the default `""` applies only when the key
/// is ABSENT; a present `null` becomes `"None"` (matching `str(None)`).
#[allow(dead_code)]
fn arg_str(args: &Value, key: &str) -> String {
    match args.get(key) {
        None => String::new(),
        Some(value) => py_str(value),
    }
}

// ---- the syscalls.py regex suite (single declaration site) ----------------

/// `_QUOTED_RE` (`syscalls.py:2758`) — quoted strings and shell comments.
#[allow(dead_code)]
fn quoted_re() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| Regex::new(r#"'[^']*'|"[^"]*"|#[^\n]*"#).expect("static _QUOTED_RE"))
}

/// `_exec_surface` (`syscalls.py:2761`): blank quoted strings/comments so
/// mutating tokens inside them are DATA, not commands.
#[allow(dead_code)]
fn exec_surface(cmd: &str) -> String {
    quoted_re().replace_all(cmd, " ").into_owned()
}

/// `_strip_py_comments` (`syscalls.py:2765`): remove Python comments WITHOUT
/// touching string literals. A naive `#…$` regex would eat the rest of any
/// line whose `#` lives inside a string (`x = "#"; os.remove(f)`), hiding real
/// mutations. Ported char-for-char from the Python scanner.
#[allow(dead_code)]
fn strip_py_comments(code: &str) -> String {
    let chars: Vec<char> = code.chars().collect();
    let n = chars.len();
    let mut out = String::with_capacity(code.len());
    let mut i = 0usize;
    let mut q: Option<String> = None;
    while i < n {
        let c = chars[i];
        if let Some(quote) = q.clone() {
            if quote == "\"\"\"" || quote == "'''" {
                if slice_starts_with(&chars, i, &quote.chars().collect::<Vec<_>>()) {
                    out.push_str(&quote);
                    i += 3;
                    q = None;
                    continue;
                }
                out.push(c);
                i += 1;
                continue;
            }
            if c == '\\' {
                out.push(c);
                if i + 1 < n {
                    out.push(chars[i + 1]);
                }
                i += 2;
                continue;
            }
            if c.to_string() == quote {
                q = None;
            }
            out.push(c);
            i += 1;
            continue;
        }
        if slice_starts_with(&chars, i, &['"', '"', '"'])
            || slice_starts_with(&chars, i, &['\'', '\'', '\''])
        {
            let triple: String = chars[i..i + 3].iter().collect();
            out.push_str(&triple);
            i += 3;
            q = Some(triple);
            continue;
        }
        if c == '"' || c == '\'' {
            q = Some(c.to_string());
            out.push(c);
            i += 1;
            continue;
        }
        if c == '#' {
            let stop = chars[i..].iter().position(|&x| x == '\n').map(|p| p + i);
            i = stop.unwrap_or(n);
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// `_PY_MUTATING_RE` (`syscalls.py:2798`). `\b` is spelled with the consuming
/// `PY_WORD_CLASS` boundaries the shipped ports use (`pager.rs`).
#[allow(dead_code)]
fn py_mutating_re() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| {
        let s = py_word_start();
        let e = py_word_end();
        let sp = format!("[{}]", PY_SPACE_CLASS);
        Regex::new(&format!(
            concat!(
                r#"open\([^)]*['"][wax]\+?['"]"#,
                r#"|\.write_text\(|\.write_bytes\(|\.writelines\(|\.touch\("#,
                r#"|{s}os\.(?:remove|unlink|rename|replace|mkdir|makedirs|rmdir|removedirs|chmod|chown){e}"#,
                r#"|{s}shutil\.(?:move|copy|copy2|copytree|rmtree){e}"#,
                r#"|{s}subprocess\.(?:run|call|check_call|check_output|Popen){sp}*\([^)]*"#,
                r#"(?:pip|apt|npm|{s}cp{e}|{s}mv{e}|{s}rm{e}|mkdir|git{sp}+(?:add|commit|push)|7z{sp}+[ex])"#,
            ),
            s = s,
            e = e,
            sp = sp
        ))
        .expect("static _PY_MUTATING_RE")
    })
}

/// `_MUTATING_CMD_RE` (`syscalls.py:2744`) minus the two look-around branches
/// (`tee` and redirection), which are decided by [`tee_branch_matches`] and
/// [`redirect_branch_matches`].
#[allow(dead_code)]
fn mutating_cmd_re() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| {
        let s = py_word_start();
        let e = py_word_end();
        let spc = PY_SPACE_CLASS;
        let sp = format!("[{}]", PY_SPACE_CLASS);
        Regex::new(&format!(
            concat!(
                // branch 1: package managers, at line start or after whitespace
                r"(?:^|{sp})(?:sudo{sp}+)?(?:pip3?|uv{sp}+pip|uv{sp}+(?:add|remove|sync)|apt(?:-get)?|dpkg|npm|pnpm|yarn|bun|cargo|gem|brew|pacman|dnf|yum|zypper){e}",
                // branch 2: file/env mutators (tee handled by tee_branch_matches)
                r"|{s}(?:cp|mv|rm|rmdir|mkdir|touch|chmod|chown|chgrp|ln|install|patch|truncate|dd|kill|pkill|systemctl|service){e}",
                // branch 3: git mutators
                r"|{s}git{sp}+(?:add|commit|push|pull|checkout|restore|reset|merge|rebase|apply|am|clean|init|clone|stash|tag|cherry-pick){e}",
                // branch 4: archive extractors
                r"|{s}7z{sp}+[ex]{e}|{s}tar{sp}+[xzj]|{s}unzip{e}",
                // branch 5: in-place sed
                r"|{s}sed{sp}+(?:-[^-{spc}]*{sp}+)*-i{e}",
            ),
            s = s,
            e = e,
            sp = sp,
            spc = spc
        ))
        .expect("static _MUTATING_CMD_RE")
    })
}

/// The full `_MUTATING_CMD_RE.search(...)` decision: one regex for branches
/// 1-5 plus the two imperatively-spelled look-around branches.
#[allow(dead_code)]
fn mutating_cmd_matches(surface: &str) -> bool {
    mutating_cmd_re().is_match(surface)
        || tee_branch_matches(surface)
        || redirect_branch_matches(surface)
}

/// Branch 2's `tee(?=\s+(?!/dev/null\b)\S)`: `tee`, whitespace, then a
/// non-space that does not begin `/dev/null` + word boundary.
#[allow(dead_code)]
fn tee_branch_matches(surface: &str) -> bool {
    let chars: Vec<char> = surface.chars().collect();
    let n = chars.len();
    let needle: Vec<char> = "tee".chars().collect();
    let mut i = 0usize;
    while i + needle.len() <= n {
        if slice_starts_with(&chars, i, &needle) {
            let before_ok = i == 0 || !is_py_word(chars[i - 1]);
            if before_ok {
                let mut j = i + needle.len();
                let mut saw_space = false;
                while j < n && is_py_space(chars[j]) {
                    saw_space = true;
                    j += 1;
                }
                if saw_space && j < n && !dev_null_word_at(&chars, j) {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

/// Branch 6 `(?<![->|])(?:>>|>)(?!&)(?!>?\s*/dev/null)`: a redirection that
/// does not merely swallow output to `/dev/null`.
#[allow(dead_code)]
fn redirect_branch_matches(surface: &str) -> bool {
    let chars: Vec<char> = surface.chars().collect();
    let n = chars.len();
    let mut i = 0usize;
    while i < n {
        if chars[i] == '>' {
            let lens: &[usize] = if i + 1 < n && chars[i + 1] == '>' {
                &[2, 1]
            } else {
                &[1]
            };
            for &len in lens {
                if i > 0 && matches!(chars[i - 1], '-' | '>' | '|') {
                    continue;
                }
                let after = i + len;
                if after < n && chars[after] == '&' {
                    continue;
                }
                if dev_null_prefix_at(&chars, after) {
                    continue;
                }
                return true;
            }
        }
        i += 1;
    }
    false
}

/// `(?!/dev/null\b)`: the literal `/dev/null` followed by a word boundary.
#[allow(dead_code)]
fn dev_null_word_at(chars: &[char], i: usize) -> bool {
    let literal: Vec<char> = "/dev/null".chars().collect();
    if !slice_starts_with(chars, i, &literal) {
        return false;
    }
    let after = i + literal.len();
    after >= chars.len() || !is_py_word(chars[after])
}

/// `(?!>?\s*/dev/null)`: an optional `>`, then any Python whitespace, then
/// `/dev/null` (no trailing boundary in the oracle).
#[allow(dead_code)]
fn dev_null_prefix_at(chars: &[char], start: usize) -> bool {
    let literal: Vec<char> = "/dev/null".chars().collect();
    let mut i = start;
    if i < chars.len() && chars[i] == '>' {
        i += 1;
    }
    while i < chars.len() && is_py_space(chars[i]) {
        i += 1;
    }
    slice_starts_with(chars, i, &literal)
}

/// Python `\w` (the `PY_WORD_CLASS` set), for the imperative boundary checks.
#[allow(dead_code)]
fn is_py_word(c: char) -> bool {
    static RX: OnceLock<Regex> = OnceLock::new();
    let re = RX.get_or_init(|| {
        Regex::new(&format!(r"^[{}]$", crate::memory::pager::PY_WORD_CLASS))
            .expect("static word class")
    });
    let mut buffer = [0u8; 4];
    re.is_match(c.encode_utf8(&mut buffer))
}

/// `chars[i..i+needle.len()] == needle`, char-based (multibyte safe).
#[allow(dead_code)]
fn slice_starts_with(chars: &[char], i: usize, needle: &[char]) -> bool {
    i + needle.len() <= chars.len() && chars[i..i + needle.len()] == *needle
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::ToolStatus;
    use serde_json::json;

    #[test]
    fn non_landed_tool_statuses_override_successful_looking_receipts() {
        let args = json!({"path": "notes.txt"});
        for status in [
            ToolStatus::BenignNoMatch,
            ToolStatus::Failed,
            ToolStatus::Denied,
            ToolStatus::Rejected,
            ToolStatus::Uncertain,
            ToolStatus::Running,
            ToolStatus::Cached,
            ToolStatus::Slate,
            ToolStatus::DryRun,
            ToolStatus::Inconclusive,
            ToolStatus::NotStarted,
            ToolStatus::Aborted,
            ToolStatus::NotExecuted,
        ] {
            let status = serde_json::to_value(status).unwrap();
            assert!(
                !is_verified_effect("write", &args, "Wrote file", status.as_str(), Some(0)),
                "{status}"
            );
            assert!(
                !is_verified_effect(
                    "exec",
                    &json!({"cmd": "pytest -q"}),
                    "3 passed",
                    status.as_str(),
                    Some(0)
                ),
                "{status}"
            );
        }
        for status in ["refused", "error"] {
            assert!(
                !is_verified_effect("edit", &args, "Edited file", Some(status), Some(0)),
                "{status}"
            );
        }
        for status in ["succeeded", "ok"] {
            assert!(is_verified_effect(
                "write",
                &args,
                "Wrote file",
                Some(status),
                Some(0)
            ));
        }
    }

    #[test]
    fn frozen_text_prefix_rule_blocks_only_lowercase_error_and_denied() {
        // Python `text.startswith("error") or text.startswith("denied")`: an
        // exact, case-sensitive prefix checked before the name test. A refusal
        // or an uncertain outcome is carried by the STATUS blacklist above, not
        // by arbitrary casing inside the receipt.
        for text in ["error: cannot write", "denied: sandbox policy", "denied"] {
            assert!(
                !is_verified_effect(
                    "write",
                    &json!({"path": "a"}),
                    text,
                    Some("succeeded"),
                    Some(0)
                ),
                "{text:?} must not verify"
            );
        }
        for text in [
            "Denied by timeout",
            "erroneous but committed",
            "wrote a (no error)",
        ] {
            assert!(
                is_verified_effect(
                    "write",
                    &json!({"path": "a"}),
                    text,
                    Some("succeeded"),
                    Some(0)
                ),
                "{text:?} is not a blocked prefix"
            );
        }
    }
}

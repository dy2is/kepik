//! H0 — focused suite for the never-forked verified-effect predicate.
//!
//! The 9 named RED tests from the H0 recon (behavioral RED: the module is
//! new, so they mass-fail on HEAD purely because the file is absent):
//!
//! 1. `step_is_progress_classifier_matches_python_22_case_matrix` — pins
//!    `tests/test_core.py:434-459` (22 asserts).
//! 2. `verified_effect_matches_python_sync_cases_matrix` — pins
//!    `tests/test_sync_push.py:247-258` (8 CASES) + the agreement assert.
//! 3. `write_edit_are_verified_when_receipt_clean_but_denied_rejected_error_or_uncertain_status_never_verifies`
//!    — the status blacklist, both directions.
//! 4. `error_or_denied_text_prefix_never_verifies_even_for_write_or_edit` —
//!    the `text.startswith` rule.
//! 5. `nonzero_exit_code_never_verifies_even_for_mutations` — exit_code
//!    authoritative.
//! 6. `passing_test_suite_counts_and_red_suite_never_counts_negative_first` —
//!    the h194 negative-first receipt.
//! 7. `mutating_exec_regex_matches_python_surface_with_quoted_and_comment_no_fire`
//!    — syscalls.py:2744-2761.
//! 8. `py_mutating_regex_and_strip_py_comments_match_python` —
//!    syscalls.py:2765-2810.
//! 9. `evidence_verification_receipt_is_consumed_not_forked` — structural
//!    reuse pin of `memory::evidence::verification_receipt`.
//!
//! The two matrices come from the frozen Python oracle capture
//! (`m8-build/h0/oracle-home/capture.json`, restored by `.venv/bin/python -I`
//! with `KEPIK_LOCAL=1 KEPIK_SANDBOX=0` and a disposable `KEPIK_HOME`); both
//! sides agree 22/22 and 8/8 with the checked-in Python tests.

use super::verified_effect::{is_verified_effect, step_is_progress};
use crate::memory::evidence::{is_test_cmd, verification_receipt};
use serde_json::{json, Value};

// ---- 1. the exact test_core.py:434-459 classifier matrix (22 cases) ------

fn classifier_cases() -> Vec<(&'static str, Value, bool)> {
    vec![
        // observations: the exact commands Gemini looped on in the wild
        (
            "exec",
            json!({"cmd": "7z l /home/marty/Downloads/kern.7z"}),
            false,
        ),
        ("exec", json!({"cmd": "git diff kern/static"}), false),
        ("exec", json!({"cmd": "diff -u a b"}), false),
        ("exec", json!({"cmd": "git status"}), false),
        ("exec", json!({"cmd": "ls -la kern/static"}), false),
        (
            "exec",
            json!({"cmd": "python3 -c \"import subprocess\" 2>&1"}),
            false,
        ),
        ("read", json!({"path": "x"}), false),
        ("fetch", json!({"url": "https://x"}), false),
        ("py", json!({"code": "print(open('f').read())"}), false),
        ("memory", json!({"action": "search"}), false),
        // progress: state changes, plan updates, delegation
        ("write", json!({"path": "x", "content": "y"}), true),
        ("edit", json!({"path": "x"}), true),
        ("todo", json!({"items": []}), true),
        ("spawn", json!({"task": "x"}), true),
        ("memory", json!({"action": "remember", "text": "x"}), true),
        ("exec", json!({"cmd": "mkdir -p /tmp/x"}), true),
        ("exec", json!({"cmd": "cp a b"}), true),
        ("exec", json!({"cmd": "git commit -m x"}), true),
        ("exec", json!({"cmd": "7z e -y a.7z -o/tmp/x"}), true),
        ("exec", json!({"cmd": "ls > out.txt"}), true),
        ("py", json!({"code": "open('f','w').write('x')"}), true),
        (
            "py",
            json!({"code": "from pathlib import Path; Path('f').write_text('x')"}),
            true,
        ),
    ]
}

#[test]
fn step_is_progress_classifier_matches_python_22_case_matrix() {
    let cases = classifier_cases();
    assert_eq!(cases.len(), 22, "matrix length pins non-vacuity");
    for (name, args, expected) in &cases {
        assert_eq!(
            step_is_progress(name, args),
            *expected,
            "step_is_progress({name:?}, {args}) — test_core.py:434-459"
        );
    }
}

// ---- 2. the exact test_sync_push.py:247-263 CASES matrix (8 + agreement) --

fn sync_cases() -> Vec<(&'static str, Value, &'static str, Value, bool)> {
    vec![
        (
            "write",
            json!({"path": "a"}),
            "wrote a",
            json!({"status": "succeeded"}),
            true,
        ),
        ("edit", json!({"path": "a"}), "edited a", json!({}), true),
        (
            "write",
            json!({"path": "a"}),
            "error: denied",
            json!({"status": "denied"}),
            false,
        ),
        (
            "read",
            json!({"path": "a"}),
            "contents",
            json!({"status": "succeeded"}),
            false,
        ),
        (
            "exec",
            json!({"cmd": "pytest -q"}),
            "3 passed",
            json!({"exit_code": 0}),
            true,
        ),
        (
            "exec",
            json!({"cmd": "pytest -q"}),
            "1 failed",
            json!({"exit_code": 1}),
            false,
        ),
        (
            "todo",
            json!({}),
            "added",
            json!({"status": "succeeded"}),
            false,
        ),
        ("note", json!({}), "noted", json!({}), false),
    ]
}

#[test]
fn verified_effect_matches_python_sync_cases_matrix() {
    let cases = sync_cases();
    assert_eq!(cases.len(), 8, "CASES length pins non-vacuity");
    for (name, args, text, meta, expected) in &cases {
        // Folded-row shape: status and exit_code OUT of the meta dict at top
        // level (consolidation.rs:773) — the contract the consumer passes in.
        let status = meta.get("status").and_then(Value::as_str);
        let exit_code = meta.get("exit_code").and_then(Value::as_i64);
        assert_eq!(
            is_verified_effect(name, args, text, status, exit_code),
            *expected,
            "is_verified_effect({name:?}, {args}, {text:?}, {meta}) — sync.py CASES"
        );
    }
    // The loop rows above evaluate the SAME decision as the Python test's
    // sync.is_verified_effect / LoopMixin double-agreement test (:260-263):
    // both sides consume one predicate. The Python suite pins the agreement
    // itself; this side pins the Rust predicate to the identical cases.
}

// ---- 3. status blacklist, both directions --------------------------------

#[test]
fn write_edit_are_verified_when_receipt_clean_but_denied_rejected_error_or_uncertain_status_never_verifies(
) {
    for name in ["write", "edit"] {
        // a clean (or absent) status verifies
        assert!(is_verified_effect(
            name,
            &json!({"path": "a"}),
            "done",
            None,
            None
        ));
        assert!(is_verified_effect(
            name,
            &json!({"path": "a"}),
            "done",
            Some("succeeded"),
            None
        ));
        // every blacklist member kills it, whatever the receipt says
        for status in ["failed", "denied", "rejected", "error", "uncertain"] {
            assert!(
                !is_verified_effect(name, &json!({"path": "a"}), "wrote a", Some(status), None),
                "{name} must never verify under status {status:?}"
            );
        }
    }
    // and the blacklist applies to exec too
    assert!(!is_verified_effect(
        "exec",
        &json!({"cmd": "pytest -q"}),
        "3 passed",
        Some("uncertain"),
        Some(0)
    ));
}

// ---- 4. text prefix rule ---------------------------------------------------

#[test]
fn error_or_denied_text_prefix_never_verifies_even_for_write_or_edit() {
    for name in ["write", "edit"] {
        assert!(!is_verified_effect(
            name,
            &json!({"path": "a"}),
            "error: cannot open file",
            None,
            None
        ));
        assert!(!is_verified_effect(
            name,
            &json!({"path": "a"}),
            "denied: sandbox policy",
            Some("succeeded"),
            None
        ));
        // the prefix is exact — "erroneous" is not a denial
        assert!(is_verified_effect(
            name,
            &json!({"path": "a"}),
            "erroneous but committed",
            None,
            None
        ));
        // "error" appearing later in the text is NOT a prefix
        assert!(is_verified_effect(
            name,
            &json!({"path": "a"}),
            "wrote a (no error)",
            None,
            None
        ));
    }
}

// ---- 5. exit_code authoritative ------------------------------------------

#[test]
fn nonzero_exit_code_never_verifies_even_for_mutations() {
    // positive control: with a clean exit these mutations DO verify, so the
    // non-zero rows below are pinning the exit code, not a dead predicate.
    for name in ["write", "edit"] {
        assert!(is_verified_effect(
            name,
            &json!({"path": "a"}),
            "wrote a",
            Some("succeeded"),
            Some(0)
        ));
    }
    assert!(is_verified_effect(
        "exec",
        &json!({"cmd": "mkdir -p /tmp/x"}),
        "ok",
        None,
        Some(0)
    ));
    for name in ["write", "edit"] {
        assert!(!is_verified_effect(
            name,
            &json!({"path": "a"}),
            "wrote a",
            Some("succeeded"),
            Some(1)
        ));
        assert!(!is_verified_effect(
            name,
            &json!({"path": "a"}),
            "wrote a",
            None,
            Some(42)
        ));
    }
    assert!(!is_verified_effect(
        "exec",
        &json!({"cmd": "pytest -q"}),
        "12 passed in 0.4s",
        Some("succeeded"),
        Some(5)
    ));
    assert!(!is_verified_effect(
        "exec",
        &json!({"cmd": "mkdir -p /tmp/x"}),
        "ok",
        None,
        Some(2)
    ));
}

// ---- 6. h194 negative-first test-suite receipt ----------------------------

#[test]
fn passing_test_suite_counts_and_red_suite_never_counts_negative_first() {
    assert!(is_verified_effect(
        "exec",
        &json!({"cmd": "pytest -q"}),
        "12 passed in 0.4s",
        None,
        Some(0)
    ));
    // the green string inside a red suite must NOT count (h194)
    assert!(!is_verified_effect(
        "exec",
        &json!({"cmd": "pytest -q"}),
        "3 passed, 1 failed",
        None,
        None
    ));
    assert!(!is_verified_effect(
        "exec",
        &json!({"cmd": "pytest -q"}),
        "no tests ran",
        None,
        None
    ));
    // exit_code authoritative in both directions (evidence.rs:1162-1168 pins)
    assert!(!is_verified_effect(
        "exec",
        &json!({"cmd": "pytest -q"}),
        "3 passed",
        None,
        Some(1)
    ));
    assert!(is_verified_effect(
        "exec",
        &json!({"cmd": "pytest -q"}),
        "12 passed in 0.4s",
        None,
        Some(0)
    ));
    // a failing suite CONTAINS its own green string
    assert!(
        !verification_receipt("3 passed, 1 failed", None),
        "shipped receipt: red suite reads red (negative-first)"
    );
}

// ---- 7. exec-surface regex matrix -----------------------------------------

#[test]
fn mutating_exec_regex_matches_python_surface_with_quoted_and_comment_no_fire() {
    assert!(step_is_progress("exec", &json!({"cmd": "cp a b"})));
    assert!(step_is_progress("exec", &json!({"cmd": "mv a b"})));
    assert!(step_is_progress("exec", &json!({"cmd": "mkdir x"})));
    assert!(step_is_progress("exec", &json!({"cmd": "touch f"})));
    assert!(step_is_progress("exec", &json!({"cmd": "chmod +x f"})));
    assert!(step_is_progress(
        "exec",
        &json!({"cmd": "cat x | tee out.txt"})
    ));
    assert!(!step_is_progress(
        "exec",
        &json!({"cmd": "cat x | tee /dev/null"})
    ));
    assert!(step_is_progress("exec", &json!({"cmd": "git add ."})));
    assert!(step_is_progress("exec", &json!({"cmd": "git commit -m x"})));
    assert!(step_is_progress("exec", &json!({"cmd": "git push"})));
    assert!(step_is_progress("exec", &json!({"cmd": "7z e a.7z"})));
    assert!(step_is_progress("exec", &json!({"cmd": "tar xf a.tar"})));
    assert!(step_is_progress(
        "exec",
        &json!({"cmd": "sed -i 's/a/b/' f"})
    ));
    assert!(step_is_progress(
        "exec",
        &json!({"cmd": "echo hi > out.txt"})
    ));
    assert!(!step_is_progress(
        "exec",
        &json!({"cmd": "make > /dev/null 2>&1"})
    ));
    // quoted strings and #-comments are data, not commands
    assert!(!step_is_progress(
        "exec",
        &json!({"cmd": "echo \"rm -rf\""})
    ));
    assert!(!step_is_progress("exec", &json!({"cmd": "echo 'rm -rf'"})));
    assert!(!step_is_progress("exec", &json!({"cmd": "# mv note"})));
    assert!(!step_is_progress("exec", &json!({"cmd": "ls # mv note"})));
    assert!(!step_is_progress(
        "exec",
        &json!({"cmd": "grep 'open(' x.py"})
    ));
    assert!(!step_is_progress("exec", &json!({"cmd": "7z l x.7z"})));
    assert!(!step_is_progress(
        "exec",
        &json!({"cmd": "git diff kern/static"})
    ));
    assert!(!step_is_progress("exec", &json!({"cmd": "git status"})));
    assert!(!step_is_progress(
        "exec",
        &json!({"cmd": "ls -la kern/static"})
    ));
}

// ---- 8. py regex + comment-strip matrix -----------------------------------

#[test]
fn py_mutating_regex_and_strip_py_comments_match_python() {
    assert!(step_is_progress(
        "py",
        &json!({"code": "open('f','w').write('x')"})
    ));
    assert!(step_is_progress(
        "py",
        &json!({"code": "from pathlib import Path; Path('f').write_text('x')"})
    ));
    assert!(!step_is_progress(
        "py",
        &json!({"code": "print(open('f').read())"})
    ));
    // string literal containing os.remove is untouched by _strip_py_comments,
    // so the token is still live code (frozen-oracle fact: True)
    assert!(step_is_progress(
        "py",
        &json!({"code": "x = 'os.remove(f)'; print(x)"})
    ));
    // a # comment is stripped — no fire
    assert!(!step_is_progress("py", &json!({"code": "# rm -rf"})));
    // ...but a comment holding a REAL py mutating token is still stripped, so
    // it must not fire (kills a raw-match mutation: os.remove/open w)
    assert!(!step_is_progress("py", &json!({"code": "# os.remove(f)"})));
    assert!(!step_is_progress("py", &json!({"code": "# open('f','w')"})));
    // '#' inside a string literal must not hide the real mutation
    assert!(step_is_progress(
        "py",
        &json!({"code": "x = \"#\"; os.remove(f)"})
    ));
    assert!(step_is_progress(
        "py",
        &json!({"code": "os.makedirs('/tmp/x')"})
    ));
    assert!(step_is_progress(
        "py",
        &json!({"code": "import shutil; shutil.rmtree('/tmp/x')"})
    ));
    assert!(step_is_progress(
        "py",
        &json!({"code": "import subprocess; subprocess.run(['pip', 'install', 'x'])"})
    ));
    assert!(!step_is_progress(
        "py",
        &json!({"code": "import subprocess; subprocess.run(['ls'])"})
    ));
}

// ---- 9. evidence receipt is CONSUMED, not forked --------------------------

#[test]
fn evidence_verification_receipt_is_consumed_not_forked() {
    // Behavioral pin: for NON-mutating exec test commands, is_verified_effect
    // delegates its verdict to memory::evidence::verification_receipt — the
    // two must agree on every piped receipt, proving the shipped
    // implementation (not a second copy) is doing the deciding.
    for (cmd, output, exit_code) in RECEIPT_CASES {
        let resolved = *exit_code;
        assert!(
            !step_is_progress("exec", &json!({"cmd": cmd})),
            "receipt agreement only holds when the command is not itself mutating ({cmd:?})"
        );
        assert!(is_test_cmd(cmd), "{cmd:?} must be a VERIFY_RX_CMD match");
        assert_eq!(
            is_verified_effect("exec", &json!({"cmd": cmd}), output, None, resolved),
            verification_receipt(output, resolved),
            "exec {cmd:?} with {output:?}: the receipt must be consumed, not forked"
        );
    }
    // Unicode case-folding rows (evidence.rs:1248-1250): CPython re.I folds
    // U+0130/U+0131 onto i/I, and the SHIPPED regexes spell that fold, so the
    // consumed receipt is what admits these as a verified effect.
    assert!(
        is_test_cmd("un\u{131}ttest"),
        "dotless i folds like CPython"
    );
    assert!(
        is_test_cmd("un\u{130}ttest"),
        "dotted capital I folds like CPython"
    );
    assert!(!step_is_progress("exec", &json!({"cmd": "un\u{131}ttest"})));
    assert!(verification_receipt("ex\u{131}t code 0", Some(0)));
    assert!(is_verified_effect(
        "exec",
        &json!({"cmd": "un\u{131}ttest"}),
        "ex\u{131}t code 0",
        None,
        Some(0)
    ));
}

/// Shared receipt rows for test 9: the h194 negative-first corpus over
/// NON-mutating test commands (so `is_verified_effect` reaches the receipt).
const RECEIPT_CASES: &[(&str, &str, Option<i64>)] = &[
    ("pytest -q", "3 passed", Some(0)),
    ("pytest -q", "12 passed in 0.4s", Some(0)),
    ("pytest -q", "3 passed, 1 failed", None),
    ("pytest -q", "no tests ran", None),
    ("pytest -q", "test result: ok. 20 passed", Some(0)),
    ("pytest -q", "test result: FAILED. 3 passed; 1 failed", None),
    ("unittest", "OK", None),
    ("unittest", "FAILED (errors=2)", None),
    ("pytest -q", "BUILD SUCCESSFUL", None),
    ("mvn test", "Tests run: 12, Failures: 0", Some(0)),
    ("pytest -q", "3 passed, failed tests/x.py::y", None),
    ("pytest -q", "3\u{1c}passed", Some(0)),
    ("pytest -q", "3 passed\u{301}", Some(0)),
    ("pytest -q", "3 passed\u{b2}", Some(0)),
    ("pytest -q", "FAILED\u{301} x\n3 passed", None),
    ("pytest -q", "exit code 0", Some(0)),
    ("pytest -q", "exited with code 1", None),
];

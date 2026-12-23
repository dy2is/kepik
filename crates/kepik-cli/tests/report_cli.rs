//! End-to-end contract for `kepik report --session <id>`.
//!
//! The fixture journal is written directly as JSONL instead of through
//! `Journal::emit`: the journal boundary already scrubs every emitted row, and
//! these tests must prove the report command's own allowlist keeps the
//! literals out — not that the writer got there first.
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::tempdir;

const SESSION_ID: &str = "20261223-120000-cccccccccccccccc";
const MODEL: &str = "claude-sonnet-4";
/// Literals that must never reach the report file or the printed URL. Each is
/// placed in a field the report allowlist drops (prompt text, tool arguments,
/// provider error message, session `cwd`).
const LITERALS: [&str; 3] = ["hunter2proton", "sk-live-ABC123456789", r"C:\Users\Dysis"];
const ISSUE_URL_PREFIX: &str = "https://github.com/dy2is/kepik/issues/new?";

fn cli(home: &Path, cwd: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kepik"))
        .args(arguments)
        .current_dir(cwd)
        .env("KEPIK_HOME", home)
        .env_remove("KEPIK_API_KEY")
        .output()
        .unwrap()
}

fn journal_path(home: &Path) -> PathBuf {
    home.join("sessions").join(SESSION_ID).join("events.jsonl")
}

/// One session with a normal `turn_start`/`turn_end` pair, a prompt, a tool
/// action, and an `error` row — plus the three literals above.
fn fixture(home: &Path) {
    let session = home.join("sessions").join(SESSION_ID);
    std::fs::create_dir_all(&session).unwrap();
    let rows = [
        json!({
            "n": 0,
            "ts": 1_700_000_000,
            "kind": "meta",
            "cwd": r"C:\Users\Dysis\project",
            "parent": null,
            "model": MODEL,
        }),
        json!({"n": 1, "ts": 1_700_000_001, "kind": "turn_start", "turn_id": "t1", "model": MODEL}),
        json!({
            "n": 2,
            "ts": 1_700_000_002,
            "kind": "user",
            "turn_id": "t1",
            "text": "my password is hunter2proton",
        }),
        json!({
            "n": 3,
            "ts": 1_700_000_003,
            "kind": "action",
            "call_id": "c1",
            "tool": "read",
            "arguments": {"path": r"C:\Users\Dysis\secret.txt"},
            "executed": false,
        }),
        json!({
            "n": 4,
            "ts": 1_700_000_004,
            "kind": "error",
            "stage": "provider",
            "classification": "rate_limited",
            "message": "upstream rejected sk-live-ABC123456789",
        }),
        json!({"n": 5, "ts": 1_700_000_005, "kind": "turn_end", "turn_id": "t1", "reason": "done"}),
    ];
    let mut body = String::new();
    for row in rows {
        body.push_str(&serde_json::to_string(&row).unwrap());
        body.push('\n');
    }
    std::fs::write(session.join("events.jsonl"), body).unwrap();
}

/// `(home, cwd)` inside one temp root: state and working directory stay apart
/// so the default report path never lands inside the state root.
fn layout(root: &Path) -> (PathBuf, PathBuf) {
    let home = root.join("state");
    let cwd = root.join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    (home, cwd)
}

fn parse_json(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("JSON report")
}

fn issue_url_line(stdout: &str) -> &str {
    stdout
        .lines()
        .find(|line| line.starts_with("https://"))
        .unwrap_or_else(|| panic!("no prefilled URL line in stdout:\n{stdout}"))
}

#[test]
fn a_normal_session_produces_a_markdown_file_and_a_prefilled_issue_url() {
    let root = tempdir().unwrap();
    let (home, cwd) = layout(root.path());
    fixture(&home);
    let journal_before = std::fs::read(journal_path(&home)).unwrap();

    let output = cli(&home, &cwd, &["report", "--session", SESSION_ID]);
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let url = issue_url_line(&stdout);
    assert!(url.starts_with(ISSUE_URL_PREFIX), "unexpected URL: {url}");

    let report = cwd.join(format!("kepik-report-{SESSION_ID}.md"));
    let markdown = std::fs::read_to_string(&report).unwrap();
    // The body is the real report, not an empty placeholder.
    assert!(markdown.contains("6 journal events"), "{markdown}");
    assert!(
        markdown.contains("The last turn ended with reason `done`."),
        "{markdown}"
    );
    assert!(markdown.contains("Security notice"), "{markdown}");
    assert!(markdown.contains(MODEL), "{markdown}");
    // The path is printed, and the journal was only read.
    assert!(stdout.contains(&format!("kepik-report-{SESSION_ID}.md")));
    assert_eq!(std::fs::read(journal_path(&home)).unwrap(), journal_before);
    assert!(!home
        .join("sessions")
        .join(SESSION_ID)
        .join(".journal.lock")
        .exists());
}

#[test]
fn the_report_file_and_url_never_carry_journal_secrets() {
    let root = tempdir().unwrap();
    let (home, cwd) = layout(root.path());
    fixture(&home);

    let output = cli(&home, &cwd, &["report", "--session", SESSION_ID]);
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let url = issue_url_line(&stdout);
    let markdown =
        std::fs::read_to_string(cwd.join(format!("kepik-report-{SESSION_ID}.md"))).unwrap();

    for literal in LITERALS {
        assert!(
            !markdown.contains(literal),
            "report file leaked {literal:?}:\n{markdown}"
        );
        assert!(
            !url.contains(literal),
            "issue URL leaked {literal:?}:\n{url}"
        );
        assert!(
            !stdout.contains(literal),
            "stdout leaked {literal:?}:\n{stdout}"
        );
    }
}

#[test]
fn json_success_carries_the_session_path_and_url() {
    let root = tempdir().unwrap();
    let (home, cwd) = layout(root.path());
    fixture(&home);
    let out = cwd.join("report.md");

    let output = cli(
        &home,
        &cwd,
        &[
            "report",
            "--session",
            SESSION_ID,
            "--out",
            out.to_str().unwrap(),
            "--json",
        ],
    );
    let report = parse_json(&output);

    assert_eq!(
        report
            .as_object()
            .expect("JSON object")
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["issue_url", "report_path", "session_id"])
    );
    assert_eq!(report["session_id"], SESSION_ID);
    assert_eq!(
        report["report_path"].as_str().unwrap(),
        out.to_string_lossy()
    );
    let url = report["issue_url"].as_str().unwrap();
    assert!(url.starts_with(ISSUE_URL_PREFIX), "{url}");
    assert!(
        out.is_file(),
        "--out was ignored: {}",
        out.to_string_lossy()
    );
}

#[test]
fn an_unknown_session_fails_without_a_url() {
    let root = tempdir().unwrap();
    let (home, cwd) = layout(root.path());
    fixture(&home);

    let output = cli(
        &home,
        &cwd,
        &["report", "--session", "20260101-000000-doesnotexist"],
    );
    assert!(!output.status.success(), "{output:?}");
    assert_ne!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("unknown session"), "{stderr}");
    assert!(!stderr.contains("https://github.com"), "{stderr}");
    assert_eq!(
        std::fs::read_dir(&cwd).unwrap().count(),
        0,
        "a failed report must not write a file"
    );

    // An unknown session against a missing state root is the same failure, and
    // it must not create that root either.
    let absent = root.path().join("absent-state");
    let output = cli(&absent, &cwd, &["report", "--session", SESSION_ID]);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        !absent.exists(),
        "a failed report must not create the state root"
    );
    assert_eq!(std::fs::read_dir(&cwd).unwrap().count(), 0);
}

#[test]
fn a_missing_session_argument_is_a_usage_error() {
    let root = tempdir().unwrap();
    let (home, cwd) = layout(root.path());

    let output = cli(&home, &cwd, &["report"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "kepik: missing --session <id>\n"
    );
    assert_eq!(std::fs::read_dir(&cwd).unwrap().count(), 0);
    assert!(
        !home.exists(),
        "a usage error must not create the state root"
    );
}

/// A refused report is an operational failure, not a success with an empty
/// body: non-zero exit, the reason on stderr, no URL, no file. `AKIA1234` as
/// the model family is caught by the builder's `contains_secret_pattern` gate
/// while `redact_for_diagnostics` leaves it alone, so this refusal is real.
#[test]
fn a_refused_report_exits_non_zero_with_no_url_and_no_file() {
    let root = tempdir().unwrap();
    let (home, cwd) = layout(root.path());
    let session = home.join("sessions").join(SESSION_ID);
    std::fs::create_dir_all(&session).unwrap();
    std::fs::write(
        session.join("events.jsonl"),
        concat!(
            "{\"n\":0,\"ts\":1,\"kind\":\"turn_start\",\"turn_id\":\"t1\",\"model\":\"AKIA1234\"}\n",
            "{\"n\":1,\"ts\":2,\"kind\":\"turn_end\",\"reason\":\"done\"}\n",
        ),
    )
    .unwrap();

    let output = cli(&home, &cwd, &["report", "--session", SESSION_ID]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("report refused"), "{stderr}");
    assert!(!stderr.contains("https://github.com"), "{stderr}");
    assert_eq!(std::fs::read_dir(&cwd).unwrap().count(), 0);

    let json = cli(&home, &cwd, &["report", "--session", SESSION_ID, "--json"]);
    assert_eq!(json.status.code(), Some(1), "{json:?}");
    let value = serde_json::from_slice::<Value>(&json.stdout).expect("JSON refusal");
    assert_eq!(
        value
            .as_object()
            .expect("JSON object")
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["error"])
    );
    assert!(
        value["error"].as_str().unwrap().contains("fail-closed"),
        "{value}"
    );
    assert!(!value["error"]
        .as_str()
        .unwrap()
        .contains("https://github.com"));
    assert_eq!(std::fs::read_dir(&cwd).unwrap().count(), 0);
}

#[test]
fn the_model_comes_from_the_last_row_that_names_one() {
    let root = tempdir().unwrap();
    let (home, cwd) = layout(root.path());
    let session = home.join("sessions").join(SESSION_ID);
    std::fs::create_dir_all(&session).unwrap();
    std::fs::write(
        session.join("events.jsonl"),
        concat!(
            "{\"n\":0,\"ts\":1,\"kind\":\"meta\",\"model\":\"model-a\"}\n",
            "{\"n\":1,\"ts\":2,\"kind\":\"turn_start\",\"turn_id\":\"t1\",\"model\":\"model-b\"}\n",
            "{\"n\":2,\"ts\":3,\"kind\":\"turn_end\",\"reason\":\"done\"}\n",
        ),
    )
    .unwrap();

    let output = cli(&home, &cwd, &["report", "--session", SESSION_ID]);
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let url = issue_url_line(&stdout);
    // The title carries the model family; `meta`'s earlier value must lose.
    assert!(url.contains("model-b"), "{url}");
    assert!(!url.contains("model-a"), "{url}");
}

#[test]
fn a_journal_without_a_model_reports_unknown_and_no_default() {
    let root = tempdir().unwrap();
    let (home, cwd) = layout(root.path());
    let session = home.join("sessions").join(SESSION_ID);
    std::fs::create_dir_all(&session).unwrap();
    std::fs::write(
        session.join("events.jsonl"),
        concat!(
            "{\"n\":0,\"ts\":1,\"kind\":\"meta\"}\n",
            "{\"n\":1,\"ts\":2,\"kind\":\"turn_end\",\"reason\":\"stalled\"}\n",
        ),
    )
    .unwrap();

    let output = cli(&home, &cwd, &["report", "--session", SESSION_ID]);
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let url = issue_url_line(&stdout);
    let markdown =
        std::fs::read_to_string(cwd.join(format!("kepik-report-{SESSION_ID}.md"))).unwrap();
    assert!(
        markdown.contains("\"model_family\": \"unknown\""),
        "{markdown}"
    );
    // The built-in fallback model is a CLI default, never a report fact.
    assert!(!url.contains("gemini-4-neon"), "{url}");
    assert!(!markdown.contains("gemini-4-neon"), "{markdown}");
}

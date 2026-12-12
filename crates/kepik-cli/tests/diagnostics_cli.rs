//! Stable, read-only diagnostics for staged native journals.
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::tempdir;

const SESSION_ID: &str = "20261122-120000-aaaaaaaaaaaaaaaa";

fn cli(root: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kepik"))
        .args(arguments)
        .env("KEPIK_HOME", root)
        .env_remove("KEPIK_API_KEY")
        .output()
        .unwrap()
}

fn parse_success(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn keys(value: &Value) -> BTreeSet<&str> {
    value
        .as_object()
        .expect("JSON object")
        .keys()
        .map(String::as_str)
        .collect()
}

fn map(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn staged_home(root: &Path) -> std::path::PathBuf {
    let home = root.join("native");
    let mut journal =
        kepik_core::NativeJournal::create_session(&home, SESSION_ID, Map::new()).unwrap();
    journal
        .append("user", map(json!({"text":"inspect me"})))
        .unwrap();
    journal
        .append(
            "action",
            map(json!({
                "call_id":"read-1",
                "tool":"read",
                "args_hash":"sha256:read-1",
                "arguments":{"path":"README.md"},
                "executed":false
            })),
        )
        .unwrap();
    journal
        .append(
            "tool_result",
            map(json!({
                "call_id":"read-1",
                "tool":"read",
                "status":"succeeded",
                "executed":true,
                "action_id":"ev:2"
            })),
        )
        .unwrap();
    journal
        .append("assistant", map(json!({"text":"done"})))
        .unwrap();
    journal
        .append("turn_end", map(json!({"reason":"done"})))
        .unwrap();
    home
}

#[test]
fn doctor_json_schema_has_stable_expected_keys() {
    let root = tempdir().unwrap();
    let home = root.path().join("missing-native-home");
    let report = parse_success(&cli(&home, &["doctor", "--json"]));

    assert_eq!(
        keys(&report),
        BTreeSet::from([
            "canonical_journal_contract",
            "daemon_endpoint",
            "feature_flags",
            "kepik_home",
            "kepik_home_exists",
            "native_journal_role",
            "native_live_authority",
            "native_staged",
            "native_staging_manifest",
            "ok",
            "pending_restore_intents",
            "protocol",
            "python_required",
            "restore_recovery_required",
            "runtime",
            "rust_version",
            "schema_version",
            "sessions_exists",
            "staged_inspection",
            "state_mutated",
            "version_manifest",
        ])
    );
    assert_eq!(
        keys(&report["staged_inspection"]),
        BTreeSet::from([
            "failed_session_count",
            "native_live_authority",
            "schema",
            "session_count",
            "sessions",
            "state_mutated",
            "tail_limit",
            "valid_session_count",
        ])
    );
    assert_eq!(
        report["staged_inspection"]["schema"],
        "kepik.cli.staged-root-inspection/1"
    );
    assert_eq!(report["staged_inspection"]["tail_limit"], 20);
    assert_eq!(report["staged_inspection"]["sessions"], json!([]));
    assert_eq!(report["state_mutated"], false);
    assert!(!home.exists());
}

#[test]
fn journal_inspect_summarizes_tail_and_verifies_receipts_without_writing() {
    let root = tempdir().unwrap();
    let home = staged_home(root.path());
    let session = home.join("sessions").join(SESSION_ID);
    let journal_path = session.join("events.jsonl");
    let before = std::fs::read(&journal_path).unwrap();
    let lock_before = std::fs::read(session.join(".native-journal.lock")).unwrap();
    let entries_before = std::fs::read_dir(&session).unwrap().count();

    let report = parse_success(&cli(
        &home,
        &[
            "migrate",
            "journal-inspect",
            "--tail",
            "3",
            session.to_str().unwrap(),
        ],
    ));

    assert_eq!(
        keys(&report),
        BTreeSet::from([
            "error",
            "journal_tail",
            "native_live_authority",
            "ok",
            "receipt_verification",
            "schema",
            "session_id",
            "state_mutated",
        ])
    );
    assert_eq!(report["schema"], "kepik.cli.staged-session-inspection/1");
    assert_eq!(report["ok"], true);
    assert_eq!(report["state_mutated"], false);
    assert_eq!(report["native_live_authority"], false);
    assert_eq!(report["error"], Value::Null);

    let tail = &report["journal_tail"];
    assert_eq!(
        keys(tail),
        BTreeSet::from([
            "event_count",
            "events",
            "kind_counts",
            "schema",
            "tail_event_count",
            "tail_kind_counts",
            "tail_limit",
        ])
    );
    assert_eq!(tail["schema"], "kepik.cli.journal-tail-summary/1");
    assert_eq!(tail["event_count"], 6);
    assert_eq!(tail["tail_limit"], 3);
    assert_eq!(tail["tail_event_count"], 3);
    assert_eq!(tail["kind_counts"]["meta"], 1);
    assert_eq!(tail["kind_counts"]["tool_result"], 1);
    assert_eq!(tail["tail_kind_counts"]["tool_result"], 1);
    assert_eq!(tail["tail_kind_counts"]["assistant"], 1);
    assert_eq!(tail["tail_kind_counts"]["turn_end"], 1);
    assert_eq!(
        tail["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|event| event["kind"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["tool_result", "assistant", "turn_end"]
    );
    assert_eq!(
        keys(&tail["events"][0]),
        BTreeSet::from(["event_id", "kind", "seq", "ts"])
    );

    let receipts = &report["receipt_verification"];
    assert_eq!(
        keys(receipts),
        BTreeSet::from([
            "action_count",
            "denied_or_rejected_count",
            "duplicate_action_count",
            "duplicate_result_count",
            "identity_mismatch_count",
            "missing_result_count",
            "orphan_result_count",
            "result_count",
            "schema",
            "uncertain_count",
            "valid",
            "verified_count",
        ])
    );
    assert_eq!(
        receipts["schema"],
        "kepik.cli.receipt-verification-summary/1"
    );
    assert_eq!(receipts["action_count"], 1);
    assert_eq!(receipts["result_count"], 1);
    assert_eq!(receipts["verified_count"], 1);
    assert_eq!(receipts["valid"], true);
    assert_eq!(std::fs::read(&journal_path).unwrap(), before);
    assert_eq!(
        std::fs::read(session.join(".native-journal.lock")).unwrap(),
        lock_before
    );
    assert_eq!(std::fs::read_dir(&session).unwrap().count(), entries_before);
}

#[test]
fn receipt_verification_fails_closed_for_missing_or_orphaned_results() {
    let root = tempdir().unwrap();
    let home = root.path().join("native");
    let mut journal =
        kepik_core::NativeJournal::create_session(&home, SESSION_ID, Map::new()).unwrap();
    journal
        .append(
            "action",
            map(json!({"call_id":"pending","tool":"read","args_hash":"sha256:p"})),
        )
        .unwrap();
    journal
        .append(
            "tool_result",
            map(json!({
                "call_id":"orphan",
                "tool":"read",
                "status":"succeeded",
                "executed":true
            })),
        )
        .unwrap();
    let session = home.join("sessions").join(SESSION_ID);

    let report = parse_success(&cli(
        &home,
        &["migrate", "journal-inspect", session.to_str().unwrap()],
    ));
    let receipts = &report["receipt_verification"];
    assert_eq!(receipts["valid"], false);
    assert_eq!(receipts["missing_result_count"], 1);
    assert_eq!(receipts["orphan_result_count"], 1);
    assert_eq!(receipts["verified_count"], 0);
}

#[test]
fn receipt_verification_rejects_duplicate_and_mismatched_identities() {
    let root = tempdir().unwrap();
    let home = root.path().join("native");
    let mut journal =
        kepik_core::NativeJournal::create_session(&home, SESSION_ID, Map::new()).unwrap();
    // Two actions sharing one call identity, and a result whose action link
    // points at the wrong sequence: neither may count as verified.
    for _ in 0..2 {
        journal
            .append(
                "action",
                map(json!({"call_id":"twice","tool":"exec","args_hash":"sha256:t"})),
            )
            .unwrap();
    }
    journal
        .append(
            "tool_result",
            map(json!({
                "call_id":"twice",
                "tool":"exec",
                "status":"succeeded",
                "executed":true,
                "action_id":"ev:0"
            })),
        )
        .unwrap();
    journal
        .append(
            "action",
            map(json!({"call_id":"wrong-link","tool":"read","args_hash":"sha256:w"})),
        )
        .unwrap();
    journal
        .append(
            "tool_result",
            map(json!({
                "call_id":"wrong-link",
                "tool":"exec",
                "status":"succeeded",
                "executed":true,
                "action_id":"ev:99"
            })),
        )
        .unwrap();
    let session = home.join("sessions").join(SESSION_ID);

    let report = parse_success(&cli(
        &home,
        &["migrate", "journal-inspect", session.to_str().unwrap()],
    ));
    let receipts = &report["receipt_verification"];
    assert_eq!(receipts["action_count"], 3);
    assert_eq!(receipts["result_count"], 2);
    assert_eq!(receipts["duplicate_action_count"], 1);
    assert_eq!(receipts["identity_mismatch_count"], 1);
    assert_eq!(receipts["verified_count"], 0);
    assert_eq!(receipts["valid"], false);
}

#[test]
fn receipt_verification_accepts_an_unexecuted_policy_denial_without_an_action() {
    let root = tempdir().unwrap();
    let home = root.path().join("native");
    let session = home.join("sessions").join(SESSION_ID);
    let mut journal =
        kepik_core::NativeJournal::create_session(&home, SESSION_ID, Map::new()).unwrap();
    journal
        .append(
            "tool_result",
            map(json!({
                "call_id":"denied-1",
                "tool":"write",
                "status":"denied",
                "executed":false,
                "action_id":null,
                "meta":{"args_hash":"sha256:aaaaaaaaaaaaaaaa"}
            })),
        )
        .unwrap();
    let report = parse_success(&cli(
        &home,
        &["migrate", "journal-inspect", session.to_str().unwrap()],
    ));
    let receipts = &report["receipt_verification"];
    assert_eq!(receipts["action_count"], 0);
    assert_eq!(receipts["result_count"], 1);
    assert_eq!(receipts["orphan_result_count"], 0);
    assert_eq!(receipts["verified_count"], 1);
    assert_eq!(receipts["denied_or_rejected_count"], 1);
    assert_eq!(receipts["valid"], true);
}

#[test]
fn doctor_json_reports_staged_sessions_and_a_bounded_tail() {
    let root = tempdir().unwrap();
    let home = staged_home(root.path());
    let session = home.join("sessions").join(SESSION_ID);
    let before = std::fs::read(session.join("events.jsonl")).unwrap();

    let report = parse_success(&cli(&home, &["doctor", "--json"]));
    let staged = &report["staged_inspection"];
    assert_eq!(staged["session_count"], 1);
    assert_eq!(staged["valid_session_count"], 1);
    assert_eq!(staged["failed_session_count"], 0);
    assert_eq!(staged["tail_limit"], 20);
    assert_eq!(staged["state_mutated"], false);
    assert_eq!(staged["sessions"][0]["session_id"], SESSION_ID);
    assert_eq!(staged["sessions"][0]["ok"], true);
    assert_eq!(staged["sessions"][0]["journal_tail"]["tail_event_count"], 6);
    assert_eq!(
        staged["sessions"][0]["receipt_verification"]["verified_count"],
        1
    );
    assert_eq!(std::fs::read(session.join("events.jsonl")).unwrap(), before);
    assert_eq!(report["sessions_exists"], true);

    let human = cli(&home, &["doctor"]);
    assert!(human.status.success());
    assert!(String::from_utf8(human.stdout)
        .unwrap()
        .contains("staged sessions: 1 (1 verified, 0 need attention)"));
}

#[test]
fn doctor_counts_a_session_with_unpaired_receipts_as_needing_attention() {
    let root = tempdir().unwrap();
    let home = root.path().join("native");
    let mut journal =
        kepik_core::NativeJournal::create_session(&home, SESSION_ID, Map::new()).unwrap();
    journal
        .append(
            "action",
            map(json!({"call_id":"never-settled","tool":"exec","args_hash":"sha256:x"})),
        )
        .unwrap();

    let report = parse_success(&cli(&home, &["doctor", "--json"]));
    let staged = &report["staged_inspection"];
    assert_eq!(staged["session_count"], 1);
    assert_eq!(staged["valid_session_count"], 0);
    assert_eq!(staged["failed_session_count"], 1);
    assert_eq!(staged["sessions"][0]["ok"], false);
    assert_eq!(
        staged["sessions"][0]["receipt_verification"]["missing_result_count"],
        1
    );
}

#[test]
fn a_torn_journal_tail_is_reported_and_never_verified() {
    let root = tempdir().unwrap();
    let home = staged_home(root.path());
    let session = home.join("sessions").join(SESSION_ID);
    let journal_path = session.join("events.jsonl");
    let good = std::fs::read(&journal_path).unwrap();
    let mut torn = good.clone();
    torn.extend_from_slice(b"{\"schema\":\"kepik.rust.session/1\",\"seq\":6");
    std::fs::write(&journal_path, &torn).unwrap();
    let lock_path = session.join(".native-journal.lock");
    let lock_before = std::fs::read(&lock_path).unwrap();
    let entries_before = std::fs::read_dir(&session).unwrap().count();

    let report = parse_success(&cli(
        &home,
        &["migrate", "journal-inspect", session.to_str().unwrap()],
    ));
    assert_eq!(report["ok"], false);
    // The error shape stays the redacted warning list the CLI already emits.
    let errors = report["error"].as_array().expect("warning list");
    assert_eq!(errors.len(), 1);
    assert!(
        errors[0]
            .as_str()
            .unwrap()
            .contains("torn final native journal line"),
        "{errors:?}"
    );
    assert_eq!(report["journal_tail"]["event_count"], 6);
    assert_eq!(report["receipt_verification"]["valid"], false);
    // Inspection must not repair the tail, rewrite the journal or create a lock.
    assert_eq!(std::fs::read(&journal_path).unwrap(), torn);
    assert_eq!(std::fs::read(&lock_path).unwrap(), lock_before);
    assert_eq!(std::fs::read_dir(&session).unwrap().count(), entries_before);
}

#[test]
fn journal_inspect_defaults_to_twenty_tail_events() {
    let root = tempdir().unwrap();
    let home = root.path().join("native");
    let mut journal =
        kepik_core::NativeJournal::create_session(&home, SESSION_ID, Map::new()).unwrap();
    for index in 0..25 {
        journal.append("note", map(json!({"index":index}))).unwrap();
    }
    let session = home.join("sessions").join(SESSION_ID);
    let report = parse_success(&cli(
        &home,
        &["migrate", "journal-inspect", session.to_str().unwrap()],
    ));
    let tail = &report["journal_tail"];
    assert_eq!(tail["tail_limit"], 20);
    assert_eq!(tail["tail_event_count"], 20);
    assert_eq!(tail["event_count"], 26);
    assert_eq!(tail["kind_counts"]["meta"], 1);
    assert_eq!(tail["kind_counts"]["note"], 25);
    assert_eq!(tail["tail_kind_counts"]["note"], 20);
    assert_eq!(tail["events"][0]["seq"], 6);
    assert_eq!(tail["events"][19]["seq"], 25);
}

#[test]
fn verify_commands_add_staged_inspection_without_changing_validity() {
    let root = tempdir().unwrap();
    let source = root.path().join("source.jsonl");
    let session = root.path().join("converted");
    std::fs::write(
        &source,
        b"{\"n\":0,\"ts\":1,\"kind\":\"user\",\"text\":\"hello\"}\n",
    )
    .unwrap();
    let staged = parse_success(&cli(
        root.path(),
        &[
            "migrate",
            "stage",
            "--apply",
            source.to_str().unwrap(),
            session.to_str().unwrap(),
        ],
    ));
    assert_eq!(staged["verification"]["valid"], true);

    let verified = parse_success(&cli(
        root.path(),
        &["migrate", "verify", session.to_str().unwrap()],
    ));
    assert_eq!(verified["valid"], true);
    assert_eq!(
        verified["staged_inspection"]["schema"],
        "kepik.cli.staged-session-inspection/1"
    );
    assert_eq!(verified["staged_inspection"]["state_mutated"], false);
}

#[test]
fn journal_inspect_validates_tail_arguments() {
    let root = tempdir().unwrap();
    let home = staged_home(root.path());
    let session = home.join("sessions").join(SESSION_ID);
    for arguments in [
        vec![
            "migrate",
            "journal-inspect",
            "--tail",
            "0",
            session.to_str().unwrap(),
        ],
        vec![
            "migrate",
            "journal-inspect",
            "--tail",
            "101",
            session.to_str().unwrap(),
        ],
        vec![
            "migrate",
            "journal-inspect",
            "--tail",
            "nope",
            session.to_str().unwrap(),
        ],
        vec!["migrate", "journal-inspect", "--tail"],
    ] {
        let output = cli(&home, &arguments);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}: {output:?}");
    }
}

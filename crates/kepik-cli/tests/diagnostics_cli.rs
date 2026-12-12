//! Stable, read-only diagnostics for native journals via `doctor --json`.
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

    let report = parse_success(&cli(&home, &["doctor", "--json"]));
    let receipts = &report["staged_inspection"]["sessions"][0]["receipt_verification"];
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

    let report = parse_success(&cli(&home, &["doctor", "--json"]));
    let receipts = &report["staged_inspection"]["sessions"][0]["receipt_verification"];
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
    let report = parse_success(&cli(&home, &["doctor", "--json"]));
    let receipts = &report["staged_inspection"]["sessions"][0]["receipt_verification"];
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

    let report = parse_success(&cli(&home, &["doctor", "--json"]));
    let session_report = &report["staged_inspection"]["sessions"][0];
    assert_eq!(session_report["ok"], false);
    let errors = session_report["error"].as_array().expect("warning list");
    assert_eq!(errors.len(), 1);
    assert!(
        errors[0]
            .as_str()
            .unwrap()
            .contains("torn final native journal line"),
        "{errors:?}"
    );
    assert_eq!(session_report["journal_tail"]["event_count"], 6);
    assert_eq!(session_report["receipt_verification"]["valid"], false);
    assert_eq!(std::fs::read(&journal_path).unwrap(), torn);
    assert_eq!(std::fs::read(&lock_path).unwrap(), lock_before);
    assert_eq!(std::fs::read_dir(&session).unwrap().count(), entries_before);
}

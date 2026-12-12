use kepik_core::cancellation::TurnCancellation;
use kepik_core::caps::{CapabilityProfile, CapabilityStore, CapsOptions, StoreError, View};
use kepik_core::version::{
    parse_feature_flags, parse_release_version, version_manifest, VERSION_MANIFEST_JSON,
};
use kepik_types::{
    normalized_prefix_covers, normalized_prefixes_overlap, LineRange, SubagentReportEnvelope,
    SwarmBudget, TerritoryAccessMode, TerritoryLease, MAX_SWARM_CHILDREN, MAX_SWARM_DEPTH,
};
use serde_json::{json, Value};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn lease(prefix: &str) -> TerritoryLease {
    TerritoryLease::new("agent", prefix, TerritoryAccessMode::ReadWrite, 1)
}

#[test]
fn lease_prefix_normalization_and_overlap_are_symmetric_at_boundaries() {
    let variants = ["src/a", "./src/a/", "/src//a/./", "src\\a\\", "src/a/."];
    for left in variants {
        for right in variants {
            assert!(normalized_prefixes_overlap(left, right));
            assert_eq!(
                normalized_prefixes_overlap(left, right),
                normalized_prefixes_overlap(right, left),
                "overlap must be symmetric for {left:?} and {right:?}"
            );
        }
    }
    for (left, right) in [("/src/a", "/src/ab"), ("Case", "case"), ("src/a", "src/b")] {
        assert!(!normalized_prefixes_overlap(left, right));
        assert_eq!(
            normalized_prefixes_overlap(left, right),
            normalized_prefixes_overlap(right, left)
        );
    }
    assert!(normalized_prefixes_overlap("/", "src/a"));
    assert!(lease("").covers_path("anything"));
    assert!(!normalized_prefixes_overlap("src/../secret", "src"));
}

#[test]
fn lease_expires_boundaries_are_half_open_and_multi_path_lease_uses_all_prefixes() {
    let mut timed = lease("work");
    timed.expires_at = Some(500.0);
    timed.expires_seq = Some(50);
    assert!(timed.is_active(Some(499.9), Some(49)));
    assert!(!timed.is_active(Some(500.0), Some(49)));
    assert!(!timed.is_active(Some(499.9), Some(50)));
    assert!(
        timed.is_active(None, None),
        "unbounded clock/seq context stays active"
    );
    timed.revoked = true;
    assert!(!timed.is_active(Some(499.9), Some(49)));

    let mut multi = lease("alpha");
    multi.subagent_id = "multi".into();
    multi.paths = vec!["beta/".into(), "./gamma".into()];
    assert!(multi.covers_path("beta/file"));
    assert!(multi.covers_path("gamma/file"));
    assert!(!multi.covers_path("delta/file"));
    assert!(normalized_prefix_covers("alpha", "alpha/file.rs"));
    assert!(!normalized_prefix_covers("alpha", "alphabeta"));
    assert!(!normalized_prefix_covers("alpha", "./../escape"));
    // `NormalizedPrefixesOverlap` guards lease exhaustion; the whole-workspace
    // lease is the sole prefix that may cover the reserved state root.
    assert!(normalized_prefix_covers("", "state/native"));
}

#[tokio::test]
async fn concurrent_cancellations_and_late_subscribers_never_miss_a_wakeup() {
    let cancellation = TurnCancellation::default();
    let mut waiters = Vec::new();
    for _ in 0..64 {
        let token = cancellation.clone();
        waiters.push(tokio::spawn(async move { token.cancelled().await }));
    }
    tokio::task::yield_now().await;
    let mut cancellers = Vec::new();
    for _ in 0..8 {
        let token = cancellation.clone();
        cancellers.push(tokio::spawn(async move { token.request_now() }));
    }
    // `request_now` is a swap: exactly one racer observes the RUNNING→STOP_NOW
    // transition, the rest observe an already-set STOP_NOW and report false.
    let mut winners = 0;
    for canceller in cancellers {
        winners += usize::from(canceller.await.unwrap());
    }
    assert_eq!(winners, 1, "exactly one concurrent swap may win");
    assert!(
        !cancellation.request_now(),
        "duplicate cancel is idempotent"
    );
    // A subscriber created only AFTER cancellation must also wake instantly.
    tokio::time::timeout(Duration::from_millis(500), cancellation.cancelled())
        .await
        .expect("late subscriber must wake instantly");
    for waiter in waiters {
        tokio::time::timeout(Duration::from_millis(500), waiter)
            .await
            .expect("no waiter may miss the broadcast")
            .unwrap();
    }
}

#[test]
fn subagent_wire_types_preserve_unknown_fields_and_enforce_budget_ranges() {
    let budget: SwarmBudget = serde_json::from_value(json!({
        "max_depth": MAX_SWARM_DEPTH,
        "max_children": MAX_SWARM_CHILDREN,
        "token_cap": 1,
        "step_cap": 1,
        "future_budget": {"retained": true}
    }))
    .expect("unknown budget field should be tolerated");
    assert_eq!(budget.max_depth(), MAX_SWARM_DEPTH);
    assert!(serde_json::from_value::<SwarmBudget>(json!({
        "max_depth": MAX_SWARM_DEPTH + 1,
        "max_children": 1,
        "token_cap": 1,
        "step_cap": 1
    }))
    .is_err());
    assert!(serde_json::from_value::<SwarmBudget>(json!({
        "max_depth": 0, "max_children": 0, "token_cap": 0, "step_cap": 1
    }))
    .is_err());
    // Negative dimensions are refused instead of wrapping into an enormous u8.
    for negative in [
        json!({"max_depth": -1, "max_children": 1, "token_cap": 1, "step_cap": 1}),
        json!({"max_depth": 1, "max_children": -1, "token_cap": 1, "step_cap": 1}),
        json!({"max_depth": 256, "max_children": 1, "token_cap": 1, "step_cap": 1}),
        json!({"max_depth": 1, "max_children": 256, "token_cap": 1, "step_cap": 1}),
    ] {
        assert!(
            serde_json::from_value::<SwarmBudget>(negative.clone()).is_err(),
            "out-of-range budget accepted: {negative}"
        );
    }

    let mut lease_doc = serde_json::to_value(lease("./work/")).unwrap();
    lease_doc["future_lease"] = json!({"retained": true});
    let decoded: TerritoryLease = serde_json::from_value(lease_doc).unwrap();
    assert_eq!(decoded.extra["future_lease"]["retained"], true);
    assert_eq!(
        serde_json::to_value(decoded).unwrap()["future_lease"]["retained"],
        true
    );

    let mut report_doc = json!({
        "session_id": "s", "handle": "h", "future_report": 7,
        "sections": {"answer": "done", "confidence": "high", "future_section": "kept"},
        "evidence_refs": [{
            "kind": "file", "path_or_uri": "src/main.rs", "sha256": "sha256:x",
            "verified": true, "future_evidence": 9
        }],
        "report_ok": true
    });
    let report: SubagentReportEnvelope = serde_json::from_value(report_doc.clone()).unwrap();
    assert_eq!(report.extra["future_report"], 7);
    assert_eq!(report.sections.extra["future_section"], "kept");
    assert_eq!(report.evidence_refs[0].extra["future_evidence"], 9);
    report_doc["sections"]["confidence"] = json!("unknown");
    assert!(serde_json::from_value::<SubagentReportEnvelope>(report_doc).is_err());
    assert!(LineRange::new(0, 1).is_err());
    assert!(LineRange::new(2, 1).is_err());
}

#[tokio::test]
async fn cancellation_priority_is_monotonic_late_subscribers_wake_and_children_share_state() {
    let parent = TurnCancellation::default();
    assert!(parent.request_message());
    assert!(parent.message_stop_requested());
    assert!(!parent.is_now());
    assert!(parent.request_now());
    assert!(parent.is_now(), "now must override the weaker message stop");
    assert!(!parent.request_message());
    assert!(
        !parent.request_now(),
        "duplicate now cancellation is idempotent"
    );

    // A subscriber that starts listening after cancellation must wake instantly
    // (generation-counter handoff, not a stored-permit race).
    let late = parent.clone();
    tokio::time::timeout(Duration::from_millis(100), late.now_cancelled())
        .await
        .expect("late subscriber must wake immediately after cancellation");
    let child = parent.clone();
    tokio::time::timeout(Duration::from_millis(100), child.cancelled())
        .await
        .expect("child token clone must observe parent cancellation");
}

#[test]
fn version_contract_is_stable_and_metadata_is_nonempty() {
    let manifest = version_manifest();
    assert_eq!(manifest["schema"], "kepik.version/1");
    assert!(!manifest["version"].as_str().unwrap_or_default().is_empty());
    assert!(!manifest["protocol"].as_str().unwrap_or_default().is_empty());
    assert!(manifest["schema_version"].as_u64().unwrap_or_default() > 0);
    assert!(!manifest["storage_contract"]
        .as_str()
        .unwrap_or_default()
        .is_empty());
    assert_eq!(
        serde_json::from_str::<Value>(VERSION_MANIFEST_JSON).unwrap(),
        manifest
    );
    assert!(parse_release_version("1.2.3-alpha.1+build.7").is_ok());
    for invalid in ["", "01.2.3", "1.2", "1.2.3-01", "1.2.3+bad_build"] {
        assert!(
            parse_release_version(invalid).is_err(),
            "accepted {invalid:?}"
        );
    }
    let flags = parse_feature_flags(["steer.v1", "unknown.v9", "queue.v0", "steer.v1"]);
    assert_eq!(flags.known(), &["queue.v0", "steer.v1"]);
    assert_eq!(flags.ignored_unknown_count(), 1);
}

#[test]
fn semver_build_metadata_is_validated_but_ignored_for_precedence() {
    // Build metadata is validated but excluded from precedence, so these two
    // parse successfully and compare equal (SemVer rule 11).
    let with_build = parse_release_version("1.0.0-alpha+001").unwrap();
    let without_build = parse_release_version("1.0.0-alpha").unwrap();
    assert_eq!(with_build, without_build);
    // An unbound numeric prerelease must parse and order by its digit length,
    // not overflow a u64.
    let huge = parse_release_version("1.0.0-100000000000000000000000000000001").unwrap();
    assert!(huge > parse_release_version("1.0.0-99999999999999999999").unwrap());
    assert!(huge < parse_release_version("1.0.0-alpha").unwrap());
    // The canonical embedded manifest version is strict SemVer.
    assert!(parse_release_version(kepik_core::version::MANIFEST_VERSION).is_ok());
}

fn caps_profile() -> CapabilityProfile {
    CapabilityProfile {
        model: "m".into(),
        ok: true,
        error: String::new(),
        ttft: None,
        total_s: None,
        ts: Some(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs_f64(),
        ),
        protocol: None,
        native_tools: None,
        py_repl: None,
        vision: None,
        context_length: None,
        max_output_tokens: None,
        limits_source: None,
        calibration: None,
        suspected_ts: None,
    }
}

#[test]
fn caps_refuses_non_finite_timestamps_instead_of_silently_dropping_a_quarantine() {
    let home = tempfile::tempdir().unwrap();
    let store = CapabilityStore::open(home.path(), "https://x", CapsOptions::default()).unwrap();
    store.store_profile(&caps_profile()).unwrap();
    // JSON has no NaN/Infinity literal, so a non-finite timestamp serializes to
    // `null` — which the read path treats as "no quarantine mark". A breaker
    // that passes a non-finite timestamp must be told it failed, not silently
    // have its quarantine dropped.
    for non_finite in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let outcome = store.set_suspected("m", non_finite);
        assert!(
            matches!(outcome, Err(StoreError::NonFiniteTimestamp(_))),
            "non-finite {non_finite} must be refused, got {outcome:?}"
        );
    }
    // The row is untouched: no quarantine written, no `null` poison.
    assert!(matches!(store.view("m"), View::Measured(_)));
    // A finite mark still quarantines exactly as before.
    store
        .set_suspected(
            "m",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs_f64(),
        )
        .unwrap();
    assert_eq!(store.view("m"), View::Fenced);

    // The same guard applies to the profile write path: a profile carrying a
    // non-finite `ts` or `suspected_ts` is refused rather than silently
    // degraded (a non-finite `suspected_ts` would otherwise CLEAR the mark).
    let mut bad_suspected = caps_profile();
    bad_suspected.suspected_ts = Some(f64::NAN);
    assert!(matches!(
        store.store_profile(&bad_suspected),
        Err(StoreError::NonFiniteTimestamp(_))
    ));
    let mut bad_ts = caps_profile();
    bad_ts.ts = Some(f64::NAN);
    assert!(matches!(
        store.store_profile(&bad_ts),
        Err(StoreError::NonFiniteTimestamp(_))
    ));
}

//! Comprehensive test suite for Sub-Agents vNext substrate components
//! (Lane 2 — `sa-vnext-core`):
//! - Territory lease collisions (rw-rw, rw-ro, ro-rw), concurrent ro-ro,
//!   depth <= 2, max_children <= 4, automatic release on drop/abort/panic;
//! - SharedReadBlackboard hits, O(1) stale detection via FileSignature
//!   (dev, ino, mtime_ns, size), targeted mutation invalidation (file + prefix +
//!   search scope), and deterministic LRU eviction (entry + byte cap);
//! - Evidence-Carrying Report verification: accepts valid SHA-256 and receipt
//!   claims, rejects fabricated, stale, out-of-bounds, unbacked, missing, or
//!   workspace-escaping claims.

// Shim so the included `engine/subagents/mod.rs` (which is `pub(crate)` in
// `kepik-core` while `engine.rs` stays untouched) resolves cleanly inside this
// integration test crate — matching the `m8_subagents_invariants.rs` seam.
mod memory {
    pub mod slate_legacy {
        pub use kepik_core::memory::slate_legacy::SubagentRuntimeEntry;
    }
}

#[path = "../src/engine/subagents/mod.rs"]
mod subagents;

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};

use tempfile::tempdir;

use kepik_core::memory::blackboard::{
    BlackboardKey, FileSignature, LookupOutcome, SharedReadBlackboard,
};
use subagents::permit::{
    LeaseError, LeaseMode, TerritoryLeaseTable, MAX_LIVE_CHILDREN, MAX_SUBAGENT_DEPTH,
};
use subagents::report::{
    compute_span_sha256, parse_evidence_refs, verify_evidence_refs,
    verify_report_against_workspace, EvidenceVerificationFailure, MIN_SHA256_PREFIX_LEN,
};
use subagents::{
    finish_row_with_evidence, resolve_spawn_with_lease, SpawnResolution, SubagentFinishRow,
};

// ===========================================================================
// 1. Territory Lease Table Tests
// ===========================================================================

#[test]
fn territory_lease_collision_and_overlap_refusal() {
    let table = TerritoryLeaseTable::new();

    // Acquire an exclusive RW lease on crates/kepik-core/src (trailing slash normalized).
    let rw_guard = table
        .acquire("sub_1", "./crates/kepik-core/src/", LeaseMode::ReadWrite, 1)
        .expect("exclusive rw lease granted");
    assert_eq!(rw_guard.lease().prefix, "crates/kepik-core/src");

    // Overlapping RW lease on child prefix must be refused deterministically.
    let err_rw_child = table
        .acquire(
            "sub_2",
            "crates/kepik-core/src/engine",
            LeaseMode::ReadWrite,
            1,
        )
        .expect_err("overlapping child rw refused");
    assert!(matches!(
        err_rw_child,
        LeaseError::Conflict {
            requested_mode: LeaseMode::ReadWrite,
            conflict_mode: LeaseMode::ReadWrite,
            ..
        }
    ));

    // Overlapping RW lease on ancestor prefix (workspace root) must be refused.
    let err_rw_parent = table
        .acquire("sub_2", ".", LeaseMode::ReadWrite, 1)
        .expect_err("overlapping root rw refused");
    assert!(matches!(err_rw_parent, LeaseError::Conflict { .. }));

    // Overlapping RO lease against an active RW lease must be refused.
    let err_ro_vs_rw = table
        .acquire(
            "sub_2",
            "crates/kepik-core/src/tools",
            LeaseMode::ReadOnly,
            1,
        )
        .expect_err("ro overlapping rw refused");
    assert!(matches!(
        err_ro_vs_rw,
        LeaseError::Conflict {
            requested_mode: LeaseMode::ReadOnly,
            conflict_mode: LeaseMode::ReadWrite,
            ..
        }
    ));

    // Disjoint sibling prefix with shared string prefix (not component boundary) succeeds.
    let sibling = table
        .acquire(
            "sub_2",
            "crates/kepik-core/src_extra",
            LeaseMode::ReadWrite,
            1,
        )
        .expect("component-disjoint sibling rw succeeds");

    // Access boundary checks.
    assert!(table.check_write_access("sub_1", "crates/kepik-core/src/lib.rs"));
    assert!(!table.check_write_access("sub_1", "crates/kepik-core/src_extra/lib.rs"));
    assert!(table.check_write_access("sub_2", "crates/kepik-core/src_extra/lib.rs"));
    assert!(!table.check_write_access("sub_1", "../outside.rs"));
    assert!(!table.check_write_access("unknown", "crates/kepik-core/src/lib.rs"));

    // Concurrent RO leases on overlapping prefixes are allowed once RW drops.
    drop(rw_guard);
    assert_eq!(table.active_count(), 1);

    let ro1 = table
        .acquire("sub_3", "crates/kepik-core/src", LeaseMode::ReadOnly, 1)
        .expect("first ro lease granted");
    let ro2 = table
        .acquire(
            "sub_4",
            "crates/kepik-core/src/engine",
            LeaseMode::ReadOnly,
            1,
        )
        .expect("overlapping ro lease allowed");

    // Read access granted, write access denied on RO leases.
    assert!(table.check_read_access("sub_3", "crates/kepik-core/src/engine/mod.rs"));
    assert!(!table.check_write_access("sub_3", "crates/kepik-core/src/engine/mod.rs"));

    // RW overlapping active RO must be refused (drop sibling first so max_children=4 has room).
    drop(sibling);
    let err_rw_vs_ro = table
        .acquire("sub_5", "crates/kepik-core", LeaseMode::ReadWrite, 1)
        .expect_err("rw overlapping ro refused");
    assert!(matches!(
        err_rw_vs_ro,
        LeaseError::Conflict {
            requested_mode: LeaseMode::ReadWrite,
            conflict_mode: LeaseMode::ReadOnly,
            ..
        }
    ));

    drop(ro1);
    drop(ro2);
    assert_eq!(table.active_count(), 0);
}

#[test]
fn territory_lease_releases_automatically_on_abort_and_panic() {
    let table = TerritoryLeaseTable::new();

    // Simulate a subagent task aborting via panic unwind while holding an RW lease.
    let unwind = catch_unwind(AssertUnwindSafe(|| {
        let _guard = table
            .acquire(
                "sub_panic",
                "crates/kepik-core/src/memory",
                LeaseMode::ReadWrite,
                1,
            )
            .expect("lease acquired");
        assert_eq!(table.active_count(), 1);
        panic!("simulated child cancellation/abort");
    }));
    assert!(unwind.is_err());

    // Lease must already be released on unwind, allowing immediate re-acquisition.
    assert_eq!(table.active_count(), 0);
    assert!(table.get("sub_panic").is_none());

    let recovered = table
        .acquire(
            "sub_next",
            "crates/kepik-core/src/memory",
            LeaseMode::ReadWrite,
            1,
        )
        .expect("territory unlocked after abort");
    assert_eq!(table.active_count(), 1);
    drop(recovered);
    assert_eq!(table.active_count(), 0);
}

#[test]
fn territory_lease_enforces_depth_and_max_children_by_construction() {
    assert_eq!(MAX_SUBAGENT_DEPTH, 2);
    assert_eq!(MAX_LIVE_CHILDREN, 4);

    // Even if a caller asks for looser bounds, with_bounds clamps to the ban list.
    let table = TerritoryLeaseTable::with_bounds(99, 99);

    // Invalid prefix rejected.
    assert!(matches!(
        table.acquire("sub_bad", "../escape", LeaseMode::ReadOnly, 1),
        Err(LeaseError::InvalidPrefix { .. })
    ));
    assert!(matches!(
        table.acquire("sub_abs", "/etc/passwd", LeaseMode::ReadOnly, 1),
        Err(LeaseError::InvalidPrefix { .. })
    ));

    // Depth > 2 refused.
    assert!(matches!(
        table.acquire("sub_deep", "crates/a", LeaseMode::ReadOnly, 3),
        Err(LeaseError::DepthExceeded {
            depth: 3,
            max_depth: 2
        })
    ));

    // Depth == 2 accepted.
    let g1 = table
        .acquire("sub_1", "crates/a", LeaseMode::ReadWrite, 2)
        .unwrap();
    let g2 = table
        .acquire("sub_2", "crates/b", LeaseMode::ReadWrite, 1)
        .unwrap();
    let g3 = table
        .acquire("sub_3", "crates/c", LeaseMode::ReadWrite, 1)
        .unwrap();
    let g4 = table
        .acquire("sub_4", "crates/d", LeaseMode::ReadWrite, 1)
        .unwrap();

    // 5th live child refused even on a disjoint path.
    assert!(matches!(
        table.acquire("sub_5", "crates/e", LeaseMode::ReadWrite, 1),
        Err(LeaseError::MaxChildrenReached {
            active: 4,
            max_children: 4
        })
    ));

    // Duplicate handle refused.
    assert!(matches!(
        table.acquire("sub_1", "crates/z", LeaseMode::ReadWrite, 1),
        Err(LeaseError::DuplicateHandle { .. })
    ));

    // Explicit release frees a slot cleanly.
    g1.release();
    let g5 = table
        .acquire("sub_5", "crates/e", LeaseMode::ReadWrite, 1)
        .expect("slot freed after release");
    assert_eq!(table.active_count(), 4);

    drop(g2);
    drop(g3);
    drop(g4);
    drop(g5);
    assert_eq!(table.active_count(), 0);
}

#[test]
fn resolve_spawn_with_lease_couples_spawn_contract_and_territory() {
    let table = TerritoryLeaseTable::new();

    // Valid spawn at parent_depth=0 -> child executes at depth=1.
    let (res, guard) = resolve_spawn_with_lease(
        &table,
        "sub_1",
        "Audit blackboard cache",
        "",
        "",
        "rw",
        0,
        0,
        "crates/kepik-core/src/memory",
        Some(40),
        Some(120.0),
        Some(50_000),
    )
    .expect("spawn + lease granted");
    assert!(matches!(res, SpawnResolution::Spawned { .. }));
    assert_eq!(guard.lease().depth, 1);
    assert_eq!(guard.lease().mode, LeaseMode::ReadWrite);
    assert_eq!(table.active_count(), 1);

    // Overlapping child spawn refused before creating any lease leak.
    let err = resolve_spawn_with_lease(
        &table,
        "sub_2",
        "Edit blackboard too",
        "",
        "",
        "rw",
        0,
        1,
        "crates/kepik-core/src/memory/blackboard.rs",
        None,
        None,
        None,
    )
    .expect_err("overlapping rw spawn refused");
    assert!(err.contains("territory conflict"));
    assert_eq!(table.active_count(), 1);

    // Depth >= 2 parent refused by spawn contract without allocating a lease.
    let err_depth = resolve_spawn_with_lease(
        &table,
        "sub_3",
        "Grandchild tries to spawn",
        "",
        "",
        "ro",
        2,
        0,
        "crates/kepik-daemon",
        None,
        None,
        None,
    )
    .expect_err("depth 2 parent refused");
    assert!(err_depth.contains("max subagent depth"));
    assert_eq!(table.active_count(), 1);

    drop(guard);
    assert_eq!(table.active_count(), 0);
}

// ===========================================================================
// 2. Shared Immutable Read/Search Blackboard Tests
// ===========================================================================

#[test]
fn blackboard_hit_stale_detection_mutation_invalidation_and_lru_bound() -> io::Result<()> {
    let tmp = tempdir()?;
    let root = tmp.path();
    let lib_rs = root.join("src/lib.rs");
    let other_rs = root.join("src/other.rs");
    fs::create_dir_all(lib_rs.parent().unwrap())?;
    fs::write(&lib_rs, "pub fn alpha() -> i32 { 1 }\n")?;
    fs::write(&other_rs, "pub fn beta() -> i32 { 2 }\n")?;

    let board = SharedReadBlackboard::new(16, 1024 * 1024);

    // 1. Insert file read and verify sibling cache hit with provenance.
    let _key = board.insert_file_read(
        root,
        "./src/lib.rs",
        1,
        Some(100),
        "pub fn alpha() -> i32 { 1 }\n",
        Some("rcpt-read-1".to_owned()),
        "sub_1",
    )?;

    match board.get_file_read(root, "src/lib.rs", 1, Some(100)) {
        LookupOutcome::Hit(entry) => {
            assert_eq!(entry.content, "pub fn alpha() -> i32 { 1 }\n");
            assert_eq!(entry.provenance_receipt_id.as_deref(), Some("rcpt-read-1"));
            assert_eq!(entry.producer_handle, "sub_1");
            assert_eq!(entry.hit_count, 1);
        }
        other => panic!("expected Hit, got {other:?}"),
    }

    // 2. O(1) stale detection via FileSignature (size/mtime/ino change) without
    // reading file content on the blackboard check.
    let old_sig = FileSignature::from_path(&lib_rs)?;
    fs::write(&lib_rs, "pub fn alpha() -> i32 { 42 /* changed size */ }\n")?;
    let new_sig = FileSignature::from_path(&lib_rs)?;
    assert_ne!(old_sig, new_sig);

    assert_eq!(
        board.get_file_read(root, "src/lib.rs", 1, Some(100)),
        LookupOutcome::StaleEvicted
    );
    assert_eq!(board.stats().stale_evictions, 1);
    assert_eq!(board.stats().entries, 0);

    // 3. Targeted invalidation on mutation evicts affected reads & overlapping
    // search queries, while preserving unrelated files and unrelated searches.
    board.insert_file_read(
        root,
        "src/lib.rs",
        1,
        Some(100),
        "pub fn alpha() -> i32 { 42 /* changed size */ }\n",
        Some("rcpt-read-2".to_owned()),
        "sub_1",
    )?;
    board.insert_file_read(
        root,
        "src/other.rs",
        1,
        Some(100),
        "pub fn beta() -> i32 { 2 }\n",
        Some("rcpt-read-3".to_owned()),
        "sub_2",
    )?;
    let search_src = BlackboardKey::search_query("src", "rg", "alpha", "--line-number").unwrap();
    let search_docs = BlackboardKey::search_query("docs", "rg", "alpha", "--line-number").unwrap();
    board.insert(
        search_src.clone(),
        "src/lib.rs:1:alpha",
        None,
        None,
        "sub_1",
    );
    board.insert(
        search_docs.clone(),
        "docs/a.md:1:alpha",
        None,
        None,
        "sub_2",
    );

    let evicted = board.invalidate_path("src/lib.rs");
    // Evicts src/lib.rs read + src-scoped search = 2 entries.
    assert_eq!(evicted, 2);
    assert_eq!(board.stats().mutation_invalidations, 2);
    assert_eq!(
        board.get_file_read(root, "src/lib.rs", 1, Some(100)),
        LookupOutcome::Miss
    );
    assert_eq!(board.get_search(&search_src), LookupOutcome::Miss);
    // Unrelated file read and unrelated search survive intact.
    assert!(matches!(
        board.get_file_read(root, "src/other.rs", 1, Some(100)),
        LookupOutcome::Hit(_)
    ));
    assert!(matches!(
        board.get_search(&search_docs),
        LookupOutcome::Hit(_)
    ));

    // 4. Deterministic LRU eviction by entry count.
    let lru_board = SharedReadBlackboard::new(2, 1024 * 1024);
    let k1 = BlackboardKey::file_read("a.rs", 1, None).unwrap();
    let k2 = BlackboardKey::file_read("b.rs", 1, None).unwrap();
    let k3 = BlackboardKey::file_read("c.rs", 1, None).unwrap();

    assert!(lru_board.insert(k1.clone(), "aaa", None, None, "sub_1"));
    assert!(lru_board.insert(k2.clone(), "bbb", None, None, "sub_1"));
    // Touch k1 so k2 becomes least-recently-used.
    assert!(matches!(
        lru_board.get_with_signature(&k1, None),
        LookupOutcome::Hit(_)
    ));
    // Insert k3 -> evicts k2.
    assert!(lru_board.insert(k3.clone(), "ccc", None, None, "sub_1"));
    assert_eq!(lru_board.stats().entries, 2);
    assert_eq!(lru_board.stats().lru_evictions, 1);
    assert_eq!(lru_board.get_with_signature(&k2, None), LookupOutcome::Miss);
    assert!(matches!(
        lru_board.get_with_signature(&k1, None),
        LookupOutcome::Hit(_)
    ));
    assert!(matches!(
        lru_board.get_with_signature(&k3, None),
        LookupOutcome::Hit(_)
    ));

    // 5. Byte-budget bound: entries exceeding max_bytes are refused and total
    // cached bytes never exceed max_bytes.
    let tiny_board = SharedReadBlackboard::new(10, 200);
    let oversized = BlackboardKey::file_read("huge.rs", 1, None).unwrap();
    assert!(!tiny_board.insert(oversized, "x".repeat(500), None, None, "sub_1"));
    assert_eq!(tiny_board.stats().entries, 0);
    assert_eq!(tiny_board.stats().total_bytes, 0);

    for i in 0..10 {
        let k = BlackboardKey::file_read(&format!("f{i}.rs"), 1, None).unwrap();
        assert!(tiny_board.insert(k, "0123456789", None, None, "sub_1"));
        assert!(tiny_board.stats().total_bytes <= 200);
    }
    assert!(tiny_board.stats().lru_evictions > 0);

    Ok(())
}

// ===========================================================================
// 3. Evidence-Carrying Report Verification Tests
// ===========================================================================

#[test]
fn evidence_verifier_accepts_valid_sha256_and_receipt_claims() -> io::Result<()> {
    let tmp = tempdir()?;
    let root = tmp.path();
    let target = root.join("src/auth.rs");
    fs::create_dir_all(target.parent().unwrap())?;
    let content = "pub fn verify_token(tok: &str) -> bool {\n    !tok.is_empty()\n}\n";
    fs::write(&target, content)?;

    let full_digest = compute_span_sha256(content, 1, 3).expect("valid span");
    let prefix_digest = &full_digest[..MIN_SHA256_PREFIX_LEN];

    let report_text = format!(
        "## Answer\n\
         Token validation checks non-empty input \
         [file:src/auth.rs:1-3 sha256:{prefix_digest} receipt:rcpt-read-42].\n\n\
         ## Evidence\n\
         Exact full digest confirmation [file:src/auth.rs:1-3 sha256:{full_digest}].\n\n\
         ## Artifacts\n\
         none\n\n\
         ## Confidence\n\
         high\n\n\
         ## Open questions\n\
         none\n"
    );

    let mut receipts = BTreeSet::new();
    receipts.insert("rcpt-read-42".to_owned());

    let report = verify_report_against_workspace(&report_text, root, &receipts, true)
        .expect("valid report passes verification");
    assert!(report.is_accepted());
    assert_eq!(report.verified_count, 2);
    assert_eq!(report.unverified_count, 0);
    assert!(report.failures.is_empty());
    assert_eq!(
        report.refs[0].actual_sha256.as_deref(),
        Some(full_digest.as_str())
    );

    // Verify additive journal row attaches evidence_refs cleanly.
    let finish = finish_row_with_evidence(
        SubagentFinishRow {
            handle: "sub_1".to_owned(),
            result: Some(report_text),
            report_path: Some("sub_1_report.md".to_owned()),
            error: None,
            requests: Some(2),
            report_ok: Some(true),
        },
        Some(&report),
    );
    assert_eq!(finish["verified_count"], 2);
    assert_eq!(finish["unverified_count"], 0);
    assert_eq!(finish["evidence_refs"].as_array().unwrap().len(), 2);

    Ok(())
}

#[test]
fn evidence_verifier_rejects_fabricated_stale_unbacked_and_escaping_claims() -> io::Result<()> {
    let tmp = tempdir()?;
    let root = tmp.path();
    let target = root.join("src/db.rs");
    fs::create_dir_all(target.parent().unwrap())?;
    let initial = "pub fn connect() -> bool {\n    true\n}\n";
    fs::write(&target, initial)?;

    let mut receipts = BTreeSet::new();
    receipts.insert("rcpt-1".to_owned());

    // 1. Report with no evidence anchors at all is rejected when required.
    let no_evidence = "## Answer\nI fixed everything, trust me.\n";
    let err_missing = verify_report_against_workspace(no_evidence, root, &receipts, true)
        .expect_err("missing evidence refused");
    assert_eq!(
        err_missing.failures,
        vec![EvidenceVerificationFailure::MissingEvidenceRefs]
    );

    // 2. Unbacked anchor (neither sha256 nor receipt).
    let unbacked = "## Answer\nLooked at [file:src/db.rs:1-2].\n";
    let err_unbacked = verify_report_against_workspace(unbacked, root, &receipts, true)
        .expect_err("unbacked anchor refused");
    assert!(matches!(
        err_unbacked.failures[0],
        EvidenceVerificationFailure::UnbackedRef { .. }
    ));

    // 3. Fabricated SHA-256 digest.
    let forged = "## Answer\nChecked [file:src/db.rs:1-2 sha256:deadbeefcafe receipt:rcpt-1].\n";
    let err_forged = verify_report_against_workspace(forged, root, &receipts, true)
        .expect_err("forged digest refused");
    assert!(matches!(
        err_forged.failures[0],
        EvidenceVerificationFailure::DigestMismatch { .. }
    ));

    // 4. Stale SHA-256 digest (file changed after child read it).
    let stale_digest = compute_span_sha256(initial, 1, 2).unwrap();
    fs::write(&target, "pub fn connect() -> bool {\n    false\n}\n")?;
    let stale_report = format!(
        "## Answer\nConnect returns true [file:src/db.rs:1-2 sha256:{}].\n",
        &stale_digest[..12]
    );
    let err_stale = verify_report_against_workspace(&stale_report, root, &receipts, true)
        .expect_err("stale digest refused");
    assert!(matches!(
        err_stale.failures[0],
        EvidenceVerificationFailure::DigestMismatch { .. }
    ));

    // 5. Unknown receipt ID even when SHA-256 matches current content.
    let current = "pub fn connect() -> bool {\n    false\n}\n";
    let current_digest = compute_span_sha256(current, 1, 2).unwrap();
    let bad_receipt = format!(
        "## Answer\nClaim [file:src/db.rs:1-2 sha256:{} receipt:rcpt-forged].\n",
        &current_digest[..10]
    );
    let err_rcpt = verify_report_against_workspace(&bad_receipt, root, &receipts, true)
        .expect_err("unknown receipt refused");
    assert!(matches!(
        err_rcpt.failures[0],
        EvidenceVerificationFailure::UnknownReceipt { .. }
    ));

    // 6. Out-of-bounds line span.
    let oob = format!(
        "## Answer\nClaim [file:src/db.rs:1-99 sha256:{}].\n",
        &current_digest[..10]
    );
    let err_oob = verify_report_against_workspace(&oob, root, &receipts, true)
        .expect_err("out-of-bounds span refused");
    assert!(matches!(
        err_oob.failures[0],
        EvidenceVerificationFailure::SpanOutOfBounds { total_lines: 3, .. }
    ));

    // 7. Workspace traversal attempt (`..`).
    let escape = format!(
        "## Answer\nClaim [file:../outside.rs:1 sha256:{}].\n",
        &current_digest[..10]
    );
    let err_escape = verify_report_against_workspace(&escape, root, &receipts, true)
        .expect_err("traversal path refused");
    assert!(matches!(
        err_escape.failures[0],
        EvidenceVerificationFailure::InvalidPath { .. }
    ));

    // 8. Pure injectable verify_evidence_refs rejects malformed short digest directly.
    let (refs, parse_errs) = parse_evidence_refs("[file:src/db.rs:1 sha256:abc]");
    assert!(refs.is_empty());
    assert!(matches!(
        parse_errs[0],
        EvidenceVerificationFailure::MalformedAnchor { .. }
    ));
    let err_empty = verify_evidence_refs(&refs, &receipts, true, |_| Ok(current.to_owned()))
        .expect_err("empty refs refused");
    assert_eq!(
        err_empty.failures,
        vec![EvidenceVerificationFailure::MissingEvidenceRefs]
    );

    Ok(())
}

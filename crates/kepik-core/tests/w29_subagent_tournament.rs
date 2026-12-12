//! w29 — DeepThink × Sub-Agent falsification tournaments, shared read
//! blackboard, monotonic watchdog and honest partial salvage.
//!
//! The subagent supervisor lives under `crates/kepik-core/src/engine/subagents/`
//! and is `pub(crate)` inside kepik-core, so — exactly like
//! `m8_subagents_invariants.rs` and `sa_vnext_core.rs` — this target compiles
//! the REAL source modules through a `#[path]` seam and exercises the shipped
//! code, never a copy of it.
//!
//! Invariants pinned here:
//! - a tournament admits at most 4 read-only competitors at depth <= 2, refuses
//!   duplicate handles / empty criteria / writer scouts, and never executes
//!   anything itself;
//! - adjudication is receipt-backed only: a verified `exit_code == 0` probe or
//!   a cryptographic span digest decides, a failed probe falsifies, and an
//!   unbacked, unanchored, or salvaged claim can never win — not even when a
//!   majority of siblings assert it;
//! - the verified winner deterministically cancels the remaining open siblings
//!   and every losing/falsified branch is appended to a `DEAD:` decision log a
//!   later turn can consult;
//! - sibling scouts share one `SharedReadBlackboard`: the duplicate read is an
//!   O(1) hit with truthful provenance, staleness is detected by file
//!   signature, and a mutation notification evicts the affected entries;
//! - watchdog windows consume monotonic instants only: a wall-clock rewind is
//!   clamped instead of forging progress or resetting a stall window;
//! - partial salvage reports what it lost and never promotes recovered scratch
//!   to verified success.

// Shim so the included `engine/subagents/mod.rs` resolves inside THIS test
// crate: `crate::memory::slate_legacy` (used by the supervisor) points at the
// real public kepik-core type. The blackboard is reached through the extern
// `kepik_core::memory::blackboard` path (see the seam adapter below), so this
// shim stays minimal and identical to the other `#[path]`-seam test crates.
mod memory {
    pub mod slate_legacy {
        pub use kepik_core::memory::slate_legacy::SubagentRuntimeEntry;
    }
}

#[path = "../src/engine/subagents/mod.rs"]
mod subagents;

use std::cell::Cell;
use std::fs;
use std::io;
use std::path::Path;

use tempfile::tempdir;

use kepik_core::memory::blackboard::{BlackboardKey, LookupOutcome, SharedReadBlackboard};
use kepik_types::subagents::SwarmBudget;

use subagents::permit::PermitKind;
use subagents::report::compute_span_sha256;
use subagents::salvage::{reply_is_salvaged_unverified, salvage_error_result, summarize_salvage};
use subagents::tournament::{
    claim_is_known_dead, Backing, CompetitorState, CriterionClaim, CriterionExpectation,
    DeadReason, FalsificationCriterion, FalsificationTournament, Hypothesis, ReadSource,
    ReceiptKind, RejectionReason, ScoutSubmission, SubmissionVerdict, TournamentError,
    VerifiedReceipt, VerifiedReceiptRegistry,
};
use subagents::watchdog::{
    poll_monotonic, run_kill_path, stall_error, MonotonicClock, ProgressEvent, WatchdogDecision,
    WatchdogRuntime, WatchdogState,
};
use subagents::{FinishLedger, Trace};

// ---------------------------------------------------------------------------
// Seam adapter
// ---------------------------------------------------------------------------
//
// The shared supervisor source is compiled INTO this test crate through the
// `#[path]` seam, so the `ReadBlackboard` trait it defines is a LOCAL copy
// here: the library's own adapter (in `memory/blackboard.rs`) implements the
// library's copy of the trait, not this one. The adapter below bridges the
// two and delegates to the real `SharedReadBlackboard` public API, so the
// tournament under test still shares the SHIPPED blackboard implementation
// (one type, one behaviour) — only the trait binding is local.
impl subagents::tournament::ReadBlackboard for SharedReadBlackboard {
    fn lookup(
        &self,
        workspace_root: &Path,
        rel_path: &str,
        offset: usize,
        limit: Option<usize>,
    ) -> subagents::tournament::BoardLookup {
        use subagents::tournament::{BoardEntry, BoardLookup};
        match self.get_file_read(workspace_root, rel_path, offset, limit) {
            LookupOutcome::Hit(entry) => BoardLookup::Hit(BoardEntry {
                content: entry.content,
                content_sha256: entry.content_sha256,
                provenance_receipt_id: entry.provenance_receipt_id,
                producer_handle: entry.producer_handle,
            }),
            LookupOutcome::Miss => BoardLookup::Miss,
            LookupOutcome::StaleEvicted => BoardLookup::Stale,
        }
    }

    fn store(
        &self,
        workspace_root: &Path,
        rel_path: &str,
        offset: usize,
        limit: Option<usize>,
        content: &str,
        provenance_receipt_id: Option<String>,
        producer_handle: &str,
    ) -> std::io::Result<String> {
        let digest = kepik_core::memory::blackboard::sha256_hex(content.as_bytes());
        self.insert_file_read(
            workspace_root,
            rel_path,
            offset,
            limit,
            content.to_owned(),
            provenance_receipt_id,
            producer_handle,
        )?;
        Ok(digest)
    }

    fn invalidate(&self, mutated_rel_path: &str) -> usize {
        self.invalidate_path(mutated_rel_path)
    }

    fn stats(&self) -> subagents::tournament::BoardStats {
        let stats = self.stats();
        subagents::tournament::BoardStats {
            entries: stats.entries,
            hits: stats.hits,
            stale_evictions: stats.stale_evictions,
            mutation_invalidations: stats.mutation_invalidations,
        }
    }
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// A one-criterion probe hypothesis: "the probe exits 0" is the criterion, so
/// a verified `exit_code == 0` receipt supports it and a verified non-zero
/// receipt falsifies it.
fn probe_hypothesis(claim: &str) -> Hypothesis {
    Hypothesis {
        claim: claim.to_owned(),
        criteria: vec![FalsificationCriterion {
            id: "probe".to_owned(),
            statement: "the pre-registered probe exits 0".to_owned(),
            expected: CriterionExpectation::ProbeExitZero,
        }],
    }
}

/// A one-criterion digest hypothesis backed by a `[file:… sha256:…]` anchor.
fn digest_hypothesis(claim: &str) -> Hypothesis {
    Hypothesis {
        claim: claim.to_owned(),
        criteria: vec![FalsificationCriterion {
            id: "span".to_owned(),
            statement: "the cited span digest matches the workspace bytes".to_owned(),
            expected: CriterionExpectation::SpanDigest,
        }],
    }
}

fn submission(handle: &str, report: &str, backing: Backing) -> ScoutSubmission {
    ScoutSubmission {
        handle: handle.to_owned(),
        report_text: report.to_owned(),
        claims: vec![("probe".to_owned(), CriterionClaim::Supported(backing))],
    }
}

fn digest_submission(handle: &str, report: &str, index: usize) -> ScoutSubmission {
    ScoutSubmission {
        handle: handle.to_owned(),
        report_text: report.to_owned(),
        claims: vec![(
            "span".to_owned(),
            CriterionClaim::Supported(Backing::Anchor { index }),
        )],
    }
}

/// A workspace-relative reader over `root` for digest adjudication.
fn reader(root: &Path) -> impl FnMut(&str) -> Result<String, String> + '_ {
    move |rel: &str| fs::read_to_string(root.join(rel)).map_err(|err| err.to_string())
}

fn registry_with(entries: &[(&str, ReceiptKind, i32)]) -> VerifiedReceiptRegistry {
    let mut registry = VerifiedReceiptRegistry::new();
    for (id, kind, exit_code) in entries {
        registry.record_verified(VerifiedReceipt {
            id: (*id).to_owned(),
            kind: *kind,
            exit_code: *exit_code,
            summary: format!("host-captured receipt {id}"),
        });
    }
    registry
}

// ---------------------------------------------------------------------------
// 1. Topology and budget caps
// ---------------------------------------------------------------------------

#[test]
fn tournament_enforces_depth_child_and_read_only_caps() {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();

    // Depth: the scouts of this tournament sit at depth 3 > 2 → refused.
    let err =
        FalsificationTournament::with_default_budget(3, root, SharedReadBlackboard::default())
            .expect_err("depth 3 refused");
    assert_eq!(
        err,
        TournamentError::DepthExceedsLimit {
            requested: 3,
            max: 2
        }
    );

    // Depth 2 is allowed by the hard ban; a budget narrower than the hard cap
    // (max_depth 1) narrows the refusal threshold, not the other way round.
    assert!(
        FalsificationTournament::with_default_budget(2, root, SharedReadBlackboard::default())
            .is_ok()
    );
    let narrow = SwarmBudget::new(1, 4, 10_000, 20).expect("valid narrow budget");
    let err = FalsificationTournament::open(narrow, 2, root, SharedReadBlackboard::default())
        .expect_err("depth 2 exceeds a max_depth 1 budget");
    assert_eq!(
        err,
        TournamentError::DepthExceedsLimit {
            requested: 2,
            max: 1
        }
    );
    assert_eq!(
        FalsificationTournament::with_default_budget(1, root, SharedReadBlackboard::default())
            .unwrap()
            .depth(),
        1
    );

    // Children: the 5th competitor is refused; a narrower budget refuses earlier.
    let mut tournament =
        FalsificationTournament::with_default_budget(1, root, SharedReadBlackboard::default())
            .expect("open");
    for index in 1..=4 {
        tournament
            .register(
                &format!("sub_{index}"),
                PermitKind::Reader,
                probe_hypothesis(&format!("hypothesis {index}")),
            )
            .expect("four readers fit");
    }
    assert_eq!(tournament.competitor_count(), 4);
    let err = tournament
        .register(
            "sub_5",
            PermitKind::Reader,
            probe_hypothesis("hypothesis 5"),
        )
        .expect_err("fifth competitor refused");
    assert_eq!(
        err,
        TournamentError::TooManyCompetitors {
            requested: 5,
            max: 4
        }
    );

    let mut narrow_pool = FalsificationTournament::open(
        SwarmBudget::new(2, 2, 10_000, 20).unwrap(),
        1,
        root,
        SharedReadBlackboard::default(),
    )
    .expect("open narrow");
    for index in 1..=2 {
        narrow_pool
            .register(
                &format!("sub_{index}"),
                PermitKind::Reader,
                probe_hypothesis(&format!("hypothesis {index}")),
            )
            .expect("two readers fit");
    }
    assert_eq!(
        narrow_pool
            .register("sub_3", PermitKind::Reader, probe_hypothesis("third"))
            .expect_err("budget caps at 2 children"),
        TournamentError::TooManyCompetitors {
            requested: 3,
            max: 2
        }
    );

    // Read-only scouts only: a writer scout is refused outright.
    let mut strict =
        FalsificationTournament::with_default_budget(1, root, SharedReadBlackboard::default())
            .expect("open");
    assert_eq!(
        strict
            .register(
                "sub_1",
                PermitKind::Writer,
                probe_hypothesis("write something")
            )
            .expect_err("writer scout refused"),
        TournamentError::NotReadOnly {
            handle: "sub_1".to_owned()
        }
    );

    // Pre-registered criteria are mandatory and unique.
    assert_eq!(
        strict
            .register(
                "sub_1",
                PermitKind::Reader,
                Hypothesis {
                    claim: "unfalsifiable".to_owned(),
                    criteria: Vec::new(),
                },
            )
            .expect_err("no criterion refused"),
        TournamentError::InvalidHypothesis {
            handle: "sub_1".to_owned()
        }
    );
    let duplicated = Hypothesis {
        claim: "duplicate ids".to_owned(),
        criteria: vec![
            FalsificationCriterion {
                id: "probe".to_owned(),
                statement: "first".to_owned(),
                expected: CriterionExpectation::ProbeExitZero,
            },
            FalsificationCriterion {
                id: "probe".to_owned(),
                statement: "second".to_owned(),
                expected: CriterionExpectation::ProbeExitZero,
            },
        ],
    };
    assert!(matches!(
        strict
            .register("sub_1", PermitKind::Reader, duplicated)
            .expect_err("duplicate criterion id refused"),
        TournamentError::InvalidHypothesis { .. }
    ));

    strict
        .register(
            "sub_1",
            PermitKind::Reader,
            probe_hypothesis("cache is cold"),
        )
        .expect("registered");
    assert_eq!(
        strict
            .register("sub_1", PermitKind::Reader, probe_hypothesis("again"))
            .expect_err("duplicate handle refused"),
        TournamentError::DuplicateHandle {
            handle: "sub_1".to_owned()
        }
    );
}

// ---------------------------------------------------------------------------
// 2. Receipt-backed adjudication: winner, cancellation, DEAD: log
// ---------------------------------------------------------------------------

#[test]
fn verified_receipt_winner_cancels_siblings_and_records_dead_ends() {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();
    let mut tournament =
        FalsificationTournament::with_default_budget(1, root, SharedReadBlackboard::default())
            .expect("open");
    for (handle, claim) in [
        ("sub_1", "the read cache is cold on first read"),
        ("sub_2", "the read cache is warm on first read"),
        ("sub_3", "the read cache is absent"),
    ] {
        tournament
            .register(handle, PermitKind::Reader, probe_hypothesis(claim))
            .expect("reader registered");
    }

    let registry = registry_with(&[("rcpt-probe-7", ReceiptKind::Probe, 0)]);
    let mut read = reader(root);

    // First submission cites a receipt the host never verified: refused, and
    // the branch is terminal (a fabricator cannot win by resubmitting).
    let fabricated = submission(
        "sub_2",
        "## Answer\nwarm\n\n[file:src/cache.rs:1-2 receipt:rcpt-never-ran]\n",
        Backing::Receipt {
            id: "rcpt-never-ran".to_owned(),
        },
    );
    match tournament.submit(&fabricated, &registry, &mut read) {
        SubmissionVerdict::Rejected { handle, reason } => {
            assert_eq!(handle, "sub_2");
            assert_eq!(
                reason,
                RejectionReason::UnknownReceipt {
                    receipt_id: "rcpt-never-ran".to_owned()
                }
            );
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(
        tournament.competitor_state("sub_2"),
        Some(CompetitorState::Rejected)
    );

    // The honest scout anchors the receipt the host actually verified: wins.
    let winning = submission(
        "sub_1",
        "## Answer\ncold\n\n[file:src/cache.rs:1-2 receipt:rcpt-probe-7]\n",
        Backing::Receipt {
            id: "rcpt-probe-7".to_owned(),
        },
    );
    match tournament.submit(&winning, &registry, &mut read) {
        SubmissionVerdict::Winner {
            handle,
            cancelled,
            dead_lines,
        } => {
            assert_eq!(handle, "sub_1");
            // sub_2 was already terminal; only sub_3 was still open.
            assert_eq!(cancelled, vec!["sub_3".to_owned()]);
            assert_eq!(dead_lines.len(), 1);
            assert!(
                dead_lines[0].starts_with(
                    "DEAD: superseded scout=sub_3 hypothesis=\"the read cache is absent\""
                ),
                "unexpected dead line: {}",
                dead_lines[0]
            );
        }
        other => panic!("expected a winner, got {other:?}"),
    }
    assert_eq!(tournament.winner(), Some("sub_1"));
    assert_eq!(tournament.cancelled(), ["sub_3"]);
    assert_eq!(
        tournament.competitor_state("sub_1"),
        Some(CompetitorState::Winner)
    );
    assert_eq!(
        tournament.competitor_state("sub_3"),
        Some(CompetitorState::Superseded)
    );

    // The decision log carries both dead ends and is consultable by claim.
    let lines = tournament.dead_lines();
    assert_eq!(lines.len(), 2);
    assert!(lines
        .iter()
        .any(|line| line.starts_with("DEAD: rejected-unverified scout=sub_2")));
    assert!(lines
        .iter()
        .all(|line| line.starts_with("DEAD: ") && !line.contains('\n')));
    assert_eq!(
        tournament
            .dead_log()
            .iter()
            .filter(|record| record.reason == DeadReason::Superseded)
            .count(),
        1
    );
    assert!(claim_is_known_dead(
        &lines,
        "the read cache is warm on first read"
    ));
    assert!(claim_is_known_dead(&lines, "the read cache is absent"));
    assert!(!claim_is_known_dead(
        &lines,
        "the read cache is cold on first read"
    ));
    assert!(!claim_is_known_dead(&lines, "the read cache is"));

    // A decided branch cannot flip the outcome, and a cancelled scout stops
    // working: no read, no submission effect.
    let late = submission(
        "sub_3",
        "## Answer\nabsent\n\n[file:src/cache.rs:1-2 receipt:rcpt-probe-7]\n",
        Backing::Receipt {
            id: "rcpt-probe-7".to_owned(),
        },
    );
    assert!(matches!(
        tournament.submit(&late, &registry, &mut read),
        SubmissionVerdict::Rejected {
            reason: RejectionReason::AlreadyDecided,
            ..
        }
    ));
    assert_eq!(tournament.winner(), Some("sub_1"));
    let never_called = || -> io::Result<String> { panic!("a cancelled scout must not read") };
    assert_eq!(
        tournament
            .scout_read("sub_3", "src/cache.rs", 0, None, None, never_called)
            .expect_err("cancelled scout read refused"),
        TournamentError::ScoutNotOpen {
            handle: "sub_3".to_owned()
        }
    );
}

// ---------------------------------------------------------------------------
// 3. Receipt rules: kind, exit code, anchoring
// ---------------------------------------------------------------------------

#[test]
fn receipt_kind_exit_code_and_anchoring_rules_are_enforced() {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();
    let registry = registry_with(&[
        ("rcpt-pass", ReceiptKind::Probe, 0),
        ("rcpt-fail", ReceiptKind::Test, 1),
        ("rcpt-read", ReceiptKind::Read, 0),
    ]);
    let mut read = reader(root);

    // A read receipt can never back a criterion.
    let mut read_backed =
        FalsificationTournament::with_default_budget(1, root, SharedReadBlackboard::default())
            .expect("open");
    read_backed
        .register(
            "sub_1",
            PermitKind::Reader,
            probe_hypothesis("read proves it"),
        )
        .expect("registered");
    assert_eq!(
        read_backed.submit(
            &submission(
                "sub_1",
                "## Answer\nproof\n\n[file:src/lib.rs:1-1 receipt:rcpt-read]\n",
                Backing::Receipt {
                    id: "rcpt-read".to_owned()
                },
            ),
            &registry,
            &mut read,
        ),
        SubmissionVerdict::Rejected {
            handle: "sub_1".to_owned(),
            reason: RejectionReason::KindMismatch {
                detail: "receipt 'rcpt-read' is a read receipt and cannot back a criterion"
                    .to_owned()
            },
        }
    );

    // A failed probe cannot support a hypothesis…
    let mut non_zero =
        FalsificationTournament::with_default_budget(1, root, SharedReadBlackboard::default())
            .expect("open");
    non_zero
        .register(
            "sub_1",
            PermitKind::Reader,
            probe_hypothesis("the probe passes"),
        )
        .expect("registered");
    assert_eq!(
        non_zero.submit(
            &submission(
                "sub_1",
                "## Answer\npasses\n\n[file:src/lib.rs:1-1 receipt:rcpt-fail]\n",
                Backing::Receipt {
                    id: "rcpt-fail".to_owned()
                },
            ),
            &registry,
            &mut read,
        ),
        SubmissionVerdict::Rejected {
            handle: "sub_1".to_owned(),
            reason: RejectionReason::NonZeroExitCannotSupport {
                receipt_id: "rcpt-fail".to_owned()
            },
        }
    );
    assert_eq!(non_zero.winner(), None);

    // …and a passing probe cannot falsify one (an unbacked denial is not a result).
    let mut zero_exit =
        FalsificationTournament::with_default_budget(1, root, SharedReadBlackboard::default())
            .expect("open");
    zero_exit
        .register(
            "sub_1",
            PermitKind::Reader,
            probe_hypothesis("the probe fails"),
        )
        .expect("registered");
    let mut denial = submission(
        "sub_1",
        "## Answer\nfails\n\n[file:src/lib.rs:1-1 receipt:rcpt-pass]\n",
        Backing::Receipt {
            id: "rcpt-pass".to_owned(),
        },
    );
    denial.claims = vec![(
        "probe".to_owned(),
        CriterionClaim::Falsified(Backing::Receipt {
            id: "rcpt-pass".to_owned(),
        }),
    )];
    assert_eq!(
        zero_exit.submit(&denial, &registry, &mut read),
        SubmissionVerdict::Rejected {
            handle: "sub_1".to_owned(),
            reason: RejectionReason::ZeroExitCannotFalsify {
                receipt_id: "rcpt-pass".to_owned()
            },
        }
    );

    // Citing a verified receipt that the report never anchors is fabrication,
    // and a malformed anchor fails the whole report closed.
    let mut unanchored =
        FalsificationTournament::with_default_budget(1, root, SharedReadBlackboard::default())
            .expect("open");
    unanchored
        .register(
            "sub_1",
            PermitKind::Reader,
            probe_hypothesis("the probe passes"),
        )
        .expect("registered");
    assert_eq!(
        unanchored.submit(
            &submission(
                "sub_1",
                "## Answer\npasses, trust me\n",
                Backing::Receipt {
                    id: "rcpt-pass".to_owned()
                },
            ),
            &registry,
            &mut read,
        ),
        SubmissionVerdict::Rejected {
            handle: "sub_1".to_owned(),
            reason: RejectionReason::MissingAnchor {
                reference: "receipt:rcpt-pass".to_owned()
            },
        }
    );
    let mut malformed =
        FalsificationTournament::with_default_budget(1, root, SharedReadBlackboard::default())
            .expect("open");
    malformed
        .register(
            "sub_1",
            PermitKind::Reader,
            probe_hypothesis("the probe passes"),
        )
        .expect("registered");
    assert!(matches!(
        malformed.submit(
            &submission(
                "sub_1",
                "## Answer\npasses\n\n[file:src/lib.rs:0-1 receipt:rcpt-pass]\n",
                Backing::Receipt {
                    id: "rcpt-pass".to_owned()
                },
            ),
            &registry,
            &mut read,
        ),
        SubmissionVerdict::Rejected {
            reason: RejectionReason::MalformedAnchor { .. },
            ..
        }
    ));
}

// ---------------------------------------------------------------------------
// 4. A verified failed probe falsifies instead of winning
// ---------------------------------------------------------------------------

#[test]
fn verified_failed_probe_falsifies_a_branch_without_a_winner() {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();
    let mut tournament =
        FalsificationTournament::with_default_budget(1, root, SharedReadBlackboard::default())
            .expect("open");
    tournament
        .register(
            "sub_1",
            PermitKind::Reader,
            probe_hypothesis("the cache is warm"),
        )
        .expect("registered");
    tournament
        .register(
            "sub_2",
            PermitKind::Reader,
            probe_hypothesis("the cache is cold"),
        )
        .expect("registered");

    let registry = registry_with(&[("rcpt-fail", ReceiptKind::Probe, 3)]);
    let mut read = reader(root);
    let failing = ScoutSubmission {
        handle: "sub_1".to_owned(),
        report_text: "## Answer\nwarm\n\n[file:src/cache.rs:1-2 receipt:rcpt-fail]\n".to_owned(),
        claims: vec![(
            "probe".to_owned(),
            CriterionClaim::Falsified(Backing::Receipt {
                id: "rcpt-fail".to_owned(),
            }),
        )],
    };
    assert_eq!(
        tournament.submit(&failing, &registry, &mut read),
        SubmissionVerdict::Falsified {
            handle: "sub_1".to_owned(),
            criterion_id: "probe".to_owned(),
            receipt_id: "rcpt-fail".to_owned(),
        }
    );
    assert_eq!(tournament.winner(), None);
    assert_eq!(
        tournament.competitor_state("sub_1"),
        Some(CompetitorState::Falsified)
    );
    // The other branch is untouched: no winner has landed yet.
    assert_eq!(
        tournament.competitor_state("sub_2"),
        Some(CompetitorState::Open)
    );
    assert!(tournament.cancelled().is_empty());
    let lines = tournament.dead_lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(
        lines[0],
        "DEAD: falsified scout=sub_1 hypothesis=\"the cache is warm\" \
         detail=criterion=probe receipt=rcpt-fail"
    );
}

// ---------------------------------------------------------------------------
// 5. Popularity and fabricated evidence never decide a tournament
// ---------------------------------------------------------------------------

#[test]
fn majority_assertion_and_fabricated_digest_cannot_win() {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();
    let mut tournament =
        FalsificationTournament::with_default_budget(1, root, SharedReadBlackboard::default())
            .expect("open");

    // Three siblings assert the SAME claim with the same (verified) receipt id
    // but never anchor it in their reports. Popularity is not evidence.
    let registry = registry_with(&[("rcpt-pass", ReceiptKind::Probe, 0)]);
    let mut read = reader(root);
    for index in 1..=3 {
        tournament
            .register(
                &format!("sub_{index}"),
                PermitKind::Reader,
                probe_hypothesis("the loader is O(1)"),
            )
            .expect("registered");
        let unanimity = submission(
            &format!("sub_{index}"),
            &format!("## Answer\nsub_{index} says the loader is O(1)\n"),
            Backing::Receipt {
                id: "rcpt-pass".to_owned(),
            },
        );
        assert!(matches!(
            tournament.submit(&unanimity, &registry, &mut read),
            SubmissionVerdict::Rejected {
                reason: RejectionReason::MissingAnchor { .. },
                ..
            }
        ));
    }
    assert_eq!(tournament.winner(), None);

    // A fourth scout with a *cryptographic* anchor wins on its own.
    fs::write(root.join("loader.rs"), "fn load() { /* O(1) */ }\n").expect("write fixture");
    let content = fs::read_to_string(root.join("loader.rs")).expect("read fixture");
    let digest = compute_span_sha256(&content, 1, 1).expect("span digest");
    tournament
        .register(
            "sub_4",
            PermitKind::Reader,
            digest_hypothesis("the loader is O(1)"),
        )
        .expect("registered");
    let report = format!("## Answer\nO(1)\n\n[file:loader.rs:1-1 sha256:{digest}]\n");
    match tournament.submit(
        &digest_submission("sub_4", &report, 0),
        &registry,
        &mut read,
    ) {
        SubmissionVerdict::Winner { handle, .. } => assert_eq!(handle, "sub_4"),
        other => panic!("expected the digest-backed scout to win, got {other:?}"),
    }
    assert_eq!(tournament.winner(), Some("sub_4"));

    // A fabricated digest (a digest that does not match the bytes) is refused
    // even when everything else is well-formed.
    let mut fabricated =
        FalsificationTournament::with_default_budget(1, root, SharedReadBlackboard::default())
            .expect("open");
    fabricated
        .register(
            "sub_1",
            PermitKind::Reader,
            digest_hypothesis("the loader is O(1)"),
        )
        .expect("registered");
    let fake = "0".repeat(64);
    let fake_report = format!("## Answer\nO(1)\n\n[file:loader.rs:1-1 sha256:{fake}]\n");
    assert!(matches!(
        fabricated.submit(
            &digest_submission("sub_1", &fake_report, 0),
            &registry,
            &mut read
        ),
        SubmissionVerdict::Rejected {
            reason: RejectionReason::AnchorUnverified { .. },
            ..
        }
    ));
    assert_eq!(fabricated.winner(), None);
    assert_eq!(
        fabricated.competitor_state("sub_1"),
        Some(CompetitorState::Rejected)
    );

    // A digest anchor cannot falsify (a mismatch proves nothing).
    let mut digest_denial =
        FalsificationTournament::with_default_budget(1, root, SharedReadBlackboard::default())
            .expect("open");
    digest_denial
        .register(
            "sub_1",
            PermitKind::Reader,
            digest_hypothesis("the loader is O(1)"),
        )
        .expect("registered");
    let mut denial = digest_submission("sub_1", &report, 0);
    denial.claims = vec![(
        "span".to_owned(),
        CriterionClaim::Falsified(Backing::Anchor { index: 0 }),
    )];
    assert_eq!(
        digest_denial.submit(&denial, &registry, &mut read),
        SubmissionVerdict::Rejected {
            handle: "sub_1".to_owned(),
            reason: RejectionReason::DigestCannotFalsify,
        }
    );

    // A criterion/backing kind mismatch is refused too.
    let mut mismatched =
        FalsificationTournament::with_default_budget(1, root, SharedReadBlackboard::default())
            .expect("open");
    mismatched
        .register(
            "sub_1",
            PermitKind::Reader,
            digest_hypothesis("the loader is O(1)"),
        )
        .expect("registered");
    let receipt_for_digest = ScoutSubmission {
        handle: "sub_1".to_owned(),
        report_text: "## Answer\nO(1)\n\n[file:loader.rs:1-1 receipt:rcpt-pass]\n".to_owned(),
        claims: vec![(
            "span".to_owned(),
            CriterionClaim::Supported(Backing::Receipt {
                id: "rcpt-pass".to_owned(),
            }),
        )],
    };
    assert!(matches!(
        mismatched.submit(&receipt_for_digest, &registry, &mut read),
        SubmissionVerdict::Rejected {
            reason: RejectionReason::KindMismatch { .. },
            ..
        }
    ));
}

// ---------------------------------------------------------------------------
// 6. Salvaged partial work can never win a tournament
// ---------------------------------------------------------------------------

#[test]
fn salvaged_partial_work_cannot_win_a_tournament() {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();
    let mut tournament =
        FalsificationTournament::with_default_budget(1, root, SharedReadBlackboard::default())
            .expect("open");
    tournament
        .register(
            "sub_1",
            PermitKind::Reader,
            probe_hypothesis("the cache is cold"),
        )
        .expect("registered");

    // Simulated 422: the child's final reply is a transport error, and the
    // parent salvages the scratch it did produce.
    let scratch = "### `scratch/notes.md`\n\ncache miss observed on first read\n";
    let salvaged = salvage_error_result(
        "[error] stage=transport http status=422 unprocessable entity",
        scratch,
    )
    .expect("a 422 reply is error-shaped");
    assert!(salvaged.salvaged);
    assert!(salvaged.error.contains("http status=422"));
    assert!(reply_is_salvaged_unverified(&salvaged.reply));
    assert!(!reply_is_salvaged_unverified(
        "## Answer\nthe cache is cold\n"
    ));

    // Even a genuinely verified receipt id, correctly anchored inside the
    // salvaged text, does not make recovered scratch a deliverable.
    let registry = registry_with(&[("rcpt-pass", ReceiptKind::Probe, 0)]);
    let mut read = reader(root);
    let report = format!(
        "{}\n\n[file:scratch/notes.md:1-1 receipt:rcpt-pass]\n",
        salvaged.reply
    );
    assert_eq!(
        tournament.submit(
            &submission(
                "sub_1",
                &report,
                Backing::Receipt {
                    id: "rcpt-pass".to_owned()
                },
            ),
            &registry,
            &mut read,
        ),
        SubmissionVerdict::Rejected {
            handle: "sub_1".to_owned(),
            reason: RejectionReason::SalvagedWork,
        }
    );
    assert_eq!(tournament.winner(), None);
    assert_eq!(
        tournament.competitor_state("sub_1"),
        Some(CompetitorState::Rejected)
    );
    assert!(tournament
        .dead_lines()
        .iter()
        .any(|line| line.starts_with("DEAD: rejected-unverified scout=sub_1")));
}

// ---------------------------------------------------------------------------
// 7. Shared read blackboard across sibling scouts
// ---------------------------------------------------------------------------

#[test]
fn sibling_scouts_share_blackboard_hits_and_see_o1_invalidation(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let root = dir.path();
    fs::write(root.join("lib.rs"), "pub fn alpha() -> i32 { 1 }\n")?;

    let mut tournament =
        FalsificationTournament::with_default_budget(1, root, SharedReadBlackboard::default())?;
    tournament.register("sub_1", PermitKind::Reader, probe_hypothesis("alpha is 1"))?;
    tournament.register("sub_2", PermitKind::Reader, probe_hypothesis("alpha is 2"))?;

    let disk_reads = Cell::new(0u32);
    let read = || -> io::Result<String> {
        disk_reads.set(disk_reads.get() + 1);
        fs::read_to_string(root.join("lib.rs"))
    };

    let first = tournament.scout_read(
        "sub_1",
        "lib.rs",
        0,
        None,
        Some("rcpt-read-1".to_owned()),
        read,
    )?;
    assert_eq!(first.source, ReadSource::FreshRead);
    assert_eq!(first.content, "pub fn alpha() -> i32 { 1 }\n");
    assert_eq!(first.producer_handle, None);
    assert_eq!(disk_reads.get(), 1);

    // The sibling's identical read is an O(1) cache hit with truthful
    // provenance: no second disk read, and the producer is named.
    let second = tournament.scout_read("sub_2", "lib.rs", 0, None, None, read)?;
    assert_eq!(second.source, ReadSource::BlackboardHit);
    assert_eq!(second.content, first.content);
    assert_eq!(second.content_sha256, first.content_sha256);
    assert_eq!(second.producer_handle.as_deref(), Some("sub_1"));
    assert_eq!(second.provenance_receipt_id.as_deref(), Some("rcpt-read-1"));
    assert_eq!(disk_reads.get(), 1);
    assert_eq!(tournament.scout_cache_stats("sub_2"), Some((1, 0, 0)));

    // A different window is a different key: it does not alias the first read.
    let windowed = tournament.scout_read("sub_2", "lib.rs", 1, Some(1), None, read)?;
    assert_eq!(windowed.source, ReadSource::FreshRead);
    assert_eq!(disk_reads.get(), 2);

    // File signature change → O(1) stale detection, then one honest re-read.
    fs::write(
        root.join("lib.rs"),
        "pub fn alpha() -> i32 { 2 /* changed */ }\n",
    )?;
    let stale = tournament.scout_read("sub_1", "lib.rs", 0, None, None, read)?;
    assert_eq!(stale.source, ReadSource::BlackboardStale);
    assert_eq!(stale.content, "pub fn alpha() -> i32 { 2 /* changed */ }\n");
    assert_eq!(disk_reads.get(), 3);
    assert_eq!(tournament.blackboard().stats().stale_evictions, 1);
    assert_eq!(tournament.scout_cache_stats("sub_1"), Some((0, 1, 1)));

    // A mutation notification evicts the affected entry outright, so the next
    // sibling read cannot observe a pre-mutation snapshot.
    // Both cached windows of `lib.rs` are evicted, at any offset.
    assert_eq!(tournament.notify_mutation("lib.rs"), 2);
    assert_eq!(tournament.blackboard().stats().mutation_invalidations, 2);
    let after_mutation = tournament.scout_read("sub_2", "lib.rs", 0, None, None, read)?;
    assert_eq!(after_mutation.source, ReadSource::FreshRead);
    assert_eq!(disk_reads.get(), 4);

    // Search/codegraph entries live on the same shared board and invalidate on
    // the same mutation hook.
    let key = BlackboardKey::search_query("", "rg", "alpha", "--line-number").expect("search key");
    assert!(tournament.blackboard().insert(
        key.clone(),
        "lib.rs:1:alpha",
        None,
        Some("rcpt-search-1".to_owned()),
        "sub_1",
    ));
    assert!(matches!(
        tournament.blackboard().get_search(&key),
        LookupOutcome::Hit(_)
    ));
    assert_eq!(tournament.notify_mutation("lib.rs"), 2);
    assert_eq!(
        tournament.blackboard().get_search(&key),
        LookupOutcome::Miss
    );

    // Reading for an unregistered handle is refused before any I/O.
    let never_called = || -> io::Result<String> { panic!("unknown scout must not read") };
    assert_eq!(
        tournament
            .scout_read("sub_9", "lib.rs", 0, None, None, never_called)
            .expect_err("unknown scout refused"),
        TournamentError::UnknownScout {
            handle: "sub_9".to_owned()
        }
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// 8. Monotonic watchdog windows survive a wall-clock rewind
// ---------------------------------------------------------------------------

#[test]
fn watchdog_windows_are_immune_to_wall_clock_rewind() {
    let running = WatchdogRuntime {
        granted_at: Some(1_000.0),
        deadline_s: None,
        max_tokens: None,
    };

    // 200s of genuine monotonic idling.
    let mut state = WatchdogState::with_window(1_000.0, 240.0);
    let mut clock = MonotonicClock::new(1_000.0);
    assert_eq!(
        poll_monotonic(
            &mut state,
            &mut clock,
            ProgressEvent::IdleTick { at: 1_200.0 },
            &running,
            0
        ),
        WatchdogDecision::Polling
    );
    assert_eq!(clock.elapsed(1_000.0), 200.0);
    assert_eq!(clock.clamped_samples(), 0);

    // The wall clock steps BACK 150s (NTP correction / suspend rewind). The
    // sample is discarded: it can neither forge progress nor shrink the window.
    assert_eq!(
        poll_monotonic(
            &mut state,
            &mut clock,
            ProgressEvent::Progress { at: 1_050.0 },
            &running,
            0
        ),
        WatchdogDecision::Polling
    );
    assert_eq!(clock.clamped_samples(), 1);
    assert_eq!(clock.last(), 1_200.0, "the front stays monotonic");
    assert_eq!(
        state.last_progress, 1_000.0,
        "a rewound sample must not be mistaken for observable progress"
    );

    // 40 more genuine seconds cross the 240s window: a real stall is still
    // detected, because the clamp is backwards-only by design.
    assert_eq!(
        poll_monotonic(
            &mut state,
            &mut clock,
            ProgressEvent::IdleTick { at: 1_240.0 },
            &running,
            0
        ),
        WatchdogDecision::Stall { idle_for_s: 240.0 }
    );

    // Wall-clock deadlines consume clamped instants too: a rewound sample can
    // neither trip nor hide the acquisition-stamped deadline.
    let budgeted = WatchdogRuntime {
        granted_at: Some(1_000.0),
        deadline_s: Some(1_100.0),
        max_tokens: None,
    };
    let mut state = WatchdogState::with_window(1_000.0, 240.0);
    let mut clock = MonotonicClock::new(1_050.0);
    assert_eq!(
        poll_monotonic(
            &mut state,
            &mut clock,
            ProgressEvent::IdleTick { at: 900.0 },
            &budgeted,
            0
        ),
        WatchdogDecision::Polling,
        "a rewound instant must not be read as the deadline"
    );
    assert_eq!(
        poll_monotonic(
            &mut state,
            &mut clock,
            ProgressEvent::IdleTick { at: 1_100.0 },
            &budgeted,
            0
        ),
        WatchdogDecision::BudgetDeadline { timeout_s: 100.0 }
    );

    // NaN samples are clamped as well (a poisoned clock never resets a window).
    let mut clock = MonotonicClock::new(500.0);
    assert_eq!(clock.observe(f64::NAN), 500.0);
    assert_eq!(clock.clamped_samples(), 1);
    assert_eq!(clock.elapsed(400.0), 100.0);
}

// ---------------------------------------------------------------------------
// 9. Honest partial salvage under a stall
// ---------------------------------------------------------------------------

#[test]
fn partial_salvage_reports_what_it_lost_and_never_claims_success() {
    let entries = vec![
        ("scratch/a.md".to_owned(), Some("alpha ".repeat(10))),
        ("scratch/b.md".to_owned(), Some("beta ".repeat(200))),
        ("scratch/c.md".to_owned(), None),
        ("scratch/d.md".to_owned(), Some("delta".to_owned())),
    ];
    let summary = summarize_salvage(&entries, 100, 120);

    // The accounting mirrors the renderer's own artifact list exactly.
    let (text, artifacts) = subagents::salvage::salvage_text(&entries, 100, 120);
    assert_eq!(summary.artifacts, artifacts);
    assert_eq!(
        summary.artifacts,
        vec![
            "scratch/a.md".to_owned(),
            "scratch/b.md".to_owned(),
            "scratch/d.md".to_owned()
        ]
    );
    assert_eq!(summary.truncated, vec!["scratch/b.md".to_owned()]);
    assert_eq!(summary.budget_spent, vec!["scratch/d.md".to_owned()]);
    assert_eq!(summary.unreadable, vec!["scratch/c.md".to_owned()]);
    assert_eq!(summary.payload_chars, 120);
    assert!(summary.is_partial());
    assert!(text.contains("scratch/d.md"));

    let line = summary.evidence_line();
    assert_eq!(
        line,
        "salvage: 3 artifact(s) inlined, 1 truncated, 1 listed without text, \
         1 unreadable; 120 payload char(s) inlined (caps per_file=100 total=120)"
    );

    // A complete salvage is not reported as partial.
    let complete = summarize_salvage(
        &[("scratch/only.md".to_owned(), Some("all good\n".to_owned()))],
        100,
        120,
    );
    assert!(!complete.is_partial());
    assert_eq!(complete.payload_chars, "all good".chars().count());

    // The stall kill path journals the salvaged partial work with no invented
    // result, in the canonical salvage -> release -> finish order.
    let mut journal = Vec::new();
    let mut ledger = FinishLedger::new();
    let mut trace = Trace::default();
    let outcome = run_kill_path(
        &mut journal,
        &mut ledger,
        &mut trace,
        "sub_7",
        "probe the read cache",
        &stall_error(240.0),
        3,
        50,
        &line,
        || true,
        || {},
    );
    assert!(outcome.permit_held_during_salvage);
    assert_eq!(
        trace.0,
        vec![
            subagents::TraceStep::Salvage,
            subagents::TraceStep::Release,
            subagents::TraceStep::Finish
        ]
    );
    assert!(outcome
        .body
        .starts_with("# Subagent Report (sub_7) — SALVAGED AFTER TIMEOUT"));
    assert!(outcome.body.contains("stalled 240s with no progress"));
    assert!(outcome.body.contains(&line));
    assert_eq!(journal.len(), 1);
    assert!(
        journal[0].get("result").is_none(),
        "a salvaged stall kill never journals a result"
    );
    assert_eq!(journal[0]["error"], serde_json::json!(stall_error(240.0)));
}

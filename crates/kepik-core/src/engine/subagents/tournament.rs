//! w29 — DeepThink × Sub-Agent falsification tournaments.
//!
//! For `stakes: "high"` work the parent may deploy competing read-only
//! hypothesis scouts. This module is the PURE adjudicator: it registers the
//! competing hypotheses with PRE-REGISTERED falsification criteria, enforces
//! the [`SwarmBudget`] topology caps, and decides the winner strictly from
//! evidence the parent itself verified:
//!
//! - a verified test/probe receipt (recorded in [`VerifiedReceiptRegistry`] by
//!   the host, never by a scout) that exited `0` and whose report carries the
//!   matching `[file:… receipt:…]` anchor, or
//! - a cryptographic `[file:… sha256:…]` anchor whose span digest matches the
//!   workspace bytes through [`report::verify_evidence_refs`].
//!
//! Popularity, eloquence, or a majority of siblings asserting the same thing
//! never decides a tournament: an unbacked or fabricated claim is refused
//! deterministically, and a *failed* probe receipt falsifies its branch
//! instead of supporting it.
//!
//! Once a verified winner lands, every remaining open sibling is cancelled in
//! registration order and the losing/falsified branches are appended to a
//! `DEAD:` decision log, so later turns can refuse to re-explore a known dead
//! end ([`claim_is_known_dead`]).
//!
//! Sibling scouts share ONE read/search blackboard (any [`ReadBlackboard`]
//! implementation; the crate wires the real [`crate::memory::blackboard::SharedReadBlackboard`]
//! in): a duplicate read is an O(1) cache hit, and a mutation notification
//! evicts the affected entries so the next read cannot observe a stale
//! snapshot.
//!
//! The tournament is generic over its blackboard instead of naming the
//! concrete type, so the shared supervisor source compiles unchanged both
//! inside kepik-core and inside the `#[path]`-seam test crates that provide
//! only the `slate_legacy` shim. The adapter lives in
//! `crate::memory::blackboard` (one type, one implementation, no copy).
//!
//! The module spawns nothing, cancels nothing, and grants no capability: the
//! caller executes read-only scouts and applies [`FalsificationTournament::cancelled`].

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use kepik_types::subagents::{SwarmBudget, MAX_SWARM_CHILDREN, MAX_SWARM_DEPTH};

use super::permit::PermitKind;
use super::report::{self, EvidenceRef};
use super::salvage;

/// A read-only snapshot an [`ReadBlackboard`] returned for a scout read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BoardEntry {
    pub content: String,
    pub content_sha256: String,
    pub provenance_receipt_id: Option<String>,
    pub producer_handle: String,
}

/// A blackboard lookup result, lifted into tournament-owned types so this
/// module never imports the concrete blackboard types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BoardLookup {
    Hit(BoardEntry),
    Miss,
    Stale,
}

/// Blackboard telemetry the tournament reports to its caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BoardStats {
    pub entries: usize,
    pub hits: u64,
    pub stale_evictions: u64,
    pub mutation_invalidations: u64,
}

/// The read/share/invalidate surface a tournament needs from its blackboard.
///
/// The real [`crate::memory::blackboard::SharedReadBlackboard`] implements it
/// in `memory/blackboard.rs`; the tournament stays generic so the shared
/// supervisor source has no `crate::memory` dependency (the `#[path]`-seam
/// test crates shadow `crate::memory` with a `slate_legacy`-only shim).
pub(crate) trait ReadBlackboard: Clone {
    fn lookup(
        &self,
        workspace_root: &Path,
        rel_path: &str,
        offset: usize,
        limit: Option<usize>,
    ) -> BoardLookup;

    /// Cache one read and return the digest the board stored for it (the
    /// caller reports exactly the digest a later cache hit will return).
    #[allow(clippy::too_many_arguments)]
    fn store(
        &self,
        workspace_root: &Path,
        rel_path: &str,
        offset: usize,
        limit: Option<usize>,
        content: &str,
        provenance_receipt_id: Option<String>,
        producer_handle: &str,
    ) -> io::Result<String>;

    fn invalidate(&self, mutated_rel_path: &str) -> usize;

    fn stats(&self) -> BoardStats;
}

/// Hard ceiling on competing scouts in one tournament (`SwarmBudget`
/// `max_children`). The Judge ban list forbids wider fan-out.
pub(crate) const MAX_TOURNAMENT_COMPETITORS: usize = MAX_SWARM_CHILDREN as usize;
/// Hard ceiling on scout nesting depth (anti-recursion ban).
pub(crate) const MAX_TOURNAMENT_DEPTH: u8 = MAX_SWARM_DEPTH;
/// Prefix of every dead-end decision-log line.
pub(crate) const DEAD_END_PREFIX: &str = "DEAD: ";
/// Claims are normalized to this many characters in a `DEAD:` line so the
/// log stays one line per dead end.
pub(crate) const DEAD_CLAIM_CAP: usize = 160;

/// Kind of parent-verified receipt a scout may cite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReceiptKind {
    /// A test runner receipt (`exit_code` is the runner's).
    Test,
    /// A probe/one-shot verification receipt.
    Probe,
    /// A read receipt. It proves a read happened, NOT that a hypothesis
    /// holds, so it can never back a criterion.
    Read,
}

impl ReceiptKind {
    fn can_back_criterion(self) -> bool {
        matches!(self, Self::Test | Self::Probe)
    }
}

/// One receipt the HOST captured and verified. Only the host records these;
/// a scout citing an id absent from the registry is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VerifiedReceipt {
    pub id: String,
    pub kind: ReceiptKind,
    /// Process/runner exit code the host observed.
    pub exit_code: i32,
    pub summary: String,
}

/// The host's receipt registry for one turn. Empty by default: a tournament
/// with no verified receipts can only produce falsifications, never a winner.
#[derive(Debug, Clone, Default)]
pub(crate) struct VerifiedReceiptRegistry {
    entries: BTreeMap<String, VerifiedReceipt>,
}

impl VerifiedReceiptRegistry {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Record a receipt the host itself verified. Recording is idempotent per
    /// id (the first recorded receipt wins, so a later overwrite cannot
    /// launder a failed probe into a passing one).
    pub(crate) fn record_verified(&mut self, receipt: VerifiedReceipt) {
        self.entries.entry(receipt.id.clone()).or_insert(receipt);
    }

    pub(crate) fn get(&self, id: &str) -> Option<&VerifiedReceipt> {
        self.entries.get(id)
    }

    /// The id set [`report::verify_evidence_refs`] consumes.
    pub(crate) fn ids(&self) -> BTreeSet<String> {
        self.entries.keys().cloned().collect()
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// What a pre-registered criterion demands as proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CriterionExpectation {
    /// A verified test/probe receipt that exited `0`.
    ProbeExitZero,
    /// A workspace span digest matching a `[file:… sha256:…]` anchor.
    SpanDigest,
}

/// A falsification criterion fixed BEFORE the scouts run. A scout cannot add,
/// drop, or weaken one: the adjudicator requires exactly one claim per
/// criterion and refuses unknown or duplicate criterion ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FalsificationCriterion {
    pub id: String,
    pub statement: String,
    pub expected: CriterionExpectation,
}

/// A competing hypothesis plus its pre-registered criteria.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hypothesis {
    pub claim: String,
    pub criteria: Vec<FalsificationCriterion>,
}

/// The evidence a claim cites. Both variants must resolve to something the
/// report actually anchors; there is no "trust me" backing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Backing {
    /// A parent-verified receipt id, cited by a `[file:… receipt:<id>]` anchor
    /// in the same report.
    Receipt { id: String },
    /// Index into the report's parsed `[file:…]` anchors.
    Anchor { index: usize },
}

/// One scout claim about one criterion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CriterionClaim {
    /// The criterion held, backed by verified evidence.
    Supported(Backing),
    /// The criterion was FALSIFIED, backed by a verified non-zero-exit probe
    /// receipt (an unbacked denial is not a result).
    Falsified(Backing),
}

impl CriterionClaim {
    fn backing(&self) -> &Backing {
        match self {
            Self::Supported(backing) | Self::Falsified(backing) => backing,
        }
    }

    fn is_supported(&self) -> bool {
        matches!(self, Self::Supported(_))
    }
}

/// A scout's submission: its report text (the anchors live there) plus one
/// claim per pre-registered criterion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScoutSubmission {
    pub handle: String,
    pub report_text: String,
    pub claims: Vec<(String, CriterionClaim)>,
}

/// Why a submission was refused. Fabrication reasons (`is_fabrication`) are
/// terminal for the branch; protocol reasons may be corrected and resubmitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RejectionReason {
    UnknownScout,
    AlreadyDecided,
    SalvagedWork,
    EmptyReport,
    MalformedAnchor { raw: String },
    MissingCriterion { criterion_id: String },
    UnknownCriterion { criterion_id: String },
    DuplicateCriterion { criterion_id: String },
    UnknownReceipt { receipt_id: String },
    MissingAnchor { reference: String },
    AnchorUnverified { reference: String },
    KindMismatch { detail: String },
    NonZeroExitCannotSupport { receipt_id: String },
    ZeroExitCannotFalsify { receipt_id: String },
    DigestCannotFalsify,
}

impl RejectionReason {
    /// True when the submission asserts something its evidence does not
    /// support. A fabricating branch is cancelled for the whole tournament.
    fn is_fabrication(&self) -> bool {
        matches!(
            self,
            Self::SalvagedWork
                | Self::MalformedAnchor { .. }
                | Self::UnknownReceipt { .. }
                | Self::MissingAnchor { .. }
                | Self::AnchorUnverified { .. }
                | Self::KindMismatch { .. }
                | Self::NonZeroExitCannotSupport { .. }
                | Self::ZeroExitCannotFalsify { .. }
                | Self::DigestCannotFalsify
        )
    }

    fn code(&self) -> &'static str {
        match self {
            Self::UnknownScout => "unknown-scout",
            Self::AlreadyDecided => "already-decided",
            Self::SalvagedWork => "salvaged-work",
            Self::EmptyReport => "empty-report",
            Self::MalformedAnchor { .. } => "malformed-anchor",
            Self::MissingCriterion { .. } => "missing-criterion",
            Self::UnknownCriterion { .. } => "unknown-criterion",
            Self::DuplicateCriterion { .. } => "duplicate-criterion",
            Self::UnknownReceipt { .. } => "unknown-receipt",
            Self::MissingAnchor { .. } => "missing-anchor",
            Self::AnchorUnverified { .. } => "anchor-unverified",
            Self::KindMismatch { .. } => "kind-mismatch",
            Self::NonZeroExitCannotSupport { .. } => "nonzero-exit-cannot-support",
            Self::ZeroExitCannotFalsify { .. } => "zero-exit-cannot-falsify",
            Self::DigestCannotFalsify => "digest-cannot-falsify",
        }
    }
}

/// The adjudicator's deterministic verdict for one submission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SubmissionVerdict {
    /// A verified winner landed; these siblings were cancelled (registration
    /// order) and their `DEAD:` lines appended.
    Winner {
        handle: String,
        cancelled: Vec<String>,
        dead_lines: Vec<String>,
    },
    /// A verified failed probe falsified the hypothesis.
    Falsified {
        handle: String,
        criterion_id: String,
        receipt_id: String,
    },
    /// Refused; nothing about the tournament changed (except, for a
    /// fabrication, the branch's terminal state).
    Rejected {
        handle: String,
        reason: RejectionReason,
    },
}

/// Why a branch is a dead end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeadReason {
    /// A verified probe falsified the hypothesis.
    Falsified,
    /// A verified sibling won; this branch was cancelled.
    Superseded,
    /// The branch asserted evidence that did not verify.
    RejectedUnverified,
}

impl DeadReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Falsified => "falsified",
            Self::Superseded => "superseded",
            Self::RejectedUnverified => "rejected-unverified",
        }
    }
}

/// One dead-end decision-log record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeadEndRecord {
    pub handle: String,
    pub claim: String,
    pub reason: DeadReason,
    pub detail: String,
}

impl DeadEndRecord {
    /// The canonical one-line record a later turn can grep.
    pub(crate) fn line(&self) -> String {
        format!(
            "{DEAD_END_PREFIX}{reason} scout={scout} hypothesis=\"{claim}\" detail={detail}",
            reason = self.reason.as_str(),
            scout = sanitize(&self.handle),
            claim = sanitize(&self.claim),
            detail = sanitize(&self.detail),
        )
    }
}

/// True when `claim` already appears as a dead end in persisted `DEAD:` lines.
///
/// This is the "never re-explore a known dead end" gate: a later turn checks a
/// candidate hypothesis against the durable decision log before spending a
/// scout on it.
pub(crate) fn claim_is_known_dead(lines: &[String], claim: &str) -> bool {
    let needle = format!("hypothesis=\"{}\"", sanitize(claim));
    lines
        .iter()
        .any(|line| line.starts_with(DEAD_END_PREFIX) && line.contains(&needle))
}

/// Collapse whitespace, neutralize quotes, and cap at [`DEAD_CLAIM_CAP`] so a
/// record is exactly one log line.
fn sanitize(text: &str) -> String {
    let collapsed: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('"', "'");
    collapsed.chars().take(DEAD_CLAIM_CAP).collect()
}

/// Where a scout's read came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadSource {
    /// O(1) shared-blackboard hit; no disk read happened.
    BlackboardHit,
    /// The cached entry was stale (signature changed) and was re-read.
    BlackboardStale,
    /// No cached entry existed; the file was read once.
    FreshRead,
}

/// A scout read result, carrying its truthful provenance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScoutRead {
    pub content: String,
    pub content_sha256: String,
    pub source: ReadSource,
    /// The scout that populated the cache entry (hit case).
    pub producer_handle: Option<String>,
    /// Receipt id of the read that populated the entry (hit case).
    pub provenance_receipt_id: Option<String>,
}

/// Why a tournament operation was refused before any submission exists.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum TournamentError {
    #[error("tournament depth {requested} exceeds the swarm limit {max}")]
    DepthExceedsLimit { requested: u8, max: u8 },
    #[error("tournament already holds {max} competitors (requested {requested})")]
    TooManyCompetitors { requested: usize, max: usize },
    #[error("duplicate tournament handle '{handle}'")]
    DuplicateHandle { handle: String },
    #[error(
        "hypothesis for '{handle}' needs a non-empty claim, at least one criterion, \
         and no empty or duplicate criterion id"
    )]
    InvalidHypothesis { handle: String },
    #[error("scout '{handle}' is not a read-only (Reader) scout; tournaments are read-only")]
    NotReadOnly { handle: String },
    #[error("unknown tournament scout '{handle}'")]
    UnknownScout { handle: String },
    #[error("scout '{handle}' is no longer open; it cannot keep reading")]
    ScoutNotOpen { handle: String },
    #[error("scout '{handle}' read of '{path}' failed: {reason}")]
    ScoutReadFailed {
        handle: String,
        path: String,
        reason: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompetitorState {
    Open,
    Winner,
    Falsified,
    /// Cancelled because a verified sibling won.
    Superseded,
    /// Terminal: the branch asserted unverified evidence.
    Rejected,
}

#[derive(Debug)]
struct Competitor {
    handle: String,
    kind: PermitKind,
    hypothesis: Hypothesis,
    state: CompetitorState,
    board_hits: u64,
    board_stale: u64,
    board_misses: u64,
}

impl Competitor {
    fn is_open(&self) -> bool {
        self.state == CompetitorState::Open
    }
}

/// The bounded, receipt-adjudicated falsification tournament.
#[derive(Debug)]
pub(crate) struct FalsificationTournament<B: ReadBlackboard> {
    budget: SwarmBudget,
    depth: u8,
    workspace_root: PathBuf,
    board: B,
    competitors: Vec<Competitor>,
    dead: Vec<DeadEndRecord>,
    cancelled: Vec<String>,
    winner: Option<String>,
}

impl<B: ReadBlackboard> FalsificationTournament<B> {
    /// Open a tournament whose scouts sit at `depth` (parent depth + 1).
    pub(crate) fn open(
        budget: SwarmBudget,
        depth: u8,
        workspace_root: impl Into<PathBuf>,
        board: B,
    ) -> Result<Self, TournamentError> {
        let max = budget.max_depth().min(MAX_TOURNAMENT_DEPTH);
        if depth > max {
            return Err(TournamentError::DepthExceedsLimit {
                requested: depth,
                max,
            });
        }
        Ok(Self {
            budget,
            depth,
            workspace_root: workspace_root.into(),
            board,
            competitors: Vec::new(),
            dead: Vec::new(),
            cancelled: Vec::new(),
            winner: None,
        })
    }

    /// Open with the default swarm budget and the caller's blackboard.
    pub(crate) fn with_default_budget(
        depth: u8,
        workspace_root: impl Into<PathBuf>,
        board: B,
    ) -> Result<Self, TournamentError> {
        Self::open(SwarmBudget::default(), depth, workspace_root, board)
    }

    /// Register one competing hypothesis. Read-only scouts only, at most
    /// `min(budget.max_children, 4)` competitors, at most one handle each.
    pub(crate) fn register(
        &mut self,
        handle: &str,
        kind: PermitKind,
        hypothesis: Hypothesis,
    ) -> Result<(), TournamentError> {
        if kind != PermitKind::Reader {
            return Err(TournamentError::NotReadOnly {
                handle: handle.to_owned(),
            });
        }
        let cap = usize::from(self.budget.max_children()).min(MAX_TOURNAMENT_COMPETITORS);
        if self.competitors.len() >= cap {
            return Err(TournamentError::TooManyCompetitors {
                requested: self.competitors.len() + 1,
                max: cap,
            });
        }
        if self.competitors.iter().any(|c| c.handle == handle) {
            return Err(TournamentError::DuplicateHandle {
                handle: handle.to_owned(),
            });
        }
        if hypothesis.claim.trim().is_empty() || hypothesis.criteria.is_empty() {
            return Err(TournamentError::InvalidHypothesis {
                handle: handle.to_owned(),
            });
        }
        let mut seen = BTreeSet::new();
        for criterion in &hypothesis.criteria {
            if criterion.id.trim().is_empty() || !seen.insert(criterion.id.clone()) {
                return Err(TournamentError::InvalidHypothesis {
                    handle: handle.to_owned(),
                });
            }
        }
        self.competitors.push(Competitor {
            handle: handle.to_owned(),
            kind,
            hypothesis,
            state: CompetitorState::Open,
            board_hits: 0,
            board_stale: 0,
            board_misses: 0,
        });
        Ok(())
    }

    /// Read `rel_path` for `handle`, sharing the tournament blackboard.
    ///
    /// A sibling's earlier read is an O(1) hit (no `read_file` call); a stale
    /// signature is re-read; a miss reads once and caches under this scout's
    /// handle with its truthful provenance receipt.
    pub(crate) fn scout_read<F>(
        &mut self,
        handle: &str,
        rel_path: &str,
        offset: usize,
        limit: Option<usize>,
        provenance_receipt_id: Option<String>,
        read_file: F,
    ) -> Result<ScoutRead, TournamentError>
    where
        F: FnOnce() -> io::Result<String>,
    {
        let root = self.workspace_root.clone();
        let index = self
            .competitors
            .iter()
            .position(|c| c.handle == handle)
            .ok_or_else(|| TournamentError::UnknownScout {
                handle: handle.to_owned(),
            })?;
        if !self.competitors[index].is_open() {
            return Err(TournamentError::ScoutNotOpen {
                handle: handle.to_owned(),
            });
        }

        let mut stale = false;
        match self.board.lookup(&root, rel_path, offset, limit) {
            BoardLookup::Hit(entry) => {
                self.competitors[index].board_hits += 1;
                return Ok(ScoutRead {
                    content: entry.content,
                    content_sha256: entry.content_sha256,
                    source: ReadSource::BlackboardHit,
                    producer_handle: Some(entry.producer_handle),
                    provenance_receipt_id: entry.provenance_receipt_id,
                });
            }
            BoardLookup::Stale => {
                stale = true;
                self.competitors[index].board_stale += 1;
            }
            BoardLookup::Miss => {
                self.competitors[index].board_misses += 1;
            }
        }

        let content = read_file().map_err(|err| TournamentError::ScoutReadFailed {
            handle: handle.to_owned(),
            path: rel_path.to_owned(),
            reason: err.to_string(),
        })?;
        let provenance = provenance_receipt_id.clone();
        let content_sha256 = self
            .board
            .store(
                &root,
                rel_path,
                offset,
                limit,
                &content,
                provenance_receipt_id,
                handle,
            )
            .map_err(|err| TournamentError::ScoutReadFailed {
                handle: handle.to_owned(),
                path: rel_path.to_owned(),
                reason: err.to_string(),
            })?;
        Ok(ScoutRead {
            content,
            content_sha256,
            source: if stale {
                ReadSource::BlackboardStale
            } else {
                ReadSource::FreshRead
            },
            producer_handle: None,
            provenance_receipt_id: provenance,
        })
    }

    /// Notify the tournament that a file mutated (the mutation itself is the
    /// caller's, never a scout's). Every affected cache entry is evicted, so
    /// the next sibling read cannot observe the stale snapshot.
    pub(crate) fn notify_mutation(&self, mutated_rel_path: &str) -> usize {
        self.board.invalidate(mutated_rel_path)
    }

    /// Adjudicate one submission against the host's verified receipts.
    ///
    /// Deterministic: the first submission that verifies wins; later
    /// submissions from a decided branch are `AlreadyDecided`. The caller
    /// supplies the workspace reader used for digest verification.
    pub(crate) fn submit(
        &mut self,
        submission: &ScoutSubmission,
        registry: &VerifiedReceiptRegistry,
        read_file: &mut dyn FnMut(&str) -> Result<String, String>,
    ) -> SubmissionVerdict {
        let Some(index) = self
            .competitors
            .iter()
            .position(|c| c.handle == submission.handle)
        else {
            return SubmissionVerdict::Rejected {
                handle: submission.handle.clone(),
                reason: RejectionReason::UnknownScout,
            };
        };
        if !self.competitors[index].is_open() {
            return SubmissionVerdict::Rejected {
                handle: submission.handle.clone(),
                reason: RejectionReason::AlreadyDecided,
            };
        }
        if submission.report_text.trim().is_empty() {
            return self.reject(index, RejectionReason::EmptyReport);
        }
        // Salvaged scratch is recovery evidence, never a verified deliverable.
        if salvage::reply_is_salvaged_unverified(&submission.report_text) {
            return self.reject(index, RejectionReason::SalvagedWork);
        }
        let (anchors, parse_failures) = report::parse_evidence_refs(&submission.report_text);
        if let Some(failure) = parse_failures.first() {
            return self.reject(
                index,
                RejectionReason::MalformedAnchor {
                    raw: failure.to_string(),
                },
            );
        }
        // Exactly one claim per pre-registered criterion, no extras.
        let hypothesis = self.competitors[index].hypothesis.clone();
        for (criterion_id, _) in &submission.claims {
            if !hypothesis.criteria.iter().any(|c| &c.id == criterion_id) {
                return self.reject(
                    index,
                    RejectionReason::UnknownCriterion {
                        criterion_id: criterion_id.clone(),
                    },
                );
            }
        }
        for criterion in &hypothesis.criteria {
            let count = submission
                .claims
                .iter()
                .filter(|(id, _)| id == &criterion.id)
                .count();
            if count == 0 {
                return self.reject(
                    index,
                    RejectionReason::MissingCriterion {
                        criterion_id: criterion.id.clone(),
                    },
                );
            }
            if count > 1 {
                return self.reject(
                    index,
                    RejectionReason::DuplicateCriterion {
                        criterion_id: criterion.id.clone(),
                    },
                );
            }
        }

        let mut falsified: Option<(String, String)> = None;
        for criterion in &hypothesis.criteria {
            let claim = submission
                .claims
                .iter()
                .find(|(id, _)| id == &criterion.id)
                .map(|(_, claim)| claim)
                .expect("coverage checked above");
            match self.verify_claim(criterion, claim, &anchors, registry, read_file) {
                Ok(Outcome::Supported) => {}
                Ok(Outcome::Falsified { receipt_id }) => {
                    falsified = Some((criterion.id.clone(), receipt_id));
                    break;
                }
                Err(reason) => return self.reject(index, reason),
            }
        }

        if let Some((criterion_id, receipt_id)) = falsified {
            let handle = self.competitors[index].handle.clone();
            let claim = self.competitors[index].hypothesis.claim.clone();
            self.competitors[index].state = CompetitorState::Falsified;
            self.dead.push(DeadEndRecord {
                handle: handle.clone(),
                claim,
                reason: DeadReason::Falsified,
                detail: format!("criterion={criterion_id} receipt={receipt_id}"),
            });
            return SubmissionVerdict::Falsified {
                handle,
                criterion_id,
                receipt_id,
            };
        }

        // A fully verified, unfalsified submission wins — and cancels the rest.
        let handle = self.competitors[index].handle.clone();
        self.competitors[index].state = CompetitorState::Winner;
        self.winner = Some(handle.clone());
        let mut cancelled = Vec::new();
        let mut dead_lines = Vec::new();
        for (position, competitor) in self.competitors.iter_mut().enumerate() {
            if position == index || !competitor.is_open() {
                continue;
            }
            competitor.state = CompetitorState::Superseded;
            cancelled.push(competitor.handle.clone());
            let record = DeadEndRecord {
                handle: competitor.handle.clone(),
                claim: competitor.hypothesis.claim.clone(),
                reason: DeadReason::Superseded,
                detail: format!("verified winner {handle}"),
            };
            dead_lines.push(record.line());
            self.dead.push(record);
        }
        self.cancelled = cancelled.clone();
        SubmissionVerdict::Winner {
            handle,
            cancelled,
            dead_lines,
        }
    }

    /// Record a refusal; a fabrication is terminal for the branch.
    fn reject(&mut self, index: usize, reason: RejectionReason) -> SubmissionVerdict {
        let handle = self.competitors[index].handle.clone();
        if reason.is_fabrication() {
            let claim = self.competitors[index].hypothesis.claim.clone();
            self.competitors[index].state = CompetitorState::Rejected;
            self.dead.push(DeadEndRecord {
                handle: handle.clone(),
                claim,
                reason: DeadReason::RejectedUnverified,
                detail: reason.code().to_owned(),
            });
        }
        SubmissionVerdict::Rejected { handle, reason }
    }

    fn verify_claim(
        &self,
        criterion: &FalsificationCriterion,
        claim: &CriterionClaim,
        anchors: &[EvidenceRef],
        registry: &VerifiedReceiptRegistry,
        read_file: &mut dyn FnMut(&str) -> Result<String, String>,
    ) -> Result<Outcome, RejectionReason> {
        match claim.backing() {
            Backing::Receipt { id } => {
                if criterion.expected != CriterionExpectation::ProbeExitZero {
                    return Err(RejectionReason::KindMismatch {
                        detail: format!(
                            "criterion '{}' expects a span digest, not receipt '{id}'",
                            criterion.id
                        ),
                    });
                }
                let Some(receipt) = registry.get(id) else {
                    return Err(RejectionReason::UnknownReceipt {
                        receipt_id: id.clone(),
                    });
                };
                if !receipt.kind.can_back_criterion() {
                    return Err(RejectionReason::KindMismatch {
                        detail: format!(
                            "receipt '{id}' is a {} receipt and cannot back a criterion",
                            match receipt.kind {
                                ReceiptKind::Read => "read",
                                ReceiptKind::Test => "test",
                                ReceiptKind::Probe => "probe",
                            }
                        ),
                    });
                }
                // The report must itself anchor the receipt it cites.
                let Some(anchor) = anchors.iter().find(|a| a.receipt_id.as_deref() == Some(id))
                else {
                    return Err(RejectionReason::MissingAnchor {
                        reference: format!("receipt:{id}"),
                    });
                };
                if report::verify_evidence_refs(
                    std::slice::from_ref(anchor),
                    &registry.ids(),
                    false,
                    &mut *read_file,
                )
                .is_err()
                {
                    return Err(RejectionReason::AnchorUnverified {
                        reference: format!("receipt:{id}"),
                    });
                }
                match claim {
                    CriterionClaim::Supported(_) => {
                        if receipt.exit_code != 0 {
                            return Err(RejectionReason::NonZeroExitCannotSupport {
                                receipt_id: id.clone(),
                            });
                        }
                        Ok(Outcome::Supported)
                    }
                    CriterionClaim::Falsified(_) => {
                        if receipt.exit_code == 0 {
                            return Err(RejectionReason::ZeroExitCannotFalsify {
                                receipt_id: id.clone(),
                            });
                        }
                        Ok(Outcome::Falsified {
                            receipt_id: id.clone(),
                        })
                    }
                }
            }
            Backing::Anchor { index } => {
                if criterion.expected != CriterionExpectation::SpanDigest {
                    return Err(RejectionReason::KindMismatch {
                        detail: format!(
                            "criterion '{}' expects a verified receipt, not a span digest",
                            criterion.id
                        ),
                    });
                }
                if !claim.is_supported() {
                    return Err(RejectionReason::DigestCannotFalsify);
                }
                let Some(anchor) = anchors.get(*index) else {
                    return Err(RejectionReason::MissingAnchor {
                        reference: format!("anchor:{index}"),
                    });
                };
                if anchor.sha256.is_none() {
                    return Err(RejectionReason::MissingAnchor {
                        reference: format!("anchor:{index} has no sha256 digest"),
                    });
                }
                if report::verify_evidence_refs(
                    std::slice::from_ref(anchor),
                    &registry.ids(),
                    false,
                    &mut *read_file,
                )
                .is_err()
                {
                    return Err(RejectionReason::AnchorUnverified {
                        reference: format!(
                            "{}:{}-{}",
                            anchor.path, anchor.start_line, anchor.end_line
                        ),
                    });
                }
                Ok(Outcome::Supported)
            }
        }
    }

    pub(crate) fn winner(&self) -> Option<&str> {
        self.winner.as_deref()
    }

    /// Siblings cancelled by the verified winner, in registration order.
    pub(crate) fn cancelled(&self) -> &[String] {
        &self.cancelled
    }

    pub(crate) fn dead_log(&self) -> &[DeadEndRecord] {
        &self.dead
    }

    pub(crate) fn dead_lines(&self) -> Vec<String> {
        self.dead.iter().map(DeadEndRecord::line).collect()
    }

    pub(crate) fn competitor_state(&self, handle: &str) -> Option<CompetitorState> {
        self.competitors
            .iter()
            .find(|c| c.handle == handle)
            .map(|c| c.state)
    }

    /// `(hits, stale_evictions, misses)` observed by one scout.
    pub(crate) fn scout_cache_stats(&self, handle: &str) -> Option<(u64, u64, u64)> {
        self.competitors
            .iter()
            .find(|c| c.handle == handle)
            .map(|c| (c.board_hits, c.board_stale, c.board_misses))
    }

    pub(crate) fn blackboard(&self) -> &B {
        &self.board
    }

    pub(crate) fn board_stats(&self) -> BoardStats {
        self.board.stats()
    }

    pub(crate) fn depth(&self) -> u8 {
        self.depth
    }

    pub(crate) fn budget(&self) -> SwarmBudget {
        self.budget
    }

    pub(crate) fn competitor_count(&self) -> usize {
        self.competitors.len()
    }
}

enum Outcome {
    Supported,
    Falsified { receipt_id: String },
}

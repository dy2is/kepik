//! Pure DeepThink verification: a zero-history CRAF payload, a deterministic
//! MPIPP comparator, and disqualification rows understood by the CED-DAG fold.

use super::dag::{content_sha256, DagError, EpistemicDag, EpistemicNodeStatus};
use super::{AuditVerdict, EvidenceExcerpt, EvidenceQuote, FalsifierVerdict};
use serde::Serialize;
use serde_json::{json, Value};
use std::ops::Range;
use thiserror::Error;

/// Wire payload for one fresh audit. Its constructor has no input for messages,
/// rationale, or instructions, and it serializes only the claim and evidence.
/// Callers must supply source excerpts, not transcripts disguised as evidence,
/// and must not attach history or reuse a continuing provider conversation.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct ColdRoomPacket<'a> {
    claim: &'a str,
    evidence: &'a [EvidenceExcerpt],
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ColdRoomPacketError {
    #[error("cold-room claim is blank")]
    BlankClaim,
    #[error("cold-room evidence is missing")]
    NoEvidence,
    #[error("cold-room evidence excerpt {index} is blank")]
    BlankEvidence { index: usize },
    #[error("cold-room evidence excerpt {index} does not match its exact SHA-256 digest")]
    DigestMismatch { index: usize },
}

impl<'a> ColdRoomPacket<'a> {
    /// Check full lowercase SHA-256 digests over the exact UTF-8 source bytes.
    /// No trimming, newline conversion, or Unicode normalization is applied.
    pub fn new(
        claim: &'a str,
        evidence: &'a [EvidenceExcerpt],
    ) -> Result<Self, ColdRoomPacketError> {
        if claim.trim().is_empty() {
            return Err(ColdRoomPacketError::BlankClaim);
        }
        if evidence.is_empty() {
            return Err(ColdRoomPacketError::NoEvidence);
        }
        for (index, excerpt) in evidence.iter().enumerate() {
            if excerpt.text.trim().is_empty() {
                return Err(ColdRoomPacketError::BlankEvidence { index });
            }
            if excerpt.sha256 != content_sha256(&excerpt.text) {
                return Err(ColdRoomPacketError::DigestMismatch { index });
            }
        }
        Ok(Self { claim, evidence })
    }

    pub fn claim(&self) -> &'a str {
        self.claim
    }

    pub fn evidence(&self) -> &'a [EvidenceExcerpt] {
        self.evidence
    }

    /// A quote must be an exact, non-blank substring of the excerpt identified
    /// by the digest; a quote from another excerpt does not count.
    fn matched_digest(&self, quote: &EvidenceQuote) -> Option<&'a str> {
        if quote.verbatim.trim().is_empty() {
            return None;
        }
        self.evidence
            .iter()
            .find(|source| source.sha256 == quote.sha256 && source.text.contains(&quote.verbatim))
            .map(|source| source.sha256.as_str())
    }

    pub fn adjudicate(&self, audit: Result<AuditVerdict, String>) -> ColdRoomAssessment<'a> {
        let (quote, verdict, reason) = match audit {
            Ok(AuditVerdict::Supports(quote)) => (
                quote,
                FalsifierVerdict::Supported,
                "The auditor supported the claim and the quote matched.",
            ),
            Ok(AuditVerdict::Refutes(quote)) => (
                quote,
                FalsifierVerdict::Refuted,
                "The auditor refuted the claim and the quote matched.",
            ),
            Ok(AuditVerdict::Inconclusive) => {
                return self.unchecked("The audit was inconclusive.");
            }
            Err(_) => return self.unchecked("The audit caller failed."),
        };
        match self.matched_digest(&quote) {
            Some(digest) => ColdRoomAssessment {
                digest: Some(digest),
                ..self.assessment(verdict, reason)
            },
            None => self.assessment(
                FalsifierVerdict::DisputedQuoteMismatch,
                "The audit quote did not match the supplied evidence.",
            ),
        }
    }

    fn unchecked(&self, reason: &'static str) -> ColdRoomAssessment<'a> {
        self.assessment(FalsifierVerdict::Inconclusive, reason)
    }

    fn assessment(
        &self,
        verdict: FalsifierVerdict,
        reason: &'static str,
    ) -> ColdRoomAssessment<'a> {
        ColdRoomAssessment {
            claim: self.claim,
            verdict,
            digest: None,
            reason,
        }
    }
}

#[derive(Debug)]
pub struct ColdRoomAssessment<'a> {
    claim: &'a str,
    verdict: FalsifierVerdict,
    digest: Option<&'a str>,
    reason: &'static str,
}

impl<'a> ColdRoomAssessment<'a> {
    pub fn verdict(&self) -> FalsifierVerdict {
        self.verdict
    }

    pub fn digest(&self) -> Option<&'a str> {
        self.digest
    }

    pub fn quote_matched(&self) -> Option<bool> {
        match self.verdict {
            FalsifierVerdict::Refuted | FalsifierVerdict::Supported => Some(true),
            FalsifierVerdict::DisputedQuoteMismatch => Some(false),
            FalsifierVerdict::Sensitive | FalsifierVerdict::Inconclusive => None,
        }
    }

    pub fn reason(&self) -> &'static str {
        self.reason
    }

    pub fn disqualification(&self) -> Option<Disqualification<'a>> {
        (self.verdict == FalsifierVerdict::Refuted).then_some(Disqualification {
            claim: self.claim,
            verdict: FalsifierVerdict::Refuted,
            origin: "craf",
            reason: self.reason,
            evidence_digest: self.digest,
            metrics: None,
        })
    }
}

/// Strict lower bound for lexical invariance. Equality is invariant.
pub const MPIPP_SIMILARITY_THRESHOLD: f64 = 0.35;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetamorphicVerdict {
    /// No divergence detected by the lexical threshold. Not proof of invariance.
    Invariant,
    /// Lexical divergence, without corroboration sufficient to refute the claim.
    Sensitive,
    /// Lexical divergence and a corroborated contradiction of the tested claim.
    Falsified,
}

/// Provided by the trusted caller; a lexical comparison cannot infer meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeFinding {
    Unconfirmed,
    ContradictionConfirmed,
}

pub struct MetamorphicProbe;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetamorphicAssessment<'a> {
    claim: &'a str,
    distance: usize,
    max_len: usize,
    verdict: MetamorphicVerdict,
}

impl MetamorphicProbe {
    /// Produce E1 by replacing exactly the selected byte span in E0. The caller
    /// supplies the counterfactual fact; the rest of the premise is unchanged.
    /// Returns `None` for invalid UTF-8 boundaries, blank spans, or a no-op.
    pub fn flip_premise(e0: &str, span: Range<usize>, inverted_fact: &str) -> Option<String> {
        let original = e0.get(span.clone())?;
        if original.trim().is_empty()
            || inverted_fact.trim().is_empty()
            || original == inverted_fact
        {
            return None;
        }
        let mut e1 = e0.to_owned();
        e1.replace_range(span, inverted_fact);
        Some(e1)
    }

    /// Compare E0 and E1 (or their readouts) using unit-cost Levenshtein over
    /// Unicode scalar values. Time is O(n*m) for unequal inputs; callers should
    /// pass bounded spans/readouts. Blank inputs cannot corroborate refutation.
    pub fn compare<'a>(
        claim: &'a str,
        e0: &str,
        e1: &str,
        finding: ProbeFinding,
    ) -> MetamorphicAssessment<'a> {
        let n = e0.chars().count();
        let m = e1.chars().count();
        let max_len = n.max(m);
        let distance = if e0 == e1 {
            0
        } else if n < m {
            levenshtein(e1, e0, n)
        } else {
            levenshtein(e0, e1, m)
        };
        // Compare to 7/20 exactly, avoiding a rounding error at the boundary.
        let below_threshold = ((max_len - distance) as u128) * 20 < (max_len as u128) * 7;
        let verdict = if !below_threshold {
            MetamorphicVerdict::Invariant
        } else if finding == ProbeFinding::ContradictionConfirmed
            && !claim.trim().is_empty()
            && !e0.trim().is_empty()
            && !e1.trim().is_empty()
        {
            MetamorphicVerdict::Falsified
        } else {
            MetamorphicVerdict::Sensitive
        };
        MetamorphicAssessment {
            claim,
            distance,
            max_len,
            verdict,
        }
    }
}

impl<'a> MetamorphicAssessment<'a> {
    pub fn distance(self) -> usize {
        self.distance
    }

    /// `1 - distance / max(n, m)`; two empty strings have similarity 1.
    pub fn similarity(self) -> f64 {
        if self.max_len == 0 {
            1.0
        } else {
            (self.max_len - self.distance) as f64 / self.max_len as f64
        }
    }

    pub fn verdict(self) -> MetamorphicVerdict {
        self.verdict
    }

    pub fn disqualification(self) -> Option<Disqualification<'a>> {
        (self.verdict == MetamorphicVerdict::Falsified).then_some(Disqualification {
            claim: self.claim,
            verdict: FalsifierVerdict::Refuted,
            origin: "mpipp",
            reason:
                "The premise flip produced divergent readouts and a corroborated contradiction.",
            evidence_digest: None,
            metrics: None,
        })
    }

    /// Below-threshold divergence prevents promotion even when no
    /// contradiction was corroborated. Unlike refutation, this marks the root
    /// stale as well as its dependents.
    pub(super) fn fragility(self) -> Option<Disqualification<'a>> {
        (self.verdict == MetamorphicVerdict::Sensitive).then_some(Disqualification {
            claim: self.claim,
            verdict: FalsifierVerdict::Sensitive,
            origin: "mpipp",
            reason: "The premise flip diverged beyond the invariance threshold without a confirmed contradiction.",
            evidence_digest: None,
            metrics: None,
        })
    }
}

fn levenshtein(longer: &str, shorter: &str, shorter_len: usize) -> usize {
    if shorter_len == 0 {
        return longer.chars().count();
    }
    let shorter: Vec<char> = shorter.chars().collect();
    let mut row: Vec<usize> = (0..=shorter_len).collect();
    for (i, left) in longer.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, &right) in shorter.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (diagonal + usize::from(left != right))
                .min(above + 1)
                .min(row[j] + 1);
            diagonal = above;
        }
    }
    row[shorter_len]
}

/// A failed verification check; the same verdict and reason drive the direct
/// and replay paths.
#[derive(Debug)]
pub struct Disqualification<'a> {
    claim: &'a str,
    verdict: FalsifierVerdict,
    origin: &'static str,
    reason: &'static str,
    evidence_digest: Option<&'a str>,
    /// Probe metrics (e.g. MPIPP similarity) recorded with the probe row.
    metrics: Option<Value>,
}

impl Disqualification<'_> {
    fn dead_reason(&self) -> String {
        format!("DEAD: {}", self.reason)
    }

    /// Attach probe metrics to the published rows.
    pub(super) fn with_metrics(mut self, metrics: Value) -> Self {
        self.metrics = Some(metrics);
        self
    }

    /// Apply the verdict to a standalone CED-DAG, then return the same
    /// ledger rows the journal-first path emits. The affected IDs are in BFS
    /// order (root first). A target mismatch leaves the DAG unchanged.
    pub fn record(
        &self,
        dag: &mut EpistemicDag,
        target: &str,
        probe_id: &str,
    ) -> Result<RecordedDisqualification, DagError> {
        let node = dag
            .get(target)
            .ok_or_else(|| DagError::NodeNotFound(target.to_owned()))?;
        if node.content != self.claim {
            return Err(DagError::ClaimMismatch(target.to_owned()));
        }
        let status = if self.verdict == FalsifierVerdict::Sensitive {
            EpistemicNodeStatus::Stale
        } else {
            EpistemicNodeStatus::Refuted
        };
        let affected = dag.invalidate_node(target, status, self.dead_reason())?;
        Ok(RecordedDisqualification {
            affected,
            rows: self.journal_rows(target, probe_id),
        })
    }

    /// Existing journal kinds, in publication order. The journal-first caller
    /// binds `target` to the audited claim and appends the run/event envelope.
    pub(super) fn journal_rows(&self, target: &str, probe_id: &str) -> DisqualificationRows {
        let origin = self.origin;
        let dead = self.dead_reason();
        let verdict = self.verdict.as_str();
        let mut probe = json!({
            "probe_id": probe_id, "cid": target, "verdict": verdict, "accepted": false,
            "origin": origin,
        });
        if let Some(metrics) = &self.metrics {
            probe["metrics"] = metrics.clone();
        }
        [
            (
                "dt_falsifier",
                json!({
                    "falsifier_id": probe_id, "target_node": target, "cid": target,
                    "verdict": verdict, "reason": dead, "origin": origin,
                    "quote_matched": self.evidence_digest.map(|_| true),
                    "evidence_digests": self.evidence_digest.into_iter().collect::<Vec<_>>(),
                }),
            ),
            ("dt_probe", probe),
            (
                "dt_critique",
                json!({
                    "critique_id": probe_id, "cid": target, "note": dead, "kills_branch": true,
                    "origin": origin,
                }),
            ),
            (
                "dt_nullspace",
                json!({
                    "tag": "<nullspace>", "node_id": target, "branch": target, "reason": dead,
                }),
            ),
        ]
    }
}

pub type DisqualificationRows = [(&'static str, Value); 4];

#[derive(Debug)]
pub struct RecordedDisqualification {
    pub affected: Vec<String>,
    pub rows: DisqualificationRows,
}

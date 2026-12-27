//! Engine-owned `CheckReceipt` and freshness/completion evidence fold.
//!
//! Binds verification receipts to a [`ChangeSet`] digest (`change_set_sha256`),
//! reuses [`crate::memory::evidence::collected_a_test`] and
//! [`crate::memory::evidence::exit_status_is_authoritative`] (single source of
//! truth, no duplicated regexes), and folds into first-class honest
//! [`CompletionEvidenceVerdict`] states (`Verified`, `Unverified`, `Blocked`).

use crate::journal::JournalEvent;
use crate::memory::evidence::{
    collected_a_test, exit_status_is_authoritative, is_direct_test_command, is_test_cmd,
};
use crate::quality::change_set::ChangeSet;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Structured engine-owned check receipt bound to a [`ChangeSet`] digest.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CheckReceipt {
    pub check_id: String,
    pub command: String,
    pub exit_code: i32,
    pub collected_count: Option<u64>,
    pub change_set_sha256: String,
    pub authoritative_exit_status: bool,
    pub started_at: u64,
    pub finished_at: u64,
}

/// Error returned when a `quality_check` journal row cannot be parsed into a
/// valid [`CheckReceipt`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckReceiptError {
    WrongKind,
    MissingField,
    BadField,
}

impl CheckReceipt {
    /// Construct a [`CheckReceipt`] from an observed command execution, reusing
    /// the canonical zero-collection and authoritative-exit-status predicates.
    #[allow(clippy::too_many_arguments)]
    pub fn from_command_output(
        check_id: impl Into<String>,
        command: impl Into<String>,
        exit_code: i32,
        output: &str,
        parsed_collected_count: Option<u64>,
        change_set_sha256: impl Into<String>,
        started_at: u64,
        finished_at: u64,
    ) -> Self {
        let command = command.into();
        let authoritative_exit_status = exit_status_is_authoritative(&command);
        let is_test_command = is_test_cmd(&command) && is_direct_test_command(&command);
        let collected_count = if is_test_command && !collected_a_test(output) {
            Some(0)
        } else {
            parsed_collected_count
        };
        Self {
            check_id: check_id.into(),
            command,
            exit_code,
            collected_count,
            change_set_sha256: change_set_sha256.into(),
            authoritative_exit_status,
            started_at,
            finished_at,
        }
    }

    /// Parse a `quality_check` journal event into a [`CheckReceipt`].
    ///
    /// Recomputes `authoritative_exit_status` via
    /// [`exit_status_is_authoritative`] and enforces [`collected_a_test`] if
    /// an output field is recorded, so a malformed or spoofed row cannot pass.
    pub fn from_journal_event(event: &JournalEvent) -> Result<Self, CheckReceiptError> {
        if event.kind() != Some("quality_check") {
            return Err(CheckReceiptError::WrongKind);
        }
        let check_id = event
            .get("check_id")
            .or_else(|| event.get("id"))
            .or_else(|| event.get("check"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or(CheckReceiptError::MissingField)?
            .to_owned();
        let command = event
            .get("command")
            .or_else(|| event.get("cmd"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or(CheckReceiptError::MissingField)?
            .to_owned();
        let exit_code_raw = event
            .get("exit_code")
            .and_then(Value::as_i64)
            .ok_or(CheckReceiptError::MissingField)?;
        let exit_code = i32::try_from(exit_code_raw).map_err(|_| CheckReceiptError::BadField)?;
        let change_set_sha256 = event
            .get("change_set_sha256")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or(CheckReceiptError::MissingField)?
            .to_owned();
        let authoritative_flag = event
            .get("authoritative_exit_status")
            .and_then(Value::as_bool)
            .ok_or(CheckReceiptError::MissingField)?;
        let collected_count = match event.get("collected_count") {
            Some(Value::Null) | None => None,
            Some(value) => Some(value.as_u64().ok_or(CheckReceiptError::BadField)?),
        };
        let is_test_command = is_test_cmd(&command) && is_direct_test_command(&command);
        let collected_count = match event.get("output").and_then(Value::as_str) {
            Some(output) if is_test_command && !collected_a_test(output) => Some(0),
            _ => collected_count,
        };
        let started_at = event.get("started_at").and_then(Value::as_u64).unwrap_or(0);
        let finished_at = event
            .get("finished_at")
            .and_then(Value::as_u64)
            .unwrap_or(started_at);

        Ok(Self {
            check_id,
            command: command.clone(),
            exit_code,
            collected_count,
            change_set_sha256,
            authoritative_exit_status: authoritative_flag && exit_status_is_authoritative(&command),
            started_at,
            finished_at,
        })
    }

    /// Returns `true` ONLY when this receipt is bound to `change_set`, the
    /// `change_set` has no uncertain mutations, `exit_code == 0`,
    /// `authoritative_exit_status == true`, and `collected_count.unwrap_or(0) > 0`.
    pub fn is_fresh_for(&self, change_set: &ChangeSet) -> bool {
        !change_set.has_uncertain()
            && !self.check_id.trim().is_empty()
            && !self.command.trim().is_empty()
            && !self.change_set_sha256.is_empty()
            && self.change_set_sha256 == change_set.digest()
            && self.exit_code == 0
            && self.authoritative_exit_status
            && exit_status_is_authoritative(&self.command)
            && self.collected_count.unwrap_or(0) > 0
    }

    /// Explain every freshness/validity failure for this receipt against
    /// `change_set`. Empty when [`Self::is_fresh_for`] is `true`.
    pub fn freshness_failures_for(&self, change_set: &ChangeSet) -> Vec<String> {
        let mut reasons = Vec::new();
        if change_set.has_uncertain() {
            reasons.push("uncertain_change_set".to_owned());
        }
        if self.check_id.trim().is_empty()
            || self.command.trim().is_empty()
            || self.change_set_sha256.trim().is_empty()
        {
            reasons.push("incomplete_check_receipt".to_owned());
        }
        if self.change_set_sha256 != change_set.digest() {
            reasons.push(format!("stale_change_set_sha256:{}", self.check_id));
        }
        if self.exit_code != 0 {
            reasons.push(format!("nonzero_exit_code:{}", self.check_id));
        }
        if !self.authoritative_exit_status || !exit_status_is_authoritative(&self.command) {
            reasons.push(format!("non_authoritative_exit_status:{}", self.check_id));
        }
        match self.collected_count {
            None => reasons.push(format!("missing_collected_count:{}", self.check_id)),
            Some(0) => reasons.push(format!("zero_collected_tests:{}", self.check_id)),
            Some(_) => {}
        }
        reasons
    }
}

/// Honest, first-class completion evidence verdict folded from a [`ChangeSet`]
/// and engine-owned [`CheckReceipt`]s. Missing, stale, zero-collected,
/// non-authoritative, or uncertain evidence never folds to `Verified`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum CompletionEvidenceVerdict {
    Verified,
    Unverified { reasons: Vec<String> },
    Blocked { reasons: Vec<String> },
}

impl CompletionEvidenceVerdict {
    /// Whether completion evidence is cleanly verified for the current change set.
    pub fn is_verified(&self) -> bool {
        matches!(self, Self::Verified)
    }

    /// Whether completion evidence is blocked (for example by uncertain
    /// workspace mutations).
    pub fn is_blocked(&self) -> bool {
        matches!(self, Self::Blocked { .. })
    }

    /// Failure or block reasons when not `Verified`.
    pub fn reasons(&self) -> &[String] {
        match self {
            Self::Verified => &[],
            Self::Unverified { reasons } | Self::Blocked { reasons } => reasons,
        }
    }

    /// Deterministically evaluate completion evidence against `change_set` and
    /// `receipts`.
    pub fn evaluate(change_set: &ChangeSet, receipts: &[CheckReceipt]) -> Self {
        if change_set.has_uncertain() {
            let reasons = change_set
                .uncertain_paths
                .iter()
                .map(|path| format!("uncertain_mutation:{path}"))
                .collect();
            return Self::Blocked { reasons };
        }
        if receipts.is_empty() {
            return Self::Unverified {
                reasons: vec!["missing_check_receipt".to_owned()],
            };
        }

        let current_digest = change_set.digest();
        let current_receipts: Vec<&CheckReceipt> = receipts
            .iter()
            .filter(|receipt| receipt.change_set_sha256 == current_digest)
            .collect();

        if current_receipts.is_empty() {
            let mut reasons = Vec::new();
            for receipt in receipts {
                reasons.extend(receipt.freshness_failures_for(change_set));
            }
            if reasons.is_empty() {
                reasons.push("stale_change_set_sha256".to_owned());
            }
            return Self::Unverified { reasons };
        }

        // Group receipts on `current_digest` by check identity (`check_id` or
        // identical normalized command) so a later run supersedes an earlier
        // failed run of the same check on the same ChangeSet, while preserving
        // any distinct failing check.
        let mut latest_receipts: Vec<&CheckReceipt> = Vec::with_capacity(current_receipts.len());
        for receipt in current_receipts {
            let cmd = receipt.command.trim();
            latest_receipts.retain(|prior| {
                prior.check_id != receipt.check_id
                    && (cmd.is_empty() || prior.command.trim() != cmd)
            });
            latest_receipts.push(receipt);
        }

        let mut failures = Vec::new();
        let mut has_fresh = false;
        for receipt in latest_receipts {
            if receipt.is_fresh_for(change_set) {
                has_fresh = true;
            } else {
                failures.extend(receipt.freshness_failures_for(change_set));
            }
        }

        if has_fresh && failures.is_empty() {
            Self::Verified
        } else {
            if failures.is_empty() {
                failures.push("missing_fresh_check_receipt".to_owned());
            }
            Self::Unverified { reasons: failures }
        }
    }
}

/// Read-only journal fold of the workspace `ChangeSet`, parsed `CheckReceipt`s,
/// and resulting [`CompletionEvidenceVerdict`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SessionEvidenceFold {
    pub change_set: ChangeSet,
    pub check_receipts: Vec<CheckReceipt>,
    pub malformed_check_count: usize,
    pub completion_verdict: CompletionEvidenceVerdict,
}

/// Fold `ChangeSet`, `CheckReceipt`s, and [`CompletionEvidenceVerdict`] from
/// flat journal events in read-only mode.
pub fn fold_session_evidence(events: &[JournalEvent]) -> SessionEvidenceFold {
    fold_check_receipts(ChangeSet::from_journal_events(events), events)
}

/// Evaluate the eligible journal rows against a separately scoped workspace digest.
pub(super) fn fold_check_receipts(
    change_set: ChangeSet,
    events: &[JournalEvent],
) -> SessionEvidenceFold {
    let mut check_receipts = Vec::new();
    let mut malformed_check_count = 0_usize;

    for event in events {
        if event.kind() == Some("quality_check") {
            match CheckReceipt::from_journal_event(event) {
                Ok(receipt) => check_receipts.push(receipt),
                Err(_) => malformed_check_count += 1,
            }
        }
    }

    let mut completion_verdict = CompletionEvidenceVerdict::evaluate(&change_set, &check_receipts);
    if malformed_check_count > 0 && !completion_verdict.is_blocked() {
        let mut reasons = completion_verdict.reasons().to_vec();
        reasons.push(format!("malformed_check_receipt:{malformed_check_count}"));
        completion_verdict = CompletionEvidenceVerdict::Unverified { reasons };
    }

    SessionEvidenceFold {
        change_set,
        check_receipts,
        malformed_check_count,
        completion_verdict,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quality::change_set::{MutationKind, MutationReceipt};
    use serde_json::json;

    fn sample_change_set() -> ChangeSet {
        ChangeSet::from_receipts(&[MutationReceipt::applied(
            "c1",
            "edit",
            "crates/kepik-core/src/lib.rs",
            MutationKind::Modify,
            "a".repeat(64),
        )])
    }

    fn fresh_receipt_for(cs: &ChangeSet) -> CheckReceipt {
        CheckReceipt::from_command_output(
            "check:cargo-test",
            "cargo test --workspace --locked",
            0,
            "running 12 tests\ntest result: ok. 12 passed; 0 failed",
            Some(12),
            cs.digest(),
            1_000,
            2_500,
        )
    }

    #[test]
    fn clean_change_set_with_fresh_authoritative_receipt_is_verified() {
        let cs = sample_change_set();
        let receipt = fresh_receipt_for(&cs);
        assert!(receipt.is_fresh_for(&cs));
        assert!(receipt.freshness_failures_for(&cs).is_empty());
        assert_eq!(
            CompletionEvidenceVerdict::evaluate(&cs, &[receipt]),
            CompletionEvidenceVerdict::Verified
        );
    }

    #[test]
    fn subsequent_edit_invalidates_older_check_receipt() {
        let cs_v1 = sample_change_set();
        let receipt_v1 = fresh_receipt_for(&cs_v1);
        assert!(receipt_v1.is_fresh_for(&cs_v1));

        let cs_v2 = ChangeSet::from_receipts(&[
            MutationReceipt::applied(
                "c1",
                "edit",
                "crates/kepik-core/src/lib.rs",
                MutationKind::Modify,
                "a".repeat(64),
            ),
            MutationReceipt::applied(
                "c2",
                "edit",
                "crates/kepik-core/src/lib.rs",
                MutationKind::Modify,
                "b".repeat(64),
            ),
        ]);
        assert_ne!(cs_v1.digest(), cs_v2.digest());
        assert!(!receipt_v1.is_fresh_for(&cs_v2));

        let verdict = CompletionEvidenceVerdict::evaluate(&cs_v2, &[receipt_v1]);
        assert!(!verdict.is_verified());
        assert!(matches!(
            verdict,
            CompletionEvidenceVerdict::Unverified { .. }
        ));
        assert!(verdict
            .reasons()
            .iter()
            .any(|reason| reason.starts_with("stale_change_set_sha256")));
    }

    #[test]
    fn uncertain_mutation_blocks_even_with_green_check_receipt() {
        let cs = ChangeSet::from_receipts(&[
            MutationReceipt::applied(
                "c1",
                "edit",
                "crates/kepik-core/src/lib.rs",
                MutationKind::Modify,
                "a".repeat(64),
            ),
            MutationReceipt::uncertain("c2", "write", Some("src/uncertain.rs".to_owned())),
        ]);
        let receipt = CheckReceipt {
            check_id: "check:cargo-test".into(),
            command: "cargo test".into(),
            exit_code: 0,
            collected_count: Some(12),
            change_set_sha256: cs.digest().to_owned(),
            authoritative_exit_status: true,
            started_at: 100,
            finished_at: 200,
        };
        assert!(!receipt.is_fresh_for(&cs));

        let verdict = CompletionEvidenceVerdict::evaluate(&cs, &[receipt]);
        assert!(verdict.is_blocked());
        assert!(!verdict.is_verified());
        assert_eq!(
            verdict,
            CompletionEvidenceVerdict::Blocked {
                reasons: vec!["uncertain_mutation:src/uncertain.rs".to_owned()],
            }
        );
    }

    #[test]
    fn zero_or_missing_collected_count_is_unverified() {
        let cs = sample_change_set();

        let zero_explicit = CheckReceipt {
            collected_count: Some(0),
            ..fresh_receipt_for(&cs)
        };
        assert!(!zero_explicit.is_fresh_for(&cs));
        assert_eq!(
            CompletionEvidenceVerdict::evaluate(&cs, &[zero_explicit]),
            CompletionEvidenceVerdict::Unverified {
                reasons: vec!["zero_collected_tests:check:cargo-test".to_owned()],
            }
        );

        let missing_count = CheckReceipt {
            collected_count: None,
            ..fresh_receipt_for(&cs)
        };
        assert!(!missing_count.is_fresh_for(&cs));
        assert_eq!(
            CompletionEvidenceVerdict::evaluate(&cs, &[missing_count]),
            CompletionEvidenceVerdict::Unverified {
                reasons: vec!["missing_collected_count:check:cargo-test".to_owned()],
            }
        );

        // Zero-collection runner output overrides parsed count via shared evidence predicate.
        let zero_from_output = CheckReceipt::from_command_output(
            "check:filtered",
            "cargo test nonexistent_filter",
            0,
            "running 0 tests\ntest result: ok. 0 passed; 0 failed",
            Some(1),
            cs.digest(),
            10,
            20,
        );
        assert_eq!(zero_from_output.collected_count, Some(0));
        assert!(!zero_from_output.is_fresh_for(&cs));
    }

    #[test]
    fn non_authoritative_exit_status_or_piped_command_is_unverified() {
        let cs = sample_change_set();

        let non_auth_flag = CheckReceipt {
            authoritative_exit_status: false,
            ..fresh_receipt_for(&cs)
        };
        assert!(!non_auth_flag.is_fresh_for(&cs));
        assert_eq!(
            CompletionEvidenceVerdict::evaluate(&cs, &[non_auth_flag]),
            CompletionEvidenceVerdict::Unverified {
                reasons: vec!["non_authoritative_exit_status:check:cargo-test".to_owned()],
            }
        );

        // Even if a caller forces authoritative_exit_status = true, piped command is rejected.
        let piped = CheckReceipt {
            command: "cargo test | tail -n 5".into(),
            authoritative_exit_status: true,
            ..fresh_receipt_for(&cs)
        };
        assert!(!piped.is_fresh_for(&cs));
        assert!(matches!(
            CompletionEvidenceVerdict::evaluate(&cs, &[piped]),
            CompletionEvidenceVerdict::Unverified { .. }
        ));
    }

    #[test]
    fn missing_receipts_never_fold_to_verified() {
        let cs = sample_change_set();
        assert_eq!(
            CompletionEvidenceVerdict::evaluate(&cs, &[]),
            CompletionEvidenceVerdict::Unverified {
                reasons: vec!["missing_check_receipt".to_owned()],
            }
        );
        assert_eq!(
            CompletionEvidenceVerdict::evaluate(&ChangeSet::empty(), &[]),
            CompletionEvidenceVerdict::Unverified {
                reasons: vec!["missing_check_receipt".to_owned()],
            }
        );
    }

    #[test]
    fn fold_session_evidence_over_real_journal_rows() {
        let mut events = vec![
            JournalEvent {
                fields: json!({
                    "kind": "action",
                    "n": 1,
                    "ts": 1.0,
                    "call_id": "c1",
                    "tool": "write",
                    "arguments": {"path": "src/lib.rs", "content": "pub fn ok() {}"},
                    "executed": false,
                })
                .as_object()
                .unwrap()
                .clone(),
            },
            JournalEvent {
                fields: json!({
                    "kind": "tool_result",
                    "n": 2,
                    "ts": 2.0,
                    "call_id": "c1",
                    "tool": "write",
                    "status": "succeeded",
                    "executed": true,
                    "action_id": "ev:1",
                })
                .as_object()
                .unwrap()
                .clone(),
            },
        ];
        let digest = ChangeSet::from_journal_events(&events).digest().to_owned();
        events.push(JournalEvent {
            fields: json!({
                "kind": "quality_check",
                "n": 3,
                "ts": 3.0,
                "check_id": "check:unit",
                "command": "cargo test --workspace --locked",
                "exit_code": 0,
                "collected_count": 4,
                "change_set_sha256": digest,
                "authoritative_exit_status": true,
                "started_at": 100,
                "finished_at": 200,
            })
            .as_object()
            .unwrap()
            .clone(),
        });

        let fold = fold_session_evidence(&events);
        assert_eq!(fold.completion_verdict, CompletionEvidenceVerdict::Verified);
        assert_eq!(fold.check_receipts.len(), 1);
        assert_eq!(fold.malformed_check_count, 0);
    }

    #[test]
    fn later_passing_check_clears_earlier_failure_on_same_change_set() {
        let cs = sample_change_set();
        let failed_unit = CheckReceipt::from_command_output(
            "call_1_0",
            "cargo test --workspace",
            1,
            "test result: FAILED. 0 passed; 1 failed",
            Some(1),
            cs.digest(),
            100,
            200,
        );
        let passed_unit = CheckReceipt::from_command_output(
            "call_2_0",
            "cargo test --workspace",
            0,
            "running 3 tests\ntest result: ok. 3 passed; 0 failed",
            Some(3),
            cs.digest(),
            300,
            400,
        );
        assert_eq!(
            CompletionEvidenceVerdict::evaluate(&cs, &[failed_unit.clone(), passed_unit.clone()]),
            CompletionEvidenceVerdict::Verified
        );

        // Same check_id re-run also clears earlier failure.
        let failed_named = CheckReceipt {
            check_id: "check:unit".into(),
            ..failed_unit
        };
        let passed_named = CheckReceipt {
            check_id: "check:unit".into(),
            ..passed_unit.clone()
        };
        assert_eq!(
            CompletionEvidenceVerdict::evaluate(&cs, &[failed_named, passed_named]),
            CompletionEvidenceVerdict::Verified
        );

        // Distinct check B whose latest run still failed keeps verdict Unverified.
        let failed_clippy = CheckReceipt::from_command_output(
            "call_3_0",
            "cargo clippy --all-targets",
            101,
            "error: unused variable",
            Some(1),
            cs.digest(),
            500,
            600,
        );
        let mixed = CompletionEvidenceVerdict::evaluate(&cs, &[passed_unit, failed_clippy]);
        assert!(!mixed.is_verified());
        assert_eq!(mixed.reasons(), &["nonzero_exit_code:call_3_0".to_owned()]);
    }

    #[test]
    fn non_test_verification_command_with_zero_passing_output_stays_verified() {
        let cs = sample_change_set();
        for (id, cmd, output) in [
            (
                "build",
                "cargo build --workspace",
                "Compiling kepik-core v0.1.0\n0 passing warnings\nFinished `dev` profile",
            ),
            (
                "clippy",
                "cargo clippy --all-targets",
                "no tests run during clippy\nFinished `dev` profile",
            ),
            (
                "rustc",
                "rustc --crate-type lib src/lib.rs",
                "note: 0 passing items skipped",
            ),
        ] {
            let receipt =
                CheckReceipt::from_command_output(id, cmd, 0, output, Some(1), cs.digest(), 10, 20);
            assert_eq!(receipt.collected_count, Some(1), "{cmd}");
            assert!(receipt.is_fresh_for(&cs), "{cmd}");
            assert_eq!(
                CompletionEvidenceVerdict::evaluate(&cs, &[receipt]),
                CompletionEvidenceVerdict::Verified
            );
        }
    }
}

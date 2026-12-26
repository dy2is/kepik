//! Engine-owned quality check execution through the existing bounded sandbox.

use crate::cancellation::TurnCancellation;
use crate::memory::evidence::{collected_a_test, verification_receipt};
use crate::quality::{ChangeSet, CheckReceipt, CompletionEvidenceVerdict};
use crate::tools::{NetworkMode, ProcessSupervisor, SandboxConfig};
use regex::Regex;
use std::io;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Result of one engine-owned check attempt.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CheckRunResult {
    pub receipt: Option<CheckReceipt>,
    pub verdict: CompletionEvidenceVerdict,
}

/// Runs one verification command through the product's bounded exec path.
pub struct CheckRunner {
    supervisor: ProcessSupervisor,
}

impl CheckRunner {
    pub fn new(
        workspace: impl AsRef<Path>,
        kepik_home: impl AsRef<Path>,
        bwrap: Option<std::path::PathBuf>,
    ) -> io::Result<Self> {
        let sandbox = match bwrap {
            Some(path) => SandboxConfig::with_bwrap(
                workspace,
                kepik_home.as_ref(),
                Some(path),
                NetworkMode::Isolated,
            )?,
            None => SandboxConfig::detect(workspace, kepik_home.as_ref(), NetworkMode::Isolated)?,
        };
        let supervisor = ProcessSupervisor::new(sandbox, kepik_home.as_ref().join("checks"))?;
        Ok(Self { supervisor })
    }

    pub async fn run(
        &self,
        check_id: impl Into<String>,
        command: impl Into<String>,
        timeout: Option<Duration>,
        cancellation: &TurnCancellation,
        change_set: &ChangeSet,
    ) -> CheckRunResult {
        if change_set.has_uncertain() {
            return CheckRunResult {
                receipt: None,
                verdict: CompletionEvidenceVerdict::Blocked {
                    reasons: vec!["uncertain_change_set".to_owned()],
                },
            };
        }

        let check_id = check_id.into();
        let command = command.into();
        let digest = change_set.digest().to_owned();
        let started_at = unix_millis();
        let run = match self
            .supervisor
            .run_shell(&command, timeout, NetworkMode::Isolated, cancellation)
            .await
        {
            Ok(run) => run,
            Err(error) => {
                return CheckRunResult {
                    receipt: None,
                    verdict: CompletionEvidenceVerdict::Blocked {
                        reasons: vec![format!("check_execution_failed:{error}")],
                    },
                };
            }
        };
        let finished_at = unix_millis();
        let output = format!("{}\n{}", run.stdout, run.stderr);
        let collected_count = observed_collected_count(&output);
        let receipt = CheckReceipt::from_command_output(
            check_id,
            command,
            run.outcome.exit_code.unwrap_or(-1),
            &output,
            collected_count,
            digest,
            started_at,
            finished_at,
        );

        let exceptional_reason = if run.output_truncated || run.excerpt_truncated {
            Some("check_output_truncated")
        } else if run.outcome.timed_out {
            Some("check_timed_out")
        } else if run.outcome.cancelled {
            Some("check_cancelled")
        } else {
            None
        };
        let verdict = match exceptional_reason {
            Some(reason) => CompletionEvidenceVerdict::Unverified {
                reasons: vec![reason.to_owned()],
            },
            None => CompletionEvidenceVerdict::evaluate(change_set, std::slice::from_ref(&receipt)),
        };
        CheckRunResult {
            receipt: Some(receipt),
            verdict,
        }
    }
}

pub(crate) fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

pub(crate) fn observed_collected_count(output: &str) -> Option<u64> {
    if !collected_a_test(output) {
        return Some(0);
    }
    let mut total = 0_u64;
    let mut observed = false;
    for line in output.lines().filter(|line| line.contains("test result:")) {
        let words: Vec<&str> = line.split_whitespace().collect();
        for label in ["passed;", "failed;", "ignored;", "measured;"] {
            if let Some(index) = words.iter().position(|word| *word == label) {
                if let Some(count) = index
                    .checked_sub(1)
                    .and_then(|previous| words.get(previous))
                    .and_then(|count| count.parse::<u64>().ok())
                {
                    total = total.saturating_add(count);
                    observed = true;
                }
            }
        }
    }
    if observed {
        return Some(total);
    }
    if !verification_receipt(output, None) {
        return None;
    }

    static CTEST_PASS_RX: OnceLock<Regex> = OnceLock::new();
    let ctest_rx = CTEST_PASS_RX.get_or_init(|| {
        Regex::new(r"(?i)\b100%\s+tests\s+passed,\s*0\s+tests?\s+failed\s+out\s+of\s+([1-9]\d*)\b")
            .expect("static ctest pass regex")
    });
    let mut ctest_total = 0_u64;
    let mut saw_ctest = false;
    for caps in ctest_rx.captures_iter(output) {
        if let Some(count) = caps.get(1).and_then(|m| m.as_str().parse::<u64>().ok()) {
            ctest_total = ctest_total.saturating_add(count);
            saw_ctest = true;
        }
    }
    if saw_ctest {
        return Some(ctest_total);
    }

    static RSPEC_PASS_RX: OnceLock<Regex> = OnceLock::new();
    let rspec_rx = RSPEC_PASS_RX.get_or_init(|| {
        Regex::new(r"(?i)\b(\d+)\s+examples?,\s*0\s+failures?\b").expect("static rspec pass regex")
    });
    let mut rspec_total = 0_u64;
    let mut saw_rspec = false;
    for caps in rspec_rx.captures_iter(output) {
        if let Some(count) = caps.get(1).and_then(|m| m.as_str().parse::<u64>().ok()) {
            rspec_total = rspec_total.saturating_add(count);
            saw_rspec = true;
        }
    }
    if saw_rspec {
        return Some(rspec_total);
    }

    let words: Vec<&str> = output.split_whitespace().collect();
    let mut passed_total = 0_u64;
    let mut saw_passed = false;
    for pair in words.windows(2) {
        let label = pair[1]
            .trim_end_matches(|ch: char| !ch.is_ascii_alphanumeric())
            .to_ascii_lowercase();
        if label == "passed" {
            let token = pair[0].trim_start_matches(['(', '[', '=']);
            if let Ok(count) = token.parse::<u64>() {
                passed_total = passed_total.saturating_add(count);
                saw_passed = true;
            }
        }
    }
    if saw_passed {
        Some(passed_total)
    } else {
        Some(1)
    }
}

#[cfg(test)]
mod tests {
    use super::observed_collected_count;

    #[test]
    fn observed_collected_count_handles_cargo_pytest_go_and_zero_runs() {
        assert_eq!(
            observed_collected_count("running 3 tests\ntest result: ok. 3 passed; 0 failed"),
            Some(3)
        );
        assert_eq!(
            observed_collected_count("running 0 tests\ntest result: ok. 0 passed; 0 failed"),
            Some(0)
        );
        assert_eq!(observed_collected_count("collected 0 items"), Some(0));
        assert_eq!(
            observed_collected_count("=== 0 passed in 0.01s ==="),
            Some(0)
        );
        assert_eq!(
            observed_collected_count("=== 5 passed in 0.12s ==="),
            Some(5)
        );
        assert_eq!(
            observed_collected_count("ok  example.com/pkg 0.1s"),
            Some(1)
        );
        assert_eq!(observed_collected_count("All tests passed"), Some(1));
        assert_eq!(observed_collected_count("1 failed"), None);
        assert_eq!(observed_collected_count("random console line"), None);
    }

    #[test]
    fn observed_collected_count_handles_ctest_and_rspec() {
        assert_eq!(
            observed_collected_count("100% tests passed, 0 tests failed out of 12"),
            Some(12)
        );
        assert_eq!(
            observed_collected_count("100% tests passed, 0 tests failed out of 0"),
            Some(0)
        );
        assert_eq!(observed_collected_count("No tests were found!!!"), Some(0));
        assert_eq!(
            observed_collected_count("67% tests passed, 1 tests failed out of 3"),
            None
        );
        assert_eq!(
            observed_collected_count("50% tests passed, 2 tests failed out of 4"),
            None
        );

        assert_eq!(observed_collected_count("5 examples, 0 failures"), Some(5));
        assert_eq!(observed_collected_count("1 example, 0 failures"), Some(1));
        assert_eq!(
            observed_collected_count("10 examples, 0 failures, 2 pending"),
            Some(10)
        );
        assert_eq!(observed_collected_count("0 examples, 0 failures"), Some(0));
        assert_eq!(observed_collected_count("0 examples"), Some(0));
        assert_eq!(observed_collected_count("3 examples, 1 failure"), None);
        assert_eq!(observed_collected_count("3 examples, 2 failures"), None);
    }
}

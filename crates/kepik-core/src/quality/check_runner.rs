//! Engine-owned quality check execution through the existing bounded sandbox.

use crate::cancellation::TurnCancellation;
use crate::memory::evidence::collected_a_test;
use crate::quality::{ChangeSet, CheckReceipt, CompletionEvidenceVerdict};
use crate::tools::{NetworkMode, ProcessSupervisor, SandboxConfig};
use std::io;
use std::path::Path;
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

fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

fn observed_collected_count(output: &str) -> Option<u64> {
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
    observed.then_some(total)
}

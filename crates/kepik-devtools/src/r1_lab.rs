//! Q0.1 — Clean-tree offline R1 measurement lab (`kepik-devtools r1-lab`).
//!
//! Pure measurement only: this tool is never a blocking gate and grants no
//! approval. It requires a clean git working tree, pins the exact `HEAD` SHA,
//! runs A/A pairs (2 repeats each) of a repeating-effect loop arm and a
//! progressing negative-control arm completely offline against `kepik-core`'s
//! `Engine` over an ephemeral loopback fixture, and writes ONE hash-pinned JSON
//! evidence file strictly outside the repository.

use crate::support::{
    git_output, pretty_json, refuse_output_inside_repo, repo_root, sha256_hex, write_new_file,
    ExitCode, Subcommand, ToolError, ToolResult,
};
use kepik_core::engine::engine_error::EngineError;
use kepik_core::tools::registry::EffectsScope;
use kepik_core::{Engine, EngineEvent, FsTool, Journal, RuntimeToolHost, SteeringQueue};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::time::timeout;

pub const SCHEMA: &str = "kepik.r1-lab/1";
const STEP_CAP: usize = 8;
const DEADLINE: Duration = Duration::from_secs(5);
const MAX_REQUEST_BYTES: usize = 1024 * 1024;
const USAGE: &str = "usage: kepik-devtools r1-lab --out <path> [--repo <path>]";

pub fn subcommands() -> Vec<Subcommand> {
    vec![("r1-lab", run)]
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Args {
    out: PathBuf,
    repo: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ArmOutcome {
    requests: usize,
    tripped_no_progress: bool,
    error: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LabMeasurements {
    loop_runs: [ArmOutcome; 2],
    progress_runs: [ArmOutcome; 2],
}

fn parse_args(argv: &[String]) -> ToolResult<Args> {
    let mut out: Option<PathBuf> = None;
    let mut repo: Option<PathBuf> = None;
    let mut index = 0;

    while index < argv.len() {
        let arg = &argv[index];
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (arg.as_str(), None),
        };
        let mut take_value = || -> ToolResult<String> {
            if let Some(value) = inline.clone() {
                if value.is_empty() {
                    return Err(ToolError::at(name, "flag value must not be empty"));
                }
                return Ok(value);
            }
            index += 1;
            let value = argv
                .get(index)
                .ok_or_else(|| ToolError::at(name, "expected a path argument"))?;
            if value.starts_with('-') {
                return Err(ToolError::at(name, format!("unexpected flag {value:?}")));
            }
            Ok(value.clone())
        };

        match name {
            "--out" => {
                if out.is_some() {
                    return Err(ToolError::at("--out", "specified more than once"));
                }
                out = Some(PathBuf::from(take_value()?));
            }
            "--repo" => {
                if repo.is_some() {
                    return Err(ToolError::at("--repo", "specified more than once"));
                }
                repo = Some(PathBuf::from(take_value()?));
            }
            _ => {
                return Err(ToolError::at(arg, format!("unexpected argument; {USAGE}")));
            }
        }
        index += 1;
    }

    let out = out.ok_or_else(|| ToolError::new(format!("missing --out; {USAGE}")))?;
    Ok(Args {
        out,
        repo: repo.unwrap_or_else(repo_root),
    })
}

fn run(argv: &[String]) -> ToolResult<ExitCode> {
    if argv.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{USAGE}");
        return Ok(ExitCode::Ok);
    }
    let args = parse_args(argv)?;
    let report = run_lab_with(&args.repo, &args.out, run_offline_arms)?;
    println!(
        "r1-lab wrote {} (head={}, loop_requests={}, progress_requests={}, requests_saved={})",
        args.out.display(),
        report["head_sha"].as_str().unwrap_or(""),
        report["loop_requests"],
        report["progress_requests"],
        report["requests_saved"]
    );
    Ok(ExitCode::Ok)
}

pub(crate) fn run_lab_with<F>(repo: &Path, out: &Path, runner: F) -> ToolResult<Value>
where
    F: FnOnce() -> ToolResult<LabMeasurements>,
{
    refuse_output_inside_repo(repo, out)?;
    let head_sha = verify_clean_tree_and_head(repo)?;
    let measurements = runner()?;
    let (loop_requests, progress_requests, requests_saved) = validate_measurements(&measurements)?;

    let payload = json!({
        "schema": SCHEMA,
        "head_sha": head_sha,
        "clean_tree": true,
        "offline": true,
        "gate_authority": false,
        "aa_identical": true,
        "loop_requests": loop_requests,
        "progress_requests": progress_requests,
        "requests_saved": requests_saved,
        "loop_runs": [
            outcome_json(&measurements.loop_runs[0]),
            outcome_json(&measurements.loop_runs[1]),
        ],
        "progress_runs": [
            outcome_json(&measurements.progress_runs[0]),
            outcome_json(&measurements.progress_runs[1]),
        ],
    });
    let payload_sha256 = sha256_hex(&pretty_json(&payload));
    let mut root = payload
        .as_object()
        .expect("lab payload is a JSON object")
        .clone();
    root.insert("payload_sha256".to_owned(), json!(payload_sha256));
    let report = Value::Object(root);
    let bytes = pretty_json(&report);

    refuse_output_inside_repo(repo, out)?;
    write_new_file(out, &bytes)?;
    Ok(report)
}

fn outcome_json(outcome: &ArmOutcome) -> Value {
    json!({
        "requests": outcome.requests,
        "tripped_no_progress": outcome.tripped_no_progress,
        "error": outcome.error,
    })
}

fn verify_clean_tree_and_head(repo: &Path) -> ToolResult<String> {
    let status = git_output(repo, &["status", "--porcelain"])?;
    if !status.trim().is_empty() {
        return Err(ToolError::at(
            &repo.display().to_string(),
            "git working tree is dirty; commit or clean changes before running r1-lab",
        ));
    }
    let head_sha = git_output(repo, &["rev-parse", "HEAD"])?.trim().to_owned();
    if head_sha.is_empty() {
        return Err(ToolError::at(
            &repo.display().to_string(),
            "git rev-parse HEAD returned empty SHA",
        ));
    }
    Ok(head_sha)
}

fn validate_measurements(measurements: &LabMeasurements) -> ToolResult<(usize, usize, usize)> {
    if measurements.loop_runs[0] != measurements.loop_runs[1] {
        return Err(ToolError::new(format!(
            "A/A loop arm diverged: run1={:?}, run2={:?}",
            measurements.loop_runs[0], measurements.loop_runs[1]
        )));
    }
    if measurements.progress_runs[0] != measurements.progress_runs[1] {
        return Err(ToolError::new(format!(
            "A/A progressing arm diverged: run1={:?}, run2={:?}",
            measurements.progress_runs[0], measurements.progress_runs[1]
        )));
    }

    let loop_arm = &measurements.loop_runs[0];
    let progress_arm = &measurements.progress_runs[0];

    if !loop_arm.tripped_no_progress {
        return Err(ToolError::new(format!(
            "negative-control failure: loop arm did not trip no_progress (requests={}, error={:?})",
            loop_arm.requests, loop_arm.error
        )));
    }
    if progress_arm.tripped_no_progress {
        return Err(ToolError::new(format!(
            "negative-control failure: progressing arm falsely tripped no_progress (requests={}, error={:?})",
            progress_arm.requests, progress_arm.error
        )));
    }
    if loop_arm.requests >= progress_arm.requests {
        return Err(ToolError::new(format!(
            "negative-control failure: loop arm ({} requests) did not separate below progressing arm ({} requests)",
            loop_arm.requests, progress_arm.requests
        )));
    }

    Ok((
        loop_arm.requests,
        progress_arm.requests,
        progress_arm.requests - loop_arm.requests,
    ))
}

fn run_offline_arms() -> ToolResult<LabMeasurements> {
    if let Ok(protocol) = std::env::var("KEPIK_PROTOCOL") {
        if !protocol.trim().eq_ignore_ascii_case("openai") {
            return Err(ToolError::at(
                "KEPIK_PROTOCOL",
                format!("r1-lab requires the offline OpenAI loopback fixture; found {protocol:?}"),
            ));
        }
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| ToolError::at("cannot build tokio runtime", error))?;

    runtime.block_on(async {
        let loop_1 = run_loop_arm("r1-lab-loop-1").await?;
        let loop_2 = run_loop_arm("r1-lab-loop-2").await?;
        let prog_1 = run_progress_arm("r1-lab-progress-1").await?;
        let prog_2 = run_progress_arm("r1-lab-progress-2").await?;
        Ok(LabMeasurements {
            loop_runs: [loop_1, loop_2],
            progress_runs: [prog_1, prog_2],
        })
    })
}

async fn run_loop_arm(session_id: &str) -> ToolResult<ArmOutcome> {
    let responses = (0..STEP_CAP)
        .map(|iteration| {
            tool_sse(
                &format!("loop-{iteration}"),
                "edit",
                json!({
                    "path": "a.txt",
                    "old_str": "hello\n",
                    "new_str": "bye\n",
                }),
            )
        })
        .collect();
    run_engine_scenario(session_id, "hello\n", responses).await
}

async fn run_progress_arm(session_id: &str) -> ToolResult<ArmOutcome> {
    let responses = (0..STEP_CAP)
        .map(|iteration| {
            tool_sse(
                &format!("prog-{iteration}"),
                "edit",
                json!({
                    "path": "a.txt",
                    "old_str": format!("v{iteration}\n"),
                    "new_str": format!("v{}\n", iteration + 1),
                }),
            )
        })
        .collect();
    run_engine_scenario(session_id, "v0\n", responses).await
}

async fn run_engine_scenario(
    session_id: &str,
    initial_file: &str,
    responses: Vec<String>,
) -> ToolResult<ArmOutcome> {
    let home = tempfile::tempdir()
        .map_err(|error| ToolError::at("cannot create scratch kepik_home", error))?;
    let workspace = tempfile::tempdir()
        .map_err(|error| ToolError::at("cannot create scratch workspace", error))?;
    std::fs::write(workspace.path().join("a.txt"), initial_file)
        .map_err(|error| ToolError::at("cannot seed scratch workspace file", error))?;

    let (base_url, shutdown, server_handle) = start_loopback_fixture(responses).await?;
    let host_journal = Arc::new(Mutex::new(
        Journal::new(home.path(), session_id)
            .map_err(|error| ToolError::at("cannot open scratch host journal", error))?,
    ));
    let fs = FsTool::new(workspace.path())
        .map_err(|error| ToolError::at("cannot open scratch FsTool", error))?;
    let host = RuntimeToolHost::for_project(host_journal, fs, session_id);
    let mut engine = Engine::new_with_scoped_tool_host_and_steering_spine(
        home.path(),
        session_id,
        workspace.path(),
        &base_url,
        "",
        "test-model",
        Box::new(host),
        EffectsScope::WriteEdit,
        SteeringQueue::default(),
        false,
    )
    .map_err(|error| ToolError::at("cannot construct scratch engine", error))?
    .with_step_cap(STEP_CAP as u32);

    // The control must stop on its own limit, not a closed fixture socket.
    let mut capped = false;
    let turn = engine.chat_events("inspect", |event| {
        if let EngineEvent::TurnEnded { reason, axis } = event {
            capped = reason == "budget" && axis == Some("steps");
        }
    });
    let turn_result = timeout(DEADLINE, turn)
        .await
        .map_err(|_| ToolError::new("offline engine turn exceeded deadline"))?;

    shutdown.notify_one();
    let requests = timeout(DEADLINE, server_handle)
        .await
        .map_err(|_| ToolError::new("loopback fixture shutdown exceeded deadline"))?
        .map_err(|error| ToolError::at("loopback fixture task failed", error))??;

    let (tripped_no_progress, error) = match turn_result {
        Ok(()) if capped && requests == STEP_CAP => (false, "step cap reached".to_owned()),
        Ok(()) => {
            return Err(ToolError::new(
                "offline scenario unexpectedly succeeded without hitting detector or step cap",
            ));
        }
        Err(EngineError::ContinuationExhausted { message })
            if message.contains("no progress") && message.contains("identical arguments") =>
        {
            (true, message)
        }
        Err(error) => return Err(ToolError::at("unexpected offline engine failure", error)),
    };

    Ok(ArmOutcome {
        requests,
        tripped_no_progress,
        error,
    })
}

fn tool_sse(id: &str, name: &str, arguments: Value) -> String {
    let call = json!({
        "index": 0,
        "id": id,
        "function": {
            "name": name,
            "arguments": arguments.to_string(),
        }
    });
    let mut body = format!(
        "data: {}\n\n",
        json!({"choices": [{"delta": {"tool_calls": [call]}}]})
    );
    body.push_str(&format!(
        "data: {}\n\n",
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})
    ));
    body.push_str("data: [DONE]\n\n");
    body
}

async fn start_loopback_fixture(
    responses: Vec<String>,
) -> ToolResult<(
    String,
    Arc<Notify>,
    tokio::task::JoinHandle<ToolResult<usize>>,
)> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|error| ToolError::at("cannot bind loopback fixture listener", error))?;
    let addr = listener
        .local_addr()
        .map_err(|error| ToolError::at("cannot inspect loopback listener address", error))?;
    let base_url = format!("http://{addr}");
    let shutdown = Arc::new(Notify::new());
    let shutdown_task = Arc::clone(&shutdown);

    let handle = tokio::spawn(async move {
        let mut served = 0usize;
        for body in responses {
            let accepted = tokio::select! {
                _ = shutdown_task.notified() => break,
                res = timeout(DEADLINE, listener.accept()) => res,
            };
            let (mut socket, _) = accepted
                .map_err(|_| ToolError::new("loopback fixture accept deadline exceeded"))?
                .map_err(|error| ToolError::at("loopback fixture accept failed", error))?;

            timeout(DEADLINE, read_http_request(&mut socket))
                .await
                .map_err(|_| ToolError::new("loopback fixture request read deadline exceeded"))??;
            served += 1;

            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            if socket.write_all(headers.as_bytes()).await.is_err() {
                continue;
            }
            let _ = socket.write_all(body.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
        Ok(served)
    });

    Ok((base_url, shutdown, handle))
}

async fn read_http_request(socket: &mut TcpStream) -> ToolResult<()> {
    let mut bytes = Vec::new();
    loop {
        let mut chunk = [0_u8; 4096];
        let read = socket
            .read(&mut chunk)
            .await
            .map_err(|error| ToolError::at("loopback fixture read failed", error))?;
        if read == 0 {
            return Err(ToolError::new(
                "loopback fixture connection closed before complete HTTP request",
            ));
        }
        bytes.extend_from_slice(&chunk[..read]);
        if bytes.len() > MAX_REQUEST_BYTES {
            return Err(ToolError::new(
                "loopback fixture request exceeded 1 MiB bound",
            ));
        }
        if let Some(pos) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            let header_end = pos + 4;
            let headers = std::str::from_utf8(&bytes[..header_end])
                .map_err(|_| ToolError::new("loopback fixture request headers are not UTF-8"))?;
            if !headers.starts_with("POST /v1/chat/completions HTTP/1.1") {
                let first_line = headers.lines().next().unwrap_or("");
                return Err(ToolError::new(format!(
                    "unexpected loopback request line: {first_line:?}"
                )));
            }
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .ok_or_else(|| {
                    ToolError::new("loopback fixture request missing valid Content-Length")
                })?;
            if bytes.len() >= header_end + content_length {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn run_git(repo: &Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .output()
            .expect("git command executes");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn init_clean_repo() -> tempfile::TempDir {
        let repo = tempfile::tempdir().expect("temp repo");
        run_git(repo.path(), &["init"]);
        run_git(repo.path(), &["config", "user.email", "test@example.com"]);
        run_git(repo.path(), &["config", "user.name", "Test User"]);
        std::fs::write(repo.path().join("README.md"), "clean baseline\n").expect("seed file");
        run_git(repo.path(), &["add", "README.md"]);
        run_git(repo.path(), &["commit", "-m", "initial"]);
        repo
    }

    #[tokio::test]
    async fn a_provider_failure_is_not_evidence_of_progress() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"part\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let error = run_engine_scenario("r1-truncated", "hello", vec![body.into()])
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("unexpected offline engine failure"));
    }

    #[test]
    fn clean_temp_git_repo_succeeds_and_writes_hash_pinned_evidence_outside_repo() {
        let repo = init_clean_repo();
        let expected_head = git_output(repo.path(), &["rev-parse", "HEAD"])
            .expect("rev-parse HEAD")
            .trim()
            .to_owned();
        let out_dir = tempfile::tempdir().expect("outside dir");
        let out_path = out_dir.path().join("evidence/r1-lab.json");

        let argv = vec![
            "--repo".to_owned(),
            repo.path().display().to_string(),
            "--out".to_owned(),
            out_path.display().to_string(),
        ];
        let code = run(&argv).expect("r1-lab succeeds on clean repo");
        assert_eq!(code, ExitCode::Ok);
        assert!(out_path.is_file(), "evidence file must be written");

        let raw = std::fs::read(&out_path).expect("read evidence");
        let parsed: Value = serde_json::from_slice(&raw).expect("valid JSON");
        assert_eq!(parsed["schema"], SCHEMA);
        assert_eq!(parsed["head_sha"], expected_head);
        assert_eq!(parsed["aa_identical"], true);
        assert_eq!(parsed["loop_requests"], 3);
        assert_eq!(parsed["progress_requests"], 8);
        assert_eq!(parsed["progress_runs"][0]["error"], "step cap reached");
        assert_eq!(parsed["requests_saved"], 5);

        let recorded_sha = parsed["payload_sha256"]
            .as_str()
            .expect("payload_sha256 string")
            .to_owned();
        assert_eq!(recorded_sha.len(), 64);

        let mut without_hash = parsed.as_object().expect("JSON object").clone();
        without_hash.remove("payload_sha256");
        let recomputed = sha256_hex(&pretty_json(&Value::Object(without_hash)));
        assert_eq!(recorded_sha, recomputed, "payload_sha256 must pin payload");

        // Second write to the exact same path must fail closed without overwriting.
        let second = run(&argv);
        assert!(second.is_err(), "existing evidence must not be overwritten");
    }

    #[test]
    fn dirty_temp_git_repo_is_refused_fail_closed_and_writes_no_file() {
        let repo = init_clean_repo();
        std::fs::write(repo.path().join("README.md"), "modified tracked file\n").expect("dirty");
        let out_dir = tempfile::tempdir().expect("outside dir");
        let out_path = out_dir.path().join("r1-dirty.json");

        let err = run_lab_with(repo.path(), &out_path, || {
            panic!("runner must not execute on dirty repo")
        })
        .expect_err("dirty repo must be refused");
        assert!(err.to_string().contains("dirty"), "{err}");
        assert!(!out_path.exists(), "dirty refusal must write NO file");

        // Untracked files also make the working tree dirty.
        run_git(repo.path(), &["checkout", "--", "README.md"]);
        std::fs::write(repo.path().join("untracked.txt"), "untracked\n").expect("untracked");
        let err_untracked = run_lab_with(repo.path(), &out_path, || {
            panic!("runner must not execute with untracked file")
        })
        .expect_err("untracked file must be refused");
        assert!(
            err_untracked.to_string().contains("dirty"),
            "{err_untracked}"
        );
        assert!(!out_path.exists(), "untracked refusal must write NO file");
    }

    #[test]
    fn output_path_inside_repo_is_refused_fail_closed() {
        let repo = init_clean_repo();
        let inside_out = repo.path().join("nested/evidence.json");

        let err = run_lab_with(repo.path(), &inside_out, || {
            panic!("runner must not execute when output path is inside repo")
        })
        .expect_err("output inside repo must be refused");
        assert!(err.to_string().contains("outside the repository"), "{err}");
        assert!(
            !inside_out.exists(),
            "refused inside-repo output must not exist"
        );
        assert!(
            !repo.path().join("nested").exists(),
            "refused inside-repo parent dir must not be created"
        );
    }

    #[test]
    fn negative_control_failure_is_refused_fail_closed_and_writes_no_file() {
        let repo = init_clean_repo();
        let out_dir = tempfile::tempdir().expect("outside dir");
        let out_path = out_dir.path().join("r1-neg-fail.json");

        let non_separating = LabMeasurements {
            loop_runs: [
                ArmOutcome {
                    requests: 8,
                    tripped_no_progress: false,
                    error: "tool continuation budget exhausted".into(),
                },
                ArmOutcome {
                    requests: 8,
                    tripped_no_progress: false,
                    error: "tool continuation budget exhausted".into(),
                },
            ],
            progress_runs: [
                ArmOutcome {
                    requests: 8,
                    tripped_no_progress: false,
                    error: "tool continuation budget exhausted".into(),
                },
                ArmOutcome {
                    requests: 8,
                    tripped_no_progress: false,
                    error: "tool continuation budget exhausted".into(),
                },
            ],
        };

        let err = run_lab_with(repo.path(), &out_path, || Ok(non_separating))
            .expect_err("non-separating negative control must be refused");
        assert!(
            err.to_string().contains("negative-control"),
            "error must name negative-control failure: {err}"
        );
        assert!(
            !out_path.exists(),
            "negative-control failure must write NO file"
        );

        // Divergent A/A runs must also fail closed and write NO file.
        let divergent_aa = LabMeasurements {
            loop_runs: [
                ArmOutcome {
                    requests: 3,
                    tripped_no_progress: true,
                    error: "no progress: identical arguments".into(),
                },
                ArmOutcome {
                    requests: 4,
                    tripped_no_progress: true,
                    error: "no progress: identical arguments".into(),
                },
            ],
            progress_runs: [
                ArmOutcome {
                    requests: 8,
                    tripped_no_progress: false,
                    error: "tool continuation budget exhausted".into(),
                },
                ArmOutcome {
                    requests: 8,
                    tripped_no_progress: false,
                    error: "tool continuation budget exhausted".into(),
                },
            ],
        };
        let err_aa = run_lab_with(repo.path(), &out_path, || Ok(divergent_aa))
            .expect_err("divergent A/A must be refused");
        assert!(err_aa.to_string().contains("diverged"), "{err_aa}");
        assert!(!out_path.exists(), "divergent A/A must write NO file");
    }
}

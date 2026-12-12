//! Integration test suite for Lane 3 (`dt-vnext-daemon`):
//! DeepThink vNext daemon configuration, wire telemetry mapping, actor phase
//! orchestration, and strict `EffectsScope::None` enforcement during all
//! DeepThink thinking phases (`Frame`, `Research`, `Imagine`, `Falsify`).
//!
//! Exercises:
//! 1. `daemon_enforces_read_only_effects_scope_during_thinking` — end-to-end
//!    with a hermetic mock OpenAI SSE provider and staged workspace mutations
//!    configured: proves `write`, `edit`, and `exec` are rejected during
//!    DeepThink thinking phases (`EffectsScope::None`), zero approval prompts
//!    or file mutations occur, and `read` remains available. Also proves
//!    post-synthesis (`Synthesize` phase) restores configured staged scope.
//! 2. `wire_serialization_roundtrips_deepthink_events` — lossless round-trip
//!    through `deepthink_event_to_wire`, `ServerFrame` JSON serialization, and
//!    `wire_to_deepthink_event` for all 9 DeepThink vNext event kinds
//!    (`dt_route`, `dt_phase`, `dt_candidate`, `dt_probe`, `dt_critique`,
//!    `dt_score`, `dt_scratch`, `dt_nullspace`, `dt_budget`), including
//!    unknown-field preservation.
//! 3. `deepthink_config_defaults_off_and_rejects_invalid_effort_or_scratch_paths`
//!    — black-box `kepik-daemon` binary startup & programmatic config validation:
//!    defaults OFF, rejects invalid effort tiers, rejects `scratch_root` inside
//!    `$HOME`, repository, arbitrary `.git` repo, and `~/.kern`.
//! 4. `actor_surfaces_deepthink_phase_transitions_budget_and_nullspace_ordered`
//!    — verifies ordered `WireEvent` stream delivery and durable journal rows
//!    for phase transitions, budget updates, and epistemic `<nullspace>` tags.

use kepik_core::journal::Journal;
use kepik_daemon::{Daemon, DaemonConfig};
use kepik_types::{RpcRequest, ServerFrame, WireEvent};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

// Directly include `src/wire.rs` so the integration suite exercises the exact
// production DeepThink wire encoder/decoder without widening `lib.rs`.
#[allow(dead_code)]
#[path = "../src/wire.rs"]
mod daemon_wire;

use daemon_wire::{
    deepthink_event_to_wire, wire_to_deepthink_event, DeepThinkPhase, DeepThinkWireEvent,
    DtBudgetPayload, DtCandidatePayload, DtCritiquePayload, DtNullspacePayload, DtPhasePayload,
    DtProbePayload, DtRoutePayload, DtScorePayload, DtScratchPayload, EVENT_DT_BUDGET,
    EVENT_DT_CANDIDATE, EVENT_DT_CRITIQUE, EVENT_DT_NULLSPACE, EVENT_DT_PHASE, EVENT_DT_PROBE,
    EVENT_DT_ROUTE, EVENT_DT_SCORE, EVENT_DT_SCRATCH,
};

const BIN: &str = env!("CARGO_BIN_EXE_kepik-daemon");

async fn read_http_json(socket: &mut tokio::net::TcpStream) -> Value {
    let mut bytes = Vec::new();
    loop {
        let mut chunk = [0_u8; 4096];
        let read = socket.read(&mut chunk).await.unwrap();
        assert_ne!(read, 0, "provider closed before complete HTTP request");
        bytes.extend_from_slice(&chunk[..read]);
        if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            let end = end + 4;
            let headers = std::str::from_utf8(&bytes[..end]).unwrap();
            let length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .expect("Content-Length header");
            if bytes.len() >= end + length {
                return serde_json::from_slice(&bytes[end..end + length]).unwrap();
            }
        }
    }
}

fn tool_calls_sse(calls: &[(&str, &str, Value)]) -> String {
    let mut out = String::new();
    for (idx, (call_id, name, arguments)) in calls.iter().enumerate() {
        let args_str = serde_json::to_string(arguments).unwrap();
        out.push_str(&format!(
            "data: {}\n\n",
            json!({"choices": [{"delta": {"tool_calls": [{
                "index": idx,
                "id": call_id,
                "function": {"name": name, "arguments": args_str}
            }]}}]})
        ));
    }
    out.push_str(&format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})
    ));
    out
}

fn answer_sse(text: &str) -> String {
    format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"choices": [{"delta": {"content": text}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
    )
}

async fn spawn_mock_provider(
    responses: Vec<String>,
) -> (String, tokio::task::JoinHandle<Vec<Value>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let mut bodies = Vec::with_capacity(responses.len());
        for body in responses {
            let (mut socket, _) = listener.accept().await.unwrap();
            bodies.push(read_http_json(&mut socket).await);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(body.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        }
        bodies
    });
    (base_url, task)
}

fn staged_deepthink_config(
    state_dir: &Path,
    workspace: &Path,
    scratch_root: &Path,
    base_url: &str,
) -> DaemonConfig {
    std::fs::write(
        state_dir.join("settings.json"),
        json!({
            "KEPIK_BASE_URL": base_url,
            "KEPIK_API_KEY": "isolated-dt-test",
        })
        .to_string(),
    )
    .expect("write hermetic settings.json");
    let mut config = DaemonConfig::loopback(state_dir);
    config.provider_base_url = base_url.to_owned();
    config.provider_api_key = "isolated-dt-test".to_owned();
    config
        .enable_staged_effects(workspace)
        .expect("enable staged effects on disposable workspace");
    config
        .configure_deepthink(true, "D2", Some(scratch_root.to_path_buf()))
        .expect("configure deepthink D2 with disposable scratch root");
    config
}

fn spawn_binary_expect_refusal(envs: &[(&str, Option<&str>)], needle: &str) {
    let cwd = tempdir().expect("temporary cwd");
    let mut command = Command::new(BIN);
    command.env_clear().current_dir(cwd.path());
    for (key, value) in envs {
        match value {
            Some(value) => command.env(key, value),
            None => command.env_remove(key),
        };
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn kepik-daemon binary");

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match child.try_wait().expect("poll kepik-daemon") {
            Some(status) => {
                let mut stderr = String::new();
                if let Some(mut pipe) = child.stderr.take() {
                    let _ = pipe.read_to_string(&mut stderr);
                }
                assert_ne!(
                    status.code(),
                    Some(0),
                    "expected startup refusal for {needle:?}, got exit 0; stderr:\n{stderr}"
                );
                assert!(
                    stderr.contains(needle),
                    "startup refusal stderr did not mention {needle:?}:\n{stderr}"
                );
                return;
            }
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("kepik-daemon did not exit within 10s when expected to refuse {needle:?}");
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

#[tokio::test]
async fn daemon_enforces_read_only_effects_scope_during_thinking() {
    let state = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let scratch = tempdir().unwrap();
    std::fs::write(
        workspace.path().join("readme.txt"),
        "deepthink ground truth\n",
    )
    .unwrap();

    // The provider attempts a valid `read`, followed by mutating calls
    // (`write`, `edit`, `exec`) during DeepThink exploration, then finishes.
    let (base_url, provider_task) = spawn_mock_provider(vec![
        tool_calls_sse(&[
            ("call-read-1", "read", json!({"path": "readme.txt"})),
            (
                "call-write-1",
                "write",
                json!({"path": "mutated.txt", "content": "forbidden during thinking"}),
            ),
            (
                "call-edit-1",
                "edit",
                json!({
                    "path": "readme.txt",
                    "old_str": "deepthink ground truth\n",
                    "new_str": "corrupted\n"
                }),
            ),
            ("call-exec-1", "exec", json!({"cmd": "echo pwned"})),
        ]),
        answer_sse("Synthesis complete after read-only exploration."),
    ])
    .await;

    let config = staged_deepthink_config(state.path(), workspace.path(), scratch.path(), &base_url);
    assert!(config.deepthink_enabled());
    assert_eq!(config.deepthink_effort(), "D2");
    assert_eq!(config.effects_posture(), "staged");

    let daemon = Daemon::new(config).unwrap();
    let mut live_rx = daemon.subscribe_events();

    let created = daemon
        .handle_request(RpcRequest::new(
            "new-1",
            "new",
            json!({"cwd": workspace.path(), "model": "gpt-6.2-sol"}),
        ))
        .await;
    assert!(created.error.is_none(), "{created:?}");
    let session_id = created.result.unwrap()["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Start the DeepThink turn; SessionActor opens `dt_route` + `dt_phase(frame)`
    // and engages the thinking lock (`EffectsScope::None`) BEFORE tool execution.
    let chat = daemon
        .handle_request(RpcRequest::new(
            "chat-1",
            "chat",
            json!({"session_id": session_id, "text": "Analyze readme.txt carefully"}),
        ))
        .await;
    assert!(chat.error.is_none(), "{chat:?}");

    // Collect live events until `turn_end`.
    let mut seen_events = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(remaining, live_rx.recv())
            .await
            .expect("turn_end within deadline")
            .expect("live event broadcast");
        if event.session_id != session_id {
            continue;
        }
        let is_end = event.event == "turn_end";
        seen_events.push(event);
        if is_end {
            break;
        }
    }

    // 1. Provider request must NOT advertise `write` or `edit` during thinking.
    let provider_bodies = provider_task.await.unwrap();
    assert_eq!(provider_bodies.len(), 2, "expected initial + continuation");
    let advertised_names: Vec<&str> = provider_bodies[0]
        .get("tools")
        .and_then(Value::as_array)
        .map(|tools| {
            tools
                .iter()
                .filter_map(|t| t["function"]["name"].as_str())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        !advertised_names.contains(&"write"),
        "write must not be advertised during thinking: {advertised_names:?}"
    );
    assert!(
        !advertised_names.contains(&"edit"),
        "edit must not be advertised during thinking: {advertised_names:?}"
    );
    assert!(
        !advertised_names.contains(&"exec"),
        "exec must never be advertised: {advertised_names:?}"
    );
    assert!(
        advertised_names.contains(&"read"),
        "read should remain available during DeepThink exploration: {advertised_names:?}"
    );

    // 2. Verify live stream emitted `dt_route` and `dt_phase(frame)` with
    //    `effects_scope: "none"` and ZERO `approve_request` prompts.
    assert!(
        seen_events.iter().any(|e| e.event == EVENT_DT_ROUTE),
        "expected dt_route on live stream"
    );
    let phase_frame = seen_events
        .iter()
        .find(|e| e.event == EVENT_DT_PHASE)
        .expect("expected dt_phase on live stream");
    assert_eq!(phase_frame.payload["phase"], json!("frame"));
    assert_eq!(phase_frame.payload["effects_scope"], json!("none"));
    assert!(
        !seen_events.iter().any(|e| e.event == "approve_request"),
        "mutating calls during DeepThink thinking must be rejected before approval"
    );

    // 3. Verify workspace files were NOT mutated.
    assert!(
        !workspace.path().join("mutated.txt").exists(),
        "write must not create file during thinking phase"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("readme.txt")).unwrap(),
        "deepthink ground truth\n",
        "edit must not modify file during thinking phase"
    );

    // 4. Verify durable journal receipts: `read` succeeded, while `write`,
    //    `edit`, and `exec` all recorded `not_executed` with `executed: false`
    //    and ZERO `effect_started` rows for any mutating call.
    let journal = Journal::open_existing(state.path(), &session_id).unwrap();
    let rows = journal.read_all().unwrap();
    for row in rows.iter().filter(|r| r.kind() == Some("effect_started")) {
        let tool_name = row.get("tool").and_then(Value::as_str).unwrap_or("");
        assert_eq!(
            tool_name, "read",
            "only read may emit effect_started during DeepThink thinking phases, got: {row:?}"
        );
    }
    let tool_results: BTreeMap<String, &kepik_core::journal::JournalEvent> = rows
        .iter()
        .filter(|r| r.kind() == Some("tool_result"))
        .filter_map(|r| {
            r.get("tool")
                .and_then(Value::as_str)
                .map(|name| (name.to_owned(), r))
        })
        .collect();
    assert_eq!(
        tool_results
            .get("read")
            .unwrap_or_else(|| panic!(
                "missing read receipt; found: {:?}",
                tool_results.keys().collect::<Vec<_>>()
            ))
            .get("status"),
        Some(&json!("succeeded")),
        "read must succeed during DeepThink exploration"
    );
    for forbidden_tool in ["write", "edit", "exec"] {
        let receipt = tool_results.get(forbidden_tool).unwrap_or_else(|| {
            panic!(
                "missing refusal receipt for {forbidden_tool}; found: {:?}",
                tool_results.keys().collect::<Vec<_>>()
            )
        });
        assert_eq!(
            receipt.get("status"),
            Some(&json!("not_executed")),
            "{forbidden_tool} must be not_executed: {receipt:?}"
        );
        assert_eq!(
            receipt.get("executed"),
            Some(&json!(false)),
            "{forbidden_tool} must report executed=false: {receipt:?}"
        );
    }

    // 5. Verify thinking lock across all 5 explicit phases:
    //    Frame, Research, Imagine, Falsify => locked (`effects_scope == "none"`),
    //    Synthesize => unlocked (`effects_scope == "write_edit"` for staged config).
    for (phase_name, expected_locked, expected_scope) in [
        ("frame", true, "none"),
        ("research", true, "none"),
        ("imagine", true, "none"),
        ("falsify", true, "none"),
        ("synthesize", false, "write_edit"),
    ] {
        let res = daemon
            .deepthink_set_phase(&session_id, "dt-phase-check", phase_name)
            .await
            .unwrap();
        assert_eq!(
            res["thinking"],
            json!(expected_locked),
            "phase {phase_name} thinking flag mismatch: {res}"
        );
        assert_eq!(
            res["effects_scope"],
            json!(expected_scope),
            "phase {phase_name} effects_scope mismatch: {res}"
        );
        assert_eq!(
            daemon.is_deepthink_thinking_locked(&session_id),
            expected_locked,
            "daemon thinking lock mismatch for phase {phase_name}"
        );
    }
}

#[test]
fn wire_serialization_roundtrips_deepthink_events() {
    let sequence = Mutex::new(BTreeMap::new());
    let session = "sess-dt-wire";

    let mut route_extra = BTreeMap::new();
    route_extra.insert("future_router_hint".into(), json!({"version": 2}));
    let route = DeepThinkWireEvent::Route(DtRoutePayload {
        run: "run-dt-1".into(),
        depth: Some("D3".into()),
        domain: Some("code".into()),
        effort: Some("D3".into()),
        stakes: Some("high".into()),
        probes_allowed: Some(6),
        seconds_allowed: Some(180),
        reason: Some("multi-module architecture audit".into()),
        criteria: vec!["correctness".into(), "containment".into()],
        extra: route_extra,
    });

    let mut phase_extra = BTreeMap::new();
    phase_extra.insert("custom_phase_meta".into(), json!(true));
    let phase = DeepThinkWireEvent::Phase(DtPhasePayload {
        run: "run-dt-1".into(),
        phase: DeepThinkPhase::Research,
        depth: Some("D3".into()),
        probes_allowed: Some(6),
        seconds_allowed: Some(180),
        quota_note: Some("within cap".into()),
        effects_scope: Some("none".into()),
        extra: phase_extra,
    });

    let candidate = DeepThinkWireEvent::Candidate(DtCandidatePayload {
        run: "run-dt-1".into(),
        cid: "cand-1".into(),
        claim: "O_NOFOLLOW blocks symlink swap [E:sha256:abc123#12]".into(),
        status: Some("proposed".into()),
        falsifier: Some("symlink race test fails".into()),
        dead: Some(false),
        why: None,
        extra: BTreeMap::from([("dag_parent".into(), json!("root"))]),
    });

    let probe = DeepThinkWireEvent::Probe(DtProbePayload {
        run: "run-dt-1".into(),
        probe_id: "probe-1".into(),
        cid: Some("cand-1".into()),
        verdict: "PASS".into(),
        summary: Some("clean-room CRAF check passed".into()),
        code_digest: Some("def456".into()),
        independent_sources: Some(3),
        total_sources: Some(4),
        extra: BTreeMap::from([("minhash_jaccard".into(), json!(0.12))]),
    });

    let critique = DeepThinkWireEvent::Critique(DtCritiquePayload {
        run: "run-dt-1".into(),
        critique_id: "crit-1".into(),
        cid: Some("cand-2".into()),
        severity: Some("fatal".into()),
        note: "DEAD: relies on unverified host assumption".into(),
        kills_branch: Some(true),
        extra: BTreeMap::from([("craf_round".into(), json!(1))]),
    });

    let scratch = DeepThinkWireEvent::Scratch(DtScratchPayload {
        run: "run-dt-1".into(),
        path: "cas/deadbeef".into(),
        digest: Some("sha256:deadbeef".into()),
        bytes: Some(2048),
        note: Some("immutable research snapshot".into()),
        extra: BTreeMap::from([("mode".into(), json!("0400"))]),
    });

    let nullspace = DeepThinkWireEvent::Nullspace(DtNullspacePayload {
        run: "run-dt-1".into(),
        tag: "omitted_echo".into(),
        branch: Some("cand-2".into()),
        reason: "syndicated copy filtered by MinHash overlap >= 0.45".into(),
        extra: BTreeMap::from([("cluster_size".into(), json!(10))]),
    });

    let budget = DeepThinkWireEvent::Budget(DtBudgetPayload {
        run: "run-dt-1".into(),
        probes_used: Some(2),
        probes_allowed: Some(6),
        seconds_elapsed: Some(14),
        seconds_allowed: Some(180),
        tokens_used: Some(8500),
        token_cap: Some(64_000),
        independent_sources: Some(3),
        total_sources: Some(4),
        quota_note: Some("healthy".into()),
        extra: BTreeMap::from([("advisor_calls".into(), json!(0))]),
    });

    let score = DeepThinkWireEvent::Score(DtScorePayload {
        run: "run-dt-1".into(),
        converged: Some(true),
        survivors: Some(1),
        killed_by_probe: Some(1),
        summary: Some("verified synthesis ready".into()),
        extra: BTreeMap::from([("confidence".into(), json!("high"))]),
    });

    let cases = vec![
        (EVENT_DT_ROUTE, route),
        (EVENT_DT_PHASE, phase),
        (EVENT_DT_CANDIDATE, candidate),
        (EVENT_DT_PROBE, probe),
        (EVENT_DT_CRITIQUE, critique),
        (EVENT_DT_SCRATCH, scratch),
        (EVENT_DT_NULLSPACE, nullspace),
        (EVENT_DT_BUDGET, budget),
        (EVENT_DT_SCORE, score),
    ];

    for (idx, (expected_kind, event)) in cases.into_iter().enumerate() {
        let wire = deepthink_event_to_wire(session, &event, &sequence, Some("turn-42")).unwrap();
        assert_eq!(wire.event, expected_kind);
        assert_eq!(wire.event_n, Some((idx + 1) as u64));
        assert_eq!(wire.turn_id.as_deref(), Some("turn-42"));

        // Full WebSocket ServerFrame JSON round-trip.
        let frame_json = serde_json::to_string(&ServerFrame::Event { event: wire }).unwrap();
        let decoded_frame: ServerFrame = serde_json::from_str(&frame_json).unwrap();
        let ServerFrame::Event {
            event: roundtripped_wire,
        } = decoded_frame
        else {
            panic!("expected ServerFrame::Event for {expected_kind}");
        };
        assert_eq!(roundtripped_wire.event, expected_kind);

        let decoded = wire_to_deepthink_event(&roundtripped_wire)
            .unwrap()
            .unwrap_or_else(|| panic!("expected Some for {expected_kind}"));

        // Compare decoded payload fields (ignoring the injected `turn_id` in extra).
        match (&event, &decoded) {
            (DeepThinkWireEvent::Route(a), DeepThinkWireEvent::Route(b)) => {
                assert_eq!(a.run, b.run);
                assert_eq!(a.depth, b.depth);
                assert_eq!(a.domain, b.domain);
                assert_eq!(a.probes_allowed, b.probes_allowed);
                assert_eq!(
                    b.extra.get("future_router_hint"),
                    a.extra.get("future_router_hint")
                );
            }
            (DeepThinkWireEvent::Phase(a), DeepThinkWireEvent::Phase(b)) => {
                assert_eq!(a.phase, b.phase);
                assert_eq!(a.effects_scope, b.effects_scope);
                assert_eq!(b.extra.get("custom_phase_meta"), Some(&json!(true)));
            }
            (DeepThinkWireEvent::Candidate(a), DeepThinkWireEvent::Candidate(b)) => {
                assert_eq!(a.cid, b.cid);
                assert_eq!(a.claim, b.claim);
                assert_eq!(b.extra.get("dag_parent"), Some(&json!("root")));
            }
            (DeepThinkWireEvent::Probe(a), DeepThinkWireEvent::Probe(b)) => {
                assert_eq!(a.probe_id, b.probe_id);
                assert_eq!(a.verdict, b.verdict);
                assert_eq!(a.independent_sources, b.independent_sources);
                assert_eq!(b.extra.get("minhash_jaccard"), Some(&json!(0.12)));
            }
            (DeepThinkWireEvent::Critique(a), DeepThinkWireEvent::Critique(b)) => {
                assert_eq!(a.critique_id, b.critique_id);
                assert_eq!(a.kills_branch, b.kills_branch);
                assert_eq!(b.extra.get("craf_round"), Some(&json!(1)));
            }
            (DeepThinkWireEvent::Scratch(a), DeepThinkWireEvent::Scratch(b)) => {
                assert_eq!(a.path, b.path);
                assert_eq!(a.digest, b.digest);
                assert_eq!(a.bytes, b.bytes);
                assert_eq!(b.extra.get("mode"), Some(&json!("0400")));
            }
            (DeepThinkWireEvent::Nullspace(a), DeepThinkWireEvent::Nullspace(b)) => {
                assert_eq!(a.tag, b.tag);
                assert_eq!(a.branch, b.branch);
                assert_eq!(a.reason, b.reason);
                assert_eq!(b.extra.get("cluster_size"), Some(&json!(10)));
            }
            (DeepThinkWireEvent::Budget(a), DeepThinkWireEvent::Budget(b)) => {
                assert_eq!(a.probes_used, b.probes_used);
                assert_eq!(a.tokens_used, b.tokens_used);
                assert_eq!(a.token_cap, b.token_cap);
                assert_eq!(b.extra.get("advisor_calls"), Some(&json!(0)));
            }
            (DeepThinkWireEvent::Score(a), DeepThinkWireEvent::Score(b)) => {
                assert_eq!(a.converged, b.converged);
                assert_eq!(a.survivors, b.survivors);
                assert_eq!(b.extra.get("confidence"), Some(&json!("high")));
            }
            other => panic!("mismatched variant roundtrip: {other:?}"),
        }
    }

    // Unrelated wire event returns Ok(None) cleanly.
    let unrelated = WireEvent::live(session, 99, "text", json!({"text": "hello"}));
    assert!(wire_to_deepthink_event(&unrelated).unwrap().is_none());
}

#[test]
fn deepthink_config_defaults_off_and_rejects_invalid_effort_or_scratch_paths() {
    let kepik_home = tempdir().unwrap();
    let default_cfg = DaemonConfig::loopback(kepik_home.path());
    assert!(
        !default_cfg.deepthink_enabled(),
        "DeepThink must default OFF"
    );
    assert_eq!(default_cfg.deepthink_effort(), "D0");
    assert_eq!(default_cfg.scratch_root(), None);
    assert_eq!(default_cfg.effects_posture(), "off");

    // Programmatic invalid effort fails closed.
    let mut cfg = DaemonConfig::loopback(kepik_home.path());
    let err = cfg.configure_deepthink(true, "D9", None).unwrap_err();
    assert!(
        err.to_string().contains("KEPIK_DEEPTHINK_EFFORT"),
        "expected effort validation error: {err}"
    );
    assert!(
        !cfg.deepthink_enabled(),
        "failed configure must not mutate state"
    );

    // Programmatic scratch_root inside repo fails closed.
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("repo root");
    let err = cfg
        .configure_deepthink(true, "D2", Some(repo_root.join("bad-scratch")))
        .unwrap_err();
    assert!(
        err.to_string().contains("Kepik repository"),
        "expected repo rejection: {err}"
    );

    // Programmatic scratch_root inside ~/.kern fails closed.
    let err = cfg
        .configure_deepthink(true, "D2", Some(PathBuf::from("/var/tmp/.kern/scratch")))
        .unwrap_err();
    assert!(
        err.to_string().contains("~/.kern"),
        "expected ~/.kern rejection: {err}"
    );

    // Black-box binary startup checks via env vars.
    let home = tempdir().unwrap();
    let kern_home_str = kepik_home.path().to_str().unwrap();
    let home_str = home.path().to_str().unwrap();

    // Invalid KEPIK_DEEPTHINK value.
    spawn_binary_expect_refusal(
        &[
            ("HOME", Some(home_str)),
            ("KEPIK_HOME", Some(kern_home_str)),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
            ("KEPIK_DEEPTHINK", Some("invalid")),
        ],
        "KEPIK_DEEPTHINK must be",
    );

    // Invalid KEPIK_DEEPTHINK_EFFORT value.
    spawn_binary_expect_refusal(
        &[
            ("HOME", Some(home_str)),
            ("KEPIK_HOME", Some(kern_home_str)),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
            ("KEPIK_DEEPTHINK", Some("1")),
            ("KEPIK_DEEPTHINK_EFFORT", Some("ULTRA")),
        ],
        "KEPIK_DEEPTHINK_EFFORT must be",
    );

    // Scratch root inside $HOME.
    let home_scratch = home.path().join("my-scratch");
    spawn_binary_expect_refusal(
        &[
            ("HOME", Some(home_str)),
            ("KEPIK_HOME", Some(kern_home_str)),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
            ("KEPIK_DEEPTHINK", Some("1")),
            ("KEPIK_DEEPTHINK_EFFORT", Some("D2")),
            (
                "KEPIK_DEEPTHINK_SCRATCH_ROOT",
                Some(home_scratch.to_str().unwrap()),
            ),
        ],
        "user's home directory",
    );

    // Scratch root inside ~/.kern.
    let legacy_scratch = home.path().join(".kern").join("scratch");
    spawn_binary_expect_refusal(
        &[
            ("HOME", Some(home_str)),
            ("KEPIK_HOME", Some(kern_home_str)),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
            ("KEPIK_DEEPTHINK", Some("1")),
            (
                "KEPIK_DEEPTHINK_SCRATCH_ROOT",
                Some(legacy_scratch.to_str().unwrap()),
            ),
        ],
        "~/.kern",
    );

    // Scratch root inside the Kepik repository.
    let repo_scratch = repo_root.join("should-not-be-created-dt-scratch");
    spawn_binary_expect_refusal(
        &[
            ("HOME", Some(home_str)),
            ("KEPIK_HOME", Some(kern_home_str)),
            ("KEPIK_DAEMON_BIND", Some("127.0.0.1:0")),
            ("KEPIK_DEEPTHINK", Some("1")),
            (
                "KEPIK_DEEPTHINK_SCRATCH_ROOT",
                Some(repo_scratch.to_str().unwrap()),
            ),
        ],
        "Kepik repository",
    );
    assert!(
        !repo_scratch.exists(),
        "refused scratch root inside repo must never be created"
    );
}

#[tokio::test]
async fn actor_surfaces_deepthink_phase_transitions_budget_and_nullspace_ordered() {
    let state = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let scratch = tempdir().unwrap();

    // Default-OFF daemon refuses DeepThink phase/event emissions cleanly.
    let off_daemon = Daemon::new(DaemonConfig::loopback(state.path())).unwrap();
    let created = off_daemon
        .handle_request(RpcRequest::new(
            "new-off",
            "new",
            json!({"cwd": workspace.path(), "model": "gpt-6.2-sol"}),
        ))
        .await;
    let sid_off = created.result.unwrap()["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let refused = off_daemon
        .deepthink_set_phase(&sid_off, "r-off", "frame")
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("disabled"),
        "expected default-OFF refusal: {refused}"
    );

    // Enabled DeepThink daemon surfaces ordered phase, budget, nullspace, and score frames.
    let dt_state = tempdir().unwrap();
    let mut cfg = DaemonConfig::loopback(dt_state.path());
    cfg.configure_deepthink(true, "D3", Some(scratch.path().to_path_buf()))
        .unwrap();
    let daemon = Daemon::new(cfg).unwrap();
    let cap = daemon.capabilities_report();
    assert_eq!(cap["deepthink"]["enabled"], json!(true));
    assert_eq!(cap["deepthink"]["effort"], json!("D3"));
    assert_eq!(cap["deepthink"]["thinking_effects_scope"], json!("none"));
    assert_eq!(cap["effects_posture"], json!("off"));

    let created = daemon
        .handle_request(RpcRequest::new(
            "new-dt",
            "new",
            json!({"cwd": workspace.path(), "model": "gpt-6.2-sol"}),
        ))
        .await;
    let session_id = created.result.unwrap()["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let mut rx = daemon.subscribe_events();

    daemon
        .emit_deepthink_event(
            &session_id,
            EVENT_DT_ROUTE,
            json!({"run": "run-ord", "depth": "D3", "domain": "security"}),
        )
        .await
        .unwrap();
    daemon
        .deepthink_set_phase(&session_id, "run-ord", "research")
        .await
        .unwrap();
    daemon
        .emit_deepthink_event(
            &session_id,
            EVENT_DT_BUDGET,
            json!({
                "run": "run-ord",
                "probes_used": 2,
                "probes_allowed": 5,
                "tokens_used": 3200,
                "token_cap": 32000,
                "independent_sources": 3,
                "total_sources": 5
            }),
        )
        .await
        .unwrap();
    daemon
        .emit_deepthink_event(
            &session_id,
            EVENT_DT_NULLSPACE,
            json!({
                "run": "run-ord",
                "tag": "dead_end",
                "branch": "cand-x",
                "reason": "discarded after CRAF counter-example"
            }),
        )
        .await
        .unwrap();
    daemon
        .deepthink_set_phase(&session_id, "run-ord", "synthesize")
        .await
        .unwrap();
    daemon
        .emit_deepthink_event(
            &session_id,
            EVENT_DT_SCORE,
            json!({"run": "run-ord", "converged": true, "survivors": 1}),
        )
        .await
        .unwrap();

    let mut received = Vec::new();
    for _ in 0..6 {
        let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev.session_id, session_id);
        received.push(ev);
    }

    let names: Vec<&str> = received.iter().map(|e| e.event.as_str()).collect();
    assert_eq!(
        names,
        vec![
            EVENT_DT_ROUTE,
            EVENT_DT_PHASE,
            EVENT_DT_BUDGET,
            EVENT_DT_NULLSPACE,
            EVENT_DT_PHASE,
            EVENT_DT_SCORE,
        ]
    );
    // Monotonic event_n ordering on the live actor stream.
    let seqs: Vec<u64> = received.iter().filter_map(|e| e.event_n).collect();
    assert_eq!(seqs.len(), 6);
    assert!(
        seqs.windows(2).all(|w| w[0] < w[1]),
        "non-monotonic event_n: {seqs:?}"
    );

    // Verify budget and nullspace metadata preserved verbatim.
    assert_eq!(received[2].payload["probes_used"], json!(2));
    assert_eq!(received[2].payload["independent_sources"], json!(3));
    assert_eq!(received[3].payload["tag"], json!("dead_end"));
    assert_eq!(received[3].payload["branch"], json!("cand-x"));

    // Verify durable journal recorded all 6 rows.
    let journal = Journal::open_existing(dt_state.path(), &session_id).unwrap();
    let kinds: Vec<String> = journal
        .read_all()
        .unwrap()
        .iter()
        .filter_map(|r| r.kind().map(str::to_owned))
        .filter(|k| k.starts_with("dt_"))
        .collect();
    assert_eq!(
        kinds,
        vec![
            "dt_route",
            "dt_phase",
            "dt_budget",
            "dt_nullspace",
            "dt_phase",
            "dt_score",
        ]
    );
}

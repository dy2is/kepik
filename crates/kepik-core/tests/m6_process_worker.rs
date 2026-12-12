#![cfg(unix)]

//! M6 lane 5: persistent worker protocol framing, capability boundary, and
//! restart policy. All process-backed tests use the passthrough sandbox fixture
//! and real short-lived shells; no network and no host state are touched.

use kepik_core::tools::worker::{
    read_frame, write_frame, WorkerBoundary, WorkerCapability, WorkerConnection, WorkerHealth,
    WorkerProcess, WorkerRequest, WorkerResponse, WorkerResponseKind, WorkerRestartPolicy,
    WorkerSupervisor, MAX_WORKER_FRAME_BYTES,
};
use kepik_core::tools::{NetworkMode, SandboxConfig};
use serde_json::json;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};
use tempfile::tempdir;
use tokio::io::{AsyncWriteExt, DuplexStream};

fn boundary(capabilities: impl IntoIterator<Item = WorkerCapability>) -> WorkerBoundary {
    WorkerBoundary::new(capabilities)
}

fn fixture_sandbox() -> (SandboxConfig, tempfile::TempDir, tempfile::TempDir) {
    let workspace = tempdir().unwrap();
    let kepik_home = tempdir().unwrap();
    let bwrap = kepik_home.path().join("bwrap-fixture");
    fs::write(
        &bwrap,
        b"#!/bin/sh\nwhile [ \"$1\" != \"--\" ]; do shift; done\nshift\nexec \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&bwrap, fs::Permissions::from_mode(0o755)).unwrap();
    let sandbox = SandboxConfig::with_bwrap(
        workspace.path(),
        kepik_home.path(),
        Some(bwrap),
        NetworkMode::Isolated,
    )
    .unwrap();
    (sandbox, workspace, kepik_home)
}

async fn client_server(
    boundary: WorkerBoundary,
) -> (
    WorkerConnection<tokio::io::ReadHalf<DuplexStream>, tokio::io::WriteHalf<DuplexStream>>,
    tokio::io::ReadHalf<DuplexStream>,
    tokio::io::WriteHalf<DuplexStream>,
) {
    let (client, server) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client);
    let (server_read, server_write) = tokio::io::split(server);
    (
        WorkerConnection::new(client_read, client_write, boundary),
        server_read,
        server_write,
    )
}

#[tokio::test]
async fn framed_request_response_correlates_by_id() {
    let (mut connection, mut server_read, mut server_write) =
        client_server(boundary([WorkerCapability::ReadWorkspace])).await;
    let server = tokio::spawn(async move {
        let request: WorkerRequest = read_frame(&mut server_read).await.unwrap();
        assert_eq!(request.id, 41);
        let response = WorkerResponse {
            id: request.id,
            kind: WorkerResponseKind::Result {
                payload: json!({"value": "pong"}),
            },
        };
        write_frame(&mut server_write, &response).await.unwrap();
    });
    let response = connection
        .request(
            &WorkerRequest::call(41, "read", json!({"path": "a.txt"})),
            &[WorkerCapability::ReadWorkspace],
        )
        .await
        .unwrap();
    assert_eq!(response.id, 41);
    assert_eq!(
        response.kind,
        WorkerResponseKind::Result {
            payload: json!({"value": "pong"})
        }
    );
    server.await.unwrap();
}

#[tokio::test]
async fn health_response_is_typed() {
    let (mut connection, mut server_read, mut server_write) = client_server(boundary([])).await;
    let server = tokio::spawn(async move {
        let request: WorkerRequest = read_frame(&mut server_read).await.unwrap();
        let response = WorkerResponse {
            id: request.id,
            kind: WorkerResponseKind::Health {
                health: WorkerHealth::Ready,
            },
        };
        write_frame(&mut server_write, &response).await.unwrap();
    });
    let response = connection
        .request(&WorkerRequest::health(7), &[])
        .await
        .unwrap();
    assert_eq!(
        response.kind,
        WorkerResponseKind::Health {
            health: WorkerHealth::Ready
        }
    );
    server.await.unwrap();
}

#[tokio::test]
async fn mismatched_response_id_is_refused() {
    let (mut connection, mut server_read, mut server_write) = client_server(boundary([])).await;
    let server = tokio::spawn(async move {
        let request: WorkerRequest = read_frame(&mut server_read).await.unwrap();
        let response = WorkerResponse {
            id: request.id + 1,
            kind: WorkerResponseKind::Stopped,
        };
        write_frame(&mut server_write, &response).await.unwrap();
    });
    let error = connection
        .request(&WorkerRequest::health(1), &[])
        .await
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("does not match"));
    server.await.unwrap();
}

#[tokio::test]
async fn zero_and_oversized_frames_fail_closed() {
    let (mut writer, mut reader) = tokio::io::duplex(32);
    writer.write_all(&0u32.to_be_bytes()).await.unwrap();
    let zero = read_frame::<_, WorkerRequest>(&mut reader)
        .await
        .unwrap_err();
    assert_eq!(zero.kind(), std::io::ErrorKind::InvalidData);

    let (mut writer, mut reader) = tokio::io::duplex(32);
    let oversized = u32::try_from(MAX_WORKER_FRAME_BYTES + 1).unwrap();
    writer.write_all(&oversized.to_be_bytes()).await.unwrap();
    let too_big = read_frame::<_, WorkerRequest>(&mut reader)
        .await
        .unwrap_err();
    assert_eq!(too_big.kind(), std::io::ErrorKind::InvalidData);
    assert!(too_big.to_string().contains("exceeds maximum size"));
}

#[tokio::test]
async fn capability_boundary_refuses_before_any_frame_is_written() {
    let (mut connection, _server_read, _server_write) = client_server(boundary([])).await;
    let error = connection
        .request(
            &WorkerRequest::call(1, "fetch", json!({})),
            &[WorkerCapability::Network],
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("Network"));
}

#[test]
fn restart_policy_backs_off_then_exhausts() {
    let policy = WorkerRestartPolicy {
        max_restarts: 3,
        initial_backoff: Duration::from_millis(10),
        max_backoff: Duration::from_millis(25),
    };
    assert_eq!(policy.delay_for_restart(1), Some(Duration::from_millis(10)));
    assert_eq!(policy.delay_for_restart(2), Some(Duration::from_millis(20)));
    assert_eq!(policy.delay_for_restart(3), Some(Duration::from_millis(25)));
    assert_eq!(policy.delay_for_restart(4), None);
    assert_eq!(policy.delay_for_restart(0), None);
}

#[tokio::test]
async fn real_worker_restarts_until_it_stays_alive() {
    let (sandbox, workspace, _kepik_home) = fixture_sandbox();
    let counter = workspace.path().join(".worker-counter");
    let command = "n=$(cat .worker-counter 2>/dev/null || echo 0); \
         n=$((n+1)); printf '%s' \"$n\" > .worker-counter; \
         if [ \"$n\" -lt 3 ]; then exit 1; fi; exec sleep 30";
    let mut supervisor = WorkerSupervisor::new(
        sandbox,
        command,
        NetworkMode::Isolated,
        boundary([WorkerCapability::ReadWorkspace]),
        WorkerRestartPolicy {
            max_restarts: 4,
            initial_backoff: Duration::from_millis(10),
            max_backoff: Duration::from_millis(20),
        },
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        supervisor.ensure_running().await.unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;
        let reached = fs::read_to_string(&counter)
            .ok()
            .is_some_and(|value| value.trim() == "3");
        if reached && supervisor.is_running().await.unwrap() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "worker never reached a stable third attempt"
        );
    }
    assert_eq!(fs::read_to_string(&counter).unwrap().trim(), "3");
    assert!(supervisor.restart_count() >= 2);
    supervisor.shutdown().await;
    assert!(!supervisor.is_running().await.unwrap());
}

#[tokio::test]
async fn worker_process_exposes_a_live_identity() {
    let (sandbox, _workspace, _kepik_home) = fixture_sandbox();
    let mut process =
        WorkerProcess::spawn(&sandbox, "sleep 30", NetworkMode::Isolated, boundary([]))
            .await
            .unwrap();
    assert!(process.id().is_some());
    assert!(process.is_running().await.unwrap());
    process.terminate().await.unwrap();
    assert!(!process.is_running().await.unwrap());
}

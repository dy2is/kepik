//! One session, one private stream. No client can reach this daemon by port.
use super::*;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use tokio::io::AsyncWriteExt;
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio_tungstenite::tungstenite::protocol::Role;
use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        Pipes::GetNamedPipeClientProcessId,
        Threading::{GetProcessId, WaitForSingleObject},
    },
};

const FAILED: &str = "Windows could not verify the administrator daemon for this account.";
const CANCELLED: &str =
    "Administrator request cancelled. Your draft and permissions are unchanged.";

fn check_client(server: &NamedPipeServer, process: &OwnedHandle) -> Result<(), String> {
    let mut client = 0;
    // SAFETY: both handles stay live. The process handle comes directly
    // from ShellExecuteExW and pins the process identifier during pairing.
    let launched = unsafe {
        GetNamedPipeClientProcessId(HANDLE(server.as_raw_handle()), &mut client)
            .map_err(|_| FAILED)?;
        GetProcessId(HANDLE(process.as_raw_handle()))
    };
    verify_process_id(client, launched)
}

fn verify_process_id(client: u32, launched: u32) -> Result<(), String> {
    if launched == 0 {
        return Err("Windows could not read the administrator process ID.".into());
    }
    if client != launched {
        return Err(FAILED.into());
    }
    Ok(())
}

fn launch_payload(cwd: &str, session: &str, control: &str, prefs: LaunchPrefs) -> Value {
    json!({
        "cwd": cwd,
        "session_id": session,
        "control": control,
        "review": prefs.review_enabled,
        "context_spine": prefs.context_spine_enabled,
        "model_compaction": prefs.model_compaction(),
    })
}

pub(super) async fn supervise(
    project: Option<PathBuf>,
    session: String,
    prefs: LaunchPrefs,
    mut queue: mpsc::Receiver<Request>,
    mut stopped: oneshot::Receiver<()>,
    ui: &Desktop,
) -> Result<(), String> {
    let project = project.as_deref().ok_or(FAILED)?;
    let cwd = checked_project(project)?;
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let name = format!(r"\\.\pipe\kepik-session-{}-{nonce}", std::process::id());
    let mut server = ServerOptions::new()
        .first_pipe_instance(true)
        .max_instances(1)
        .reject_remote_clients(true)
        .create(name)
        .map_err(|_| FAILED)?;
    let (respond, receive) = oneshot::channel();
    thread::Builder::new()
        .name("kepik-consent".into())
        .spawn(move || {
            let _ = respond.send(crate::elevation::native::launch(&nonce));
        })
        .map_err(|_| FAILED)?;
    let process = tokio::select! {
        biased;
        _ = &mut stopped => return Ok(()),
        result = receive => result.map_err(|_| FAILED)?.map_err(|e| {
            if e.raw_os_error() == Some(1223) { CANCELLED } else { FAILED }
        })?,
    };
    let control = uuid::Uuid::new_v4().simple().to_string();
    let run = async {
        let connect = async {
            server.connect().await.map_err(|_| FAILED)?;
            check_client(&server, &process)?;
            // Nothing sensitive is sent before the OS identifies the child.
            let payload = serde_json::to_vec(&launch_payload(
                checked_project(project)?,
                &session,
                &control,
                prefs,
            ))
            .map_err(|_| INVALID)?;
            if payload.len() > 131072 {
                return Err(INVALID.into());
            }
            server
                .write_u32(payload.len() as u32)
                .await
                .map_err(|_| FAILED)?;
            server.write_all(&payload).await.map_err(|_| FAILED)?;
            let config = WebSocketConfig::default()
                .max_message_size(Some(32 * 1024 * 1024))
                .max_frame_size(Some(32 * 1024 * 1024));
            let socket = Socket::from_raw_socket(&mut server, Role::Client, Some(config)).await;
            let scope = LaunchScope {
                access: AccessLevel::Machine,
                machine_commands: true,
                full_network: true,
                ..Default::default()
            };
            verify_peer(socket, Some(cwd), &control, scope, true).await
        };
        let mut socket = timeout(Duration::from_secs(25), connect)
            .await
            .map_err(|_| FAILED)??;
        ui.send(Notice::Ready)?;
        // The private pipe takes one client, so a lost stream ends the mode.
        pump(
            &mut socket,
            &mut queue,
            &mut Pending::new(),
            Some(cwd),
            &control,
            ui,
            false,
        )
        .await
        .map_err(String::from)
    };
    let result = tokio::select! {
        biased;
        _ = stopped => Ok(()),
        result = run => result,
    };
    // End the lease before waiting. A pending overlapped read can keep the
    // handle alive after drop until the current-thread runtime polls I/O.
    // The client may already have disconnected on a startup or socket error.
    let _ = server.disconnect();
    drop(server);
    let drain = tokio::task::spawn_blocking(move || {
        // SAFETY: this worker owns the process handle throughout the wait.
        match unsafe { WaitForSingleObject(HANDLE(process.as_raw_handle()), 36_000) } {
            WAIT_OBJECT_0 => Ok(()),
            WAIT_TIMEOUT => Err("The administrator daemon did not stop in time.".to_owned()),
            _ => Err("Windows could not confirm that the administrator daemon stopped.".to_owned()),
        }
    })
    .await
    .map_err(|_| DISCONNECTED)?;
    result.and(drain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_compaction_admin_launch_sends_the_resolved_boolean_independently() {
        for choice in [None, Some(true), Some(false)] {
            let prefs = LaunchPrefs {
                model_compaction_enabled: choice,
                context_spine_enabled: choice.map(|enabled| !enabled),
                ..Default::default()
            };
            let body = launch_payload("project", "test", "pair", prefs);
            assert_eq!(body["model_compaction"], prefs.model_compaction());
            assert_eq!(body["context_spine"], json!(prefs.context_spine_enabled));
        }
    }

    #[test]
    fn administrator_pairing_requires_a_known_matching_process_id() {
        assert!(verify_process_id(42, 42).is_ok());
        for (client, launched) in [(0, 0), (0, 42), (42, 0), (43, 42)] {
            assert!(verify_process_id(client, launched).is_err());
        }
    }
}

//! Windows UAC entry. This process has no listening socket and no reusable
//! endpoint. Its only transport is the requesting Desktop's local pipe.
use kepik_daemon::{Daemon, DaemonConfig};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
use windows_sys::Win32::{
    Foundation::HANDLE,
    Security::{
        EqualSid, GetTokenInformation, TokenElevation, TokenUser, TOKEN_ELEVATION, TOKEN_QUERY,
        TOKEN_USER,
    },
    Storage::FileSystem::SECURITY_IDENTIFICATION,
    System::{
        Pipes::GetNamedPipeServerProcessId,
        Threading::{
            GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
            PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
};

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

fn token(process: HANDLE) -> io::Result<OwnedHandle> {
    let mut handle = std::ptr::null_mut();
    // SAFETY: the OS writes a new token handle on success, owned here once.
    unsafe {
        if OpenProcessToken(process, TOKEN_QUERY, &mut handle) == 0 {
            return Err(denied());
        }
        Ok(OwnedHandle::from_raw_handle(handle))
    }
}

fn user(token: &OwnedHandle) -> io::Result<Vec<usize>> {
    // Word-aligned and larger than TOKEN_USER plus a maximum length SID.
    let mut data = vec![0usize; 128];
    let mut size = 0;
    // SAFETY: the capacity is in bytes. The allocation remains stable while
    // both the header and its SID pointer are used by EqualSid below.
    unsafe {
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            data.as_mut_ptr().cast(),
            std::mem::size_of_val(data.as_slice()) as u32,
            &mut size,
        ) == 0
            || size < size_of::<TOKEN_USER>() as u32
        {
            return Err(denied());
        }
    }
    Ok(data)
}

fn check_owner(pipe: &NamedPipeClient, expected: u32) -> io::Result<()> {
    let mut pid = 0;
    let mut image = vec![0u16; 32768];
    let mut length = image.len() as u32;
    let mut elevation = TOKEN_ELEVATION::default();
    let mut size = 0;
    // SAFETY: all handles remain open for the duration of these queries.
    // The returned process handle is owned, the current process is borrowed.
    unsafe {
        if GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) == 0 || pid != expected {
            return Err(denied());
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return Err(denied());
        }
        let parent = OwnedHandle::from_raw_handle(process);
        if QueryFullProcessImageNameW(parent.as_raw_handle(), 0, image.as_mut_ptr(), &mut length)
            == 0
        {
            return Err(denied());
        }
        let current = token(GetCurrentProcess())?;
        let owner = token(parent.as_raw_handle())?;
        if GetTokenInformation(
            current.as_raw_handle(),
            TokenElevation,
            std::ptr::from_mut(&mut elevation).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        ) == 0
            || size != size_of::<TOKEN_ELEVATION>() as u32
            || elevation.TokenIsElevated == 0
        {
            return Err(denied());
        }
        let a = user(&current)?;
        let b = user(&owner)?;
        if EqualSid(
            (*a.as_ptr().cast::<TOKEN_USER>()).User.Sid,
            (*b.as_ptr().cast::<TOKEN_USER>()).User.Sid,
        ) == 0
        {
            return Err(denied());
        }
    }
    let file = PathBuf::from(String::from_utf16(&image[..length as usize]).map_err(|_| denied())?);
    if file.canonicalize()?
        != std::env::current_exe()?
            .with_file_name("kepik-desktop.exe")
            .canonicalize()?
    {
        return Err(denied());
    }
    Ok(())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Pairing {
    cwd: PathBuf,
    session_id: String,
    control: String,
    review: Option<bool>,
    context_spine: Option<bool>,
    model_compaction: Option<bool>,
}

async fn connect(pid: u32, nonce: &str) -> io::Result<(NamedPipeClient, Pairing)> {
    let name = format!(r"\\.\pipe\kepik-session-{pid}-{nonce}");
    // A standard Desktop may identify the connecting process, never
    // impersonate an elevated token. Tokio always supplies SECURITY_SQOS_PRESENT.
    let mut pipe = ClientOptions::new()
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(name)?;
    check_owner(&pipe, pid)?;
    let size = pipe.read_u32().await? as usize;
    if !(1..=131072).contains(&size) {
        return Err(denied());
    }
    let mut bytes = vec![0; size];
    pipe.read_exact(&mut bytes).await?;
    let request: Pairing = serde_json::from_slice(&bytes)?;
    // Journal::open_existing validates both generated and client-provided
    // session IDs. Fork IDs need not have the same prefix as new sessions.
    if !valid_id(&request.control)
        || !request.cwd.is_absolute()
        || request.cwd.canonicalize()? != request.cwd
        || !request.cwd.is_dir()
    {
        return Err(denied());
    }
    Ok((pipe, request))
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn run() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(2).collect();
    let [owner, nonce] = args.as_slice() else {
        return Err(denied());
    };
    let pid = owner
        .to_str()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|p| *p > 0)
        .ok_or_else(denied)?;
    let nonce = nonce.to_str().filter(|s| valid_id(s)).ok_or_else(denied)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(16)
        .enable_all()
        .build()?;
    let (pipe, pair) = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(12), connect(pid, nonce)).await?
    })?;
    // Only the dedicated process receives this fixed set of grants. Never
    // import an environment map, shell text or arbitrary options from the pipe.
    std::env::set_current_dir(&pair.cwd)?;
    for key in [
        "KEPIK_DESKTOP_CHAT",
        "KEPIK_TOOLS",
        "KEPIK_EFFECTS_WORKSPACE",
        "KEPIK_EFFECTS_POSTURE",
    ] {
        std::env::remove_var(key);
    }
    for (key, value) in [
        ("KEPIK_DESKTOP_PIPE", "1"),
        ("KEPIK_DAEMON_BIND", "127.0.0.1:0"),
        ("KEPIK_UI_CONTROL", pair.control.as_str()),
        ("KEPIK_READ_ONLY_SLICE", "0"),
        ("KEPIK_EFFECTS", "machine"),
        ("KEPIK_EXEC_ROOT", "machine"),
        ("KEPIK_EXEC_NET", "full"),
        ("KEPIK_MCP_STDIO", "0"),
        ("KEPIK_SUBAGENTS", "off"),
        ("KEPIK_MOBILE_PROVIDERS", "0"),
    ] {
        std::env::set_var(key, value);
    }
    for (key, value) in [
        ("KEPIK_REVIEW", pair.review),
        ("KEPIK_CONTEXT_SPINE", pair.context_spine),
        ("KEPIK_MODEL_COMPACTION", pair.model_compaction),
    ] {
        if let Some(value) = value {
            std::env::set_var(key, if value { "1" } else { "0" });
        }
    }
    if pair.review == Some(true) {
        std::env::set_var("KEPIK_REVIEW_MIN_DIFF_LINES", "25");
        std::env::set_var("KEPIK_FRESH_REVIEW", "0");
    }
    let result = runtime.block_on(async {
        let config = DaemonConfig::from_environment()?;
        config.validate_desktop_launch()?;
        Daemon::new(config)?
            .serve_admin_session(pipe, pair.session_id)
            .await
    });
    runtime.shutdown_timeout(Duration::from_secs(2));
    result
}

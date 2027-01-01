//! WSL has no in-process DPAPI. Exchange bytes only over anonymous pipes
//! with the Windows system helper and distinguish rejection from lost IPC.
use super::{io, unavailable, Zeroizing};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const PROGRAM: &str = "/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe";

enum Failure {
    Transport,
    Rejected,
}

fn exchange(script: &str, request: &[u8]) -> Result<Vec<u8>, Failure> {
    let mut child = Command::new(PROGRAM)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            script,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Failure::Transport)?;
    let sent = child
        .stdin
        .take()
        .is_some_and(|mut pipe| pipe.write_all(request).is_ok());
    let output = child.wait_with_output().map_err(|_| Failure::Transport)?;
    let bytes = Zeroizing::new(output.stdout);
    if output.status.code() == Some(2) {
        return Err(Failure::Rejected);
    }
    if !sent || !output.status.success() || bytes.is_empty() {
        return Err(Failure::Transport);
    }
    STANDARD.decode(&*bytes).map_err(|_| Failure::Transport)
}

fn with_transport_retry(
    mut action: impl FnMut() -> Result<Vec<u8>, Failure>,
) -> io::Result<Vec<u8>> {
    match action() {
        Ok(value) => Ok(value),
        Err(Failure::Rejected) => Err(unavailable()),
        // One identical, side-effect-free DPAPI request on broken interop.
        // No vault write has happened yet.
        Err(Failure::Transport) => action().map_err(|_| unavailable()),
    }
}

pub(super) fn present() -> bool {
    Path::new(PROGRAM).is_file()
}

pub(super) fn transform(entropy: &[u8], data: &[u8], protect: bool) -> io::Result<Vec<u8>> {
    if !present() {
        return Err(unavailable());
    }
    let script = r#"$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Security
$entropy=[Convert]::FromBase64String([Console]::ReadLine())
$inputBytes=[Convert]::FromBase64String([Console]::ReadLine())
try {
    $result=[System.Security.Cryptography.ProtectedData]::ACTION($inputBytes,$entropy,[System.Security.Cryptography.DataProtectionScope]::CurrentUser)
} catch { exit 2 }
[Console]::Write([Convert]::ToBase64String($result))"#
        .replace("ACTION", if protect { "Protect" } else { "Unprotect" });
    let mut request = Zeroizing::new(STANDARD.encode(entropy));
    request.push('\n');
    STANDARD.encode_string(data, &mut request);
    request.push('\n');
    with_transport_retry(|| exchange(&script, request.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vault_interop_retries_one_interruption_but_never_a_dpapi_rejection() {
        let mut calls = 0;
        let result = with_transport_retry(|| {
            calls += 1;
            if calls == 1 {
                Err(Failure::Transport)
            } else {
                Ok(vec![42])
            }
        });
        assert_eq!(result.unwrap(), [42]);
        assert_eq!(calls, 2);
        calls = 0;
        assert!(with_transport_retry(|| {
            calls += 1;
            Err(Failure::Transport)
        })
        .is_err());
        assert_eq!(calls, 2);
        calls = 0;
        assert!(with_transport_retry(|| {
            calls += 1;
            Err(Failure::Rejected)
        })
        .is_err());
        assert_eq!(calls, 1);
    }
}

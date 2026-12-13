//! Credentials belong to the daemon. Windows and WSL use Windows DPAPI,
//! scoped to the signed-in user and bound to this state root and slot.
//! Plaintext crosses anonymous pipes only. Never fall back to plaintext files.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{de::DeserializeOwned, Serialize};
use sha2::{Digest, Sha256};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn unavailable() -> io::Error {
    io::Error::other("Windows credential protection unavailable.")
}
fn program() -> io::Result<PathBuf> {
    #[cfg(windows)]
    let path = PathBuf::from(std::env::var_os("SystemRoot").ok_or_else(unavailable)?)
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    #[cfg(not(windows))]
    let path = PathBuf::from("/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe");
    if !path.is_file() {
        return Err(unavailable());
    }
    Ok(path)
}

fn transform(home: &Path, slot: &str, data: &[u8], protect: bool) -> io::Result<Vec<u8>> {
    let canonical = home.canonicalize()?;
    let mut command = Command::new(program()?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let script=r#"$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Security
$entropy=[Convert]::FromBase64String([Console]::ReadLine())
$inputBytes=[Convert]::FromBase64String([Console]::ReadLine())
$result=[System.Security.Cryptography.ProtectedData]::ACTION($inputBytes,$entropy,[System.Security.Cryptography.DataProtectionScope]::CurrentUser)
[Console]::Write([Convert]::ToBase64String($result))"#.replace("ACTION",if protect{"Protect"}else{"Unprotect"});
    let mut child = command
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &script,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| unavailable())?;
    let entropy = Sha256::digest(format!("kepik-v1/{}/{slot}", canonical.display()).as_bytes());
    let mut stdin = child.stdin.take().ok_or_else(unavailable)?;
    let sent = writeln!(
        stdin,
        "{}\n{}",
        STANDARD.encode(entropy),
        STANDARD.encode(data)
    );
    drop(stdin);
    let output = child.wait_with_output().map_err(|_| unavailable())?;
    if sent.is_err() || !output.status.success() || output.stdout.is_empty() {
        return Err(unavailable());
    }
    STANDARD.decode(output.stdout).map_err(|_| unavailable())
}

fn file(home: &Path, slot: &str) -> io::Result<PathBuf> {
    if slot.is_empty() || !slot.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
        return Err(unavailable());
    }
    Ok(home.join(format!("account-{slot}.dpapi")))
}
pub fn exists(home: &Path, slot: &str) -> bool {
    file(home, slot).is_ok_and(|p| p.is_file())
}
pub fn clear(home: &Path, slot: &str) -> io::Result<()> {
    match std::fs::remove_file(file(home, slot)?) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}
pub fn save(home: &Path, slot: &str, value: &impl Serialize) -> io::Result<()> {
    let dest = file(home, slot)?;
    let bytes = transform(home, slot, &serde_json::to_vec(value)?, true)?;
    let tmp = home.join(format!(".vault-{}.tmp", uuid::Uuid::new_v4()));
    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut f = options.open(&tmp)?;
    f.write_all(&bytes)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(tmp, dest)
}
pub fn load<T: DeserializeOwned>(home: &Path, slot: &str) -> io::Result<T> {
    let path = file(home, slot)?;
    if std::fs::symlink_metadata(&path)?.len() > 1024 * 1024 {
        return Err(unavailable());
    }
    let bytes = transform(home, slot, &std::fs::read(path)?, false)?;
    serde_json::from_slice(&bytes).map_err(|_| unavailable())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires Windows DPAPI or WSL interop"]
    fn vault_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let value = "synthetic-value-for-kepik-tests";
        save(home, "one", &value).unwrap();
        let bytes = std::fs::read(file(home, "one").unwrap()).unwrap();
        assert!(!bytes.windows(value.len()).any(|w| w == value.as_bytes()));
        assert_eq!(load::<String>(home, "one").unwrap(), value);
        std::fs::write(file(home, "two").unwrap(), bytes).unwrap();
        assert!(load::<String>(home, "two").is_err());
        clear(home, "one").unwrap();
        assert!(!exists(home, "one"));
        assert!(file(home, "../other").is_err());
    }
}

//! Credentials belong to the daemon. Windows and WSL use Windows DPAPI,
//! scoped to the signed-in user and bound to this state root and slot.
//! Windows uses DPAPI in-process. WSL uses a private interop pipe. Never
//! fall back to plaintext files or a different account or machine scope.
use serde::{de::DeserializeOwned, Serialize};
use sha2::{Digest, Sha256};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

#[cfg(not(windows))]
mod interop;
#[cfg(windows)]
mod native;
#[cfg(all(test, not(windows)))]
mod stand_in;

fn unavailable() -> io::Error {
    io::Error::other("Windows credential protection unavailable.")
}

fn transform(home: &Path, slot: &str, data: &[u8], protect: bool) -> io::Result<Vec<u8>> {
    let canonical = home.canonicalize()?;
    // Preserve the v1 Windows and WSL bindings byte-for-byte.
    let entropy = Sha256::digest(format!("kepik-v1/{}/{slot}", canonical.display()).as_bytes());
    #[cfg(windows)]
    return native::transform(&entropy, data, protect);
    #[cfg(all(test, not(windows)))]
    if !interop::present() {
        // A plain Linux test runner has no DPAPI. Never compiled into a product.
        return stand_in::transform(&entropy, data, protect);
    }
    #[cfg(not(windows))]
    interop::transform(&entropy, data, protect)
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

/// Serialize updates across launchers, including the complete refresh-token
/// exchange. The separate lock survives an atomic replacement of the vault.
pub fn try_lock(home: &Path, slot: &str) -> io::Result<std::fs::File> {
    let path = file(home, slot)?.with_extension("lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    lock.try_lock().map_err(|_| {
        io::Error::other("Another account update is in progress. Try again shortly.")
    })?;
    Ok(lock)
}

/// Acquire the per-slot vault lock with a short bounded retry so brief
/// background writes (such as model-card enrichment) do not fail concurrent
/// user account updates while still failing promptly on real long-held locks.
pub fn try_lock_bounded(
    home: &Path,
    slot: &str,
    timeout: std::time::Duration,
) -> io::Result<std::fs::File> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match try_lock(home, slot) {
            Ok(guard) => return Ok(guard),
            Err(err) => {
                if std::time::Instant::now() >= deadline {
                    return Err(err);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }
}

/// Check a sign-out lease without creating a marker for every dispatch.
/// The marker contains no data. An abandoned file holds no OS lock.
pub fn ensure_idle(home: &Path, slot: &str) -> io::Result<()> {
    let path = file(home, slot)?.with_extension("lock");
    let lock = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    lock.try_lock_shared()
        .map_err(|_| io::Error::other("This account is signing out."))
}

const MAX_BYTES: u64 = 1024 * 1024;
fn ciphertext(home: &Path, slot: &str) -> io::Result<Vec<u8>> {
    let path = file(home, slot)?;
    let meta = std::fs::symlink_metadata(&path)?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return Err(unavailable());
    }
    std::fs::read(path)
}

/// A cheap change detector over encrypted bytes only. Never fingerprint
/// credentials or run DPAPI for an unchanged slot on the turn path.
pub fn revision(home: &Path, slot: &str) -> io::Result<Option<[u8; 32]>> {
    match ciphertext(home, slot) {
        Ok(bytes) => Ok(Some(Sha256::digest(&bytes).into())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
pub fn clear(home: &Path, slot: &str) -> io::Result<()> {
    match std::fs::remove_file(file(home, slot)?) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}
pub fn save(home: &Path, slot: &str, value: &impl Serialize) -> io::Result<()> {
    let dest = file(home, slot)?;
    let plain = Zeroizing::new(serde_json::to_vec(value)?);
    let bytes = transform(home, slot, &plain, true)?;
    drop(plain);
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Account vault is full.",
        ));
    }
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
    let bytes = Zeroizing::new(transform(home, slot, &ciphertext(home, slot)?, false)?);
    serde_json::from_slice(&bytes).map_err(|_| unavailable())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(windows))]
    #[test]
    fn the_stand_in_hides_the_value_and_refuses_another_binding_or_a_changed_byte() {
        let secret = b"synthetic-value-for-kepik-tests-longer-than-one-block";
        let sealed = stand_in::transform(b"home/one", secret, true).unwrap();
        assert!(!sealed
            .windows(8)
            .any(|part| secret.windows(8).any(|s| s == part)));
        assert_ne!(
            sealed,
            stand_in::transform(b"home/one", secret, true).unwrap()
        );
        assert_eq!(
            stand_in::transform(b"home/one", &sealed, false).unwrap(),
            secret
        );
        assert!(stand_in::transform(b"home/two", &sealed, false).is_err());
        let mut changed = sealed;
        *changed.last_mut().unwrap() ^= 1;
        assert!(stand_in::transform(b"home/one", &changed, false).is_err());
    }

    #[test]
    #[ignore = "requires Windows DPAPI or WSL interop"]
    fn vault_roundtrip() {
        #[cfg(not(windows))]
        assert!(interop::present(), "this test needs the real DPAPI");
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let value = "synthetic-value-for-kepik-tests";
        save(home, "one", &value).unwrap();
        let bytes = std::fs::read(file(home, "one").unwrap()).unwrap();
        assert!(!bytes.windows(value.len()).any(|w| w == value.as_bytes()));
        assert_eq!(load::<String>(home, "one").unwrap(), value);
        std::fs::write(file(home, "two").unwrap(), bytes).unwrap();
        assert!(load::<String>(home, "two").is_err());
        let other = tempfile::tempdir().unwrap();
        std::fs::copy(
            file(home, "one").unwrap(),
            file(other.path(), "one").unwrap(),
        )
        .unwrap();
        assert!(load::<String>(other.path(), "one").is_err());
        clear(home, "one").unwrap();
        assert!(!exists(home, "one"));
        assert!(file(home, "../other").is_err());
    }
}

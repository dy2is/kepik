use super::{client, version, Asset, Release, REPO};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
    process::Command,
};

const FILES: [&str; 5] = [
    "KepikSetup.exe",
    "kepik-desktop.exe",
    "kepik-daemon.exe",
    "kepik.exe",
    "kepik-tui.exe",
];
const PIN: Option<&str> = option_env!("KEPIK_RELEASE_CERT_SHA256");

fn valid_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn trusted_build() -> bool {
    cfg!(windows) && PIN.is_some_and(valid_hex)
}

fn verify(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    if let Some(pin) = PIN.filter(|s| valid_hex(s)) {
        return crate::signature::verify(path, pin);
    }
    let _ = path;
    Err(io::ErrorKind::PermissionDenied.into())
}

fn artifact(assets: &[Asset], name: &str) -> io::Result<(u64, String)> {
    let mut found = assets.iter().filter(|a| a.name == name);
    let entry = found.next().ok_or(io::ErrorKind::NotFound)?;
    if found.next().is_some()
        || entry.state != "uploaded"
        || !(1..=256 * 1024 * 1024).contains(&entry.size)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let hash = entry
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|d| valid_hex(d))
        .ok_or(io::ErrorKind::InvalidData)?;
    Ok((entry.size, hash.to_ascii_lowercase()))
}

fn copy_checked(
    mut input: impl Read,
    mut output: impl Write,
    size: u64,
    digest: &str,
    mut tick: impl FnMut(u64) -> io::Result<()>,
) -> io::Result<()> {
    let mut hash = Sha256::new();
    let mut bytes = 0;
    let mut chunk = [0; 65536];
    loop {
        let n = input.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        if bytes > size {
            return Err(io::ErrorKind::InvalidData.into());
        }
        hash.update(&chunk[..n]);
        output.write_all(&chunk[..n])?;
        tick(bytes)?;
    }
    if bytes != size || format!("{:x}", hash.finalize()) != digest {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

pub struct Prepared {
    directory: tempfile::TempDir,
    version: semver::Version,
}

impl Prepared {
    /// Called only following an explicit user action. Pass a path as a single
    /// argument and never interpolate release metadata into commands.
    pub fn start(self, target: &Path, apply_on_exit: bool) -> io::Result<()> {
        let path = self.directory.path().join(FILES[0]);
        verify(&path)?;
        if apply_on_exit && self.version <= version() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Command::new(&path)
            .current_dir(self.directory.path())
            .arg(if apply_on_exit {
                "--update-existing"
            } else {
                "--destination"
            })
            .arg(target)
            .arg(version().to_string())
            .spawn()?;
        // Setup must be able to read its own sibling files after this process exits.
        let _ = self.directory.keep();
        Ok(())
    }
}

/// Never permit the one-click path to become a first install or a downgrade.
pub fn validate_upgrade(target: &Path, previous: &str) -> io::Result<()> {
    let old = semver::Version::parse(previous).map_err(io::Error::other)?;
    if old >= version() || !trusted_build() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    verify(&std::env::current_exe()?)?;
    for name in &FILES[1..3] {
        verify(&target.join(name))?;
    }
    Ok(())
}

pub fn acquire(
    release: &Release,
    mut progress: impl FnMut(f32) -> io::Result<()>,
) -> io::Result<Prepared> {
    if !trusted_build() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let entries = FILES
        .iter()
        .map(|name| artifact(&release.assets, name))
        .collect::<io::Result<Vec<_>>>()?;
    let total = entries.iter().map(|(n, _)| n).sum::<u64>();
    let directory = tempfile::Builder::new().prefix("KepikUpdate-").tempdir()?;
    let app = directory.path().join("app");
    fs::create_dir(&app)?;
    let http = client(120)?;
    let mut completed = 0;
    for (name, (size, digest)) in FILES.into_iter().zip(entries) {
        let dir = if name == FILES[0] {
            directory.path()
        } else {
            &app
        };
        let path = dir.join(name);
        let url = format!("{REPO}/releases/download/{}/{name}", release.tag());
        let reply = http.get(url).send().map_err(io::Error::other)?;
        if !reply.status().is_success() {
            return Err(io::Error::other(reply.status().to_string()));
        }
        let mut file = File::create_new(&path)?;
        copy_checked(reply, &mut file, size, &digest, |n| {
            progress((completed + n) as f32 / total as f32)
        })?;
        file.sync_all()?;
        drop(file);
        verify(&path)?;
        completed += size;
    }
    Ok(Prepared {
        directory,
        version: release.version.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_asset_bytes_and_metadata_are_required() {
        let bytes = b"fixture";
        let hash = format!("{:x}", Sha256::digest(bytes));
        let asset = Asset {
            name: FILES[0].into(),
            state: "uploaded".into(),
            size: 7,
            digest: Some(format!("sha256:{hash}")),
        };
        assert_eq!(
            artifact(std::slice::from_ref(&asset), FILES[0]).unwrap().0,
            7
        );
        assert!(artifact(&[asset.clone(), asset.clone()], FILES[0]).is_err());
        assert!(artifact(
            &[Asset {
                digest: None,
                ..asset
            }],
            FILES[0]
        )
        .is_err());
        for body in ["fixture", "fixturE", "fixtur", "fixtures"] {
            let mut out = Vec::new();
            assert_eq!(
                copy_checked(body.as_bytes(), &mut out, 7, &hash, |_| Ok(())).is_ok(),
                body == "fixture"
            );
        }
    }

    #[test]
    fn unpinned_builds_never_stage_or_execute() {
        if PIN.is_none() {
            let release = Release {
                version: version(),
                assets: vec![],
            };
            assert!(
                matches!(acquire(&release, |_| Ok(())),Err(e) if e.kind()==io::ErrorKind::PermissionDenied)
            );
        }
    }
}

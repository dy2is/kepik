use super::{
    build_version, check_response, client, compare_version_to_current, compare_versions,
    current_preview_build, send_error, version, Asset, Release, ReleaseChannel, REPO,
};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
    process::Command,
};

mod manifest;

const MAX_ASSET_SIZE: u64 = 256 * 1024 * 1024;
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

/// Returns true on Windows builds compiled with a pinned release signing certificate.
pub fn trusted_build() -> bool {
    cfg!(windows) && PIN.is_some_and(valid_hex)
}

/// Returns true when in-app download and installer handoff are supported (Windows
/// signed releases and SHA-256-verified preview builds).
pub fn can_in_app_update() -> bool {
    cfg!(windows)
}

fn verify(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    if let Some(pin) = PIN.filter(|s| valid_hex(s)) {
        return crate::signature::verify(path, pin);
    }
    let _ = path;
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Authenticode verification unavailable: release signing certificate pin is not configured",
    ))
}

fn artifact(assets: &[Asset], name: &str) -> io::Result<(u64, String)> {
    let mut found = assets.iter().filter(|a| a.name == name);
    let entry = found.next().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("Release is missing required asset {name}"),
        )
    })?;
    if found.next().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Release contains duplicate asset entry for {name}"),
        ));
    }
    if entry.state != "uploaded" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Release asset {name} is not uploaded (state: {})",
                entry.state
            ),
        ));
    }
    if !(1..=MAX_ASSET_SIZE).contains(&entry.size) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Release asset {name} has invalid size {} bytes", entry.size),
        ));
    }
    let hash = entry
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|d| valid_hex(d))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Release asset {name} is missing a valid SHA-256 digest"),
            )
        })?;
    Ok((entry.size, hash.to_ascii_lowercase()))
}

fn validate_assets(assets: &[Asset]) -> io::Result<Vec<(u64, String)>> {
    FILES
        .iter()
        .map(|name| artifact(assets, name))
        .collect::<io::Result<Vec<_>>>()
}

fn copy_checked(
    mut input: impl Read,
    mut output: impl Write,
    size: u64,
    digest: &str,
    name: &str,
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
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Downloaded {name} exceeded expected size of {size} bytes"),
            ));
        }
        hash.update(&chunk[..n]);
        output.write_all(&chunk[..n])?;
        tick(bytes)?;
    }
    if bytes != size {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            format!("Downloaded {name} size mismatch: expected {size} bytes, got {bytes} bytes"),
        ));
    }
    let actual = format!("{:x}", hash.finalize());
    if actual != digest {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("SHA-256 digest mismatch for {name}: expected {digest}, got {actual}"),
        ));
    }
    Ok(())
}

fn verify_file_sha256(path: &Path, size: u64, digest: &str, name: &str) -> io::Result<()> {
    let file = File::open(path)?;
    copy_checked(file, io::sink(), size, digest, name, |_| Ok(()))
}

fn parse_preview_build_meta(version: &semver::Version) -> io::Result<Option<u64>> {
    if version.build.is_empty() {
        return Ok(None);
    }
    let Some(rest) = version.build.as_str().strip_prefix("preview.") else {
        return Ok(None);
    };
    let build = rest
        .parse::<u64>()
        .ok()
        .filter(|&n| n > 0 && n.to_string() == rest)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Invalid preview build metadata in version {version}"),
            )
        })?;
    Ok(Some(build))
}

fn check_upgrade_version(
    previous: &str,
    current_version: &semver::Version,
    current_preview: Option<u64>,
) -> io::Result<()> {
    let old = semver::Version::parse(previous).map_err(|err| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Invalid previous version '{previous}': {err}"),
        )
    })?;
    let old_preview = parse_preview_build_meta(&old)?;
    let channel = if current_preview.is_some() || old_preview.is_some() {
        ReleaseChannel::Preview
    } else {
        ReleaseChannel::Stable
    };
    if compare_versions(channel, &old, old_preview, current_version, current_preview)
        != std::cmp::Ordering::Less
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Refusing downgrade or same-version upgrade from {previous}"),
        ));
    }
    Ok(())
}

/// Staged and verified update payload ready to launch `KepikSetup.exe`.
pub struct Prepared {
    directory: tempfile::TempDir,
    channel: ReleaseChannel,
    version: semver::Version,
    preview_build: Option<u64>,
    setup_size: u64,
    setup_digest: String,
}

impl Prepared {
    fn is_newer(&self) -> bool {
        compare_version_to_current(self.channel, &self.version, self.preview_build).is_gt()
    }

    fn command_args(&self, target: &Path, apply_on_exit: bool) -> Vec<OsString> {
        let mut args = vec![
            OsString::from(if apply_on_exit {
                "--update-existing"
            } else {
                "--destination"
            }),
            target.as_os_str().to_owned(),
            OsString::from(build_version()),
        ];
        if apply_on_exit {
            args.push(OsString::from("--relaunch"));
        }
        args
    }

    /// Called only following an explicit user action. Pass a path as a single
    /// argument and never interpolate release metadata into commands.
    pub fn start(self, target: &Path, apply_on_exit: bool) -> io::Result<()> {
        if !can_in_app_update() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "In-app updates are only supported on Windows",
            ));
        }
        if apply_on_exit && !self.is_newer() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Refusing to apply an update that is not newer than the current version",
            ));
        }
        let path = self.directory.path().join(FILES[0]);
        if trusted_build() {
            verify(&path)?;
        } else {
            verify_file_sha256(&path, self.setup_size, &self.setup_digest, FILES[0])?;
        }
        Command::new(&path)
            .current_dir(self.directory.path())
            .args(self.command_args(target, apply_on_exit))
            .spawn()?;
        // Setup must be able to read its own sibling files after this process exits.
        let _ = self.directory.keep();
        Ok(())
    }
}

/// Never permit the one-click path to become a first install or a downgrade.
pub fn validate_upgrade(target: &Path, previous: &str) -> io::Result<()> {
    if !can_in_app_update() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "In-app upgrades are only supported on Windows",
        ));
    }
    check_upgrade_version(previous, &version(), current_preview_build())?;
    if trusted_build() {
        verify(&std::env::current_exe()?)?;
        for name in &FILES[1..3] {
            verify(&target.join(name))?;
        }
    } else {
        for name in &FILES[1..3] {
            let path = target.join(name);
            if !path.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("Target installation is missing {}", path.display()),
                ));
            }
        }
    }
    Ok(())
}

/// Downloads and verifies every required release asset into a temporary staging
/// directory. Verifies exact byte size + SHA-256 on all builds, and additionally
/// enforces Authenticode + pinned leaf certificate when `trusted_build()` is true.
pub fn acquire(
    release: &Release,
    mut progress: impl FnMut(f32) -> io::Result<()>,
) -> io::Result<Prepared> {
    if !can_in_app_update() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "In-app updates are only supported on Windows",
        ));
    }
    let http = client(120)?;
    let entries = manifest::resolve(release, |tag| manifest::fetch(&http, tag))?;
    let total: Option<u64> = entries.iter().map(|entry| entry.size).sum();
    let mut setup = None;
    let directory = tempfile::Builder::new().prefix("KepikUpdate-").tempdir()?;
    let app = directory.path().join("app");
    fs::create_dir(&app)?;
    let mut completed = 0;
    for (index, (name, entry)) in FILES.into_iter().zip(entries).enumerate() {
        let dir = if name == FILES[0] {
            directory.path()
        } else {
            &app
        };
        let path = dir.join(name);
        let url = format!("{REPO}/releases/download/{}/{name}", release.tag());
        let reply = http.get(url).send().map_err(send_error)?;
        let reply = check_response(reply, &format!("Downloading {name}"))?;
        let size = match entry.size {
            Some(size) => size,
            None => manifest::content_length(reply.headers(), name)?,
        };
        let mut file = File::create_new(&path)?;
        copy_checked(reply, &mut file, size, &entry.digest, name, |n| {
            progress(match total {
                Some(total) => (completed + n) as f32 / total as f32,
                // SHA256SUMS has no sizes. Give each file an equal share.
                None => (index as f32 + n as f32 / size as f32) / FILES.len() as f32,
            })
        })?;
        file.sync_all()?;
        drop(file);
        if trusted_build() {
            verify(&path)?;
        }
        if name == FILES[0] {
            setup = Some((size, entry.digest));
        }
        completed += size;
    }
    let (setup_size, setup_digest) = setup.expect("validated manifest includes setup");
    Ok(Prepared {
        directory,
        channel: release.channel,
        version: release.version.clone(),
        preview_build: release.preview_build,
        setup_size,
        setup_digest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn valid_asset(name: &str, bytes: &[u8]) -> Asset {
        Asset {
            name: name.into(),
            state: "uploaded".into(),
            size: bytes.len() as u64,
            digest: Some(format!("sha256:{:x}", Sha256::digest(bytes))),
        }
    }

    #[test]
    fn exact_asset_bytes_and_metadata_are_required() {
        let bytes = b"fixture";
        let hash = format!("{:x}", Sha256::digest(bytes));
        let asset = valid_asset(FILES[0], bytes);
        assert_eq!(
            artifact(std::slice::from_ref(&asset), FILES[0]).unwrap().0,
            7
        );
        assert!(artifact(&[asset.clone(), asset.clone()], FILES[0]).is_err());
        assert!(artifact(
            &[Asset {
                digest: None,
                ..asset.clone()
            }],
            FILES[0]
        )
        .is_err());
        assert!(artifact(
            &[Asset {
                state: "starter".into(),
                ..asset.clone()
            }],
            FILES[0]
        )
        .is_err());
        assert!(artifact(
            &[Asset {
                size: 0,
                ..asset.clone()
            }],
            FILES[0]
        )
        .is_err());
        assert!(artifact(
            &[Asset {
                size: 256 * 1024 * 1024 + 1,
                ..asset
            }],
            FILES[0]
        )
        .is_err());

        for body in ["fixture", "fixturE", "fixtur", "fixtures"] {
            let mut out = Vec::new();
            let result = copy_checked(body.as_bytes(), &mut out, 7, &hash, FILES[0], |_| Ok(()));
            assert_eq!(result.is_ok(), body == "fixture");
            if body == "fixturE" {
                assert!(result.unwrap_err().to_string().contains("SHA-256"));
            } else if body == "fixtur" {
                let err = result.unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
            } else if body == "fixtures" {
                assert!(result.unwrap_err().to_string().contains("exceeded"));
            }
        }
    }

    #[test]
    fn validate_assets_requires_exact_five_files_with_sha256() {
        let mut assets: Vec<Asset> = FILES.iter().map(|n| valid_asset(n, b"MZ")).collect();
        assets.push(valid_asset("Kepik-windows-x64.zip", b"PK"));
        assert_eq!(validate_assets(&assets).unwrap().len(), FILES.len());

        // Dropping any required file fails with NotFound naming the missing asset.
        let partial = assets[1..].to_vec();
        let err = validate_assets(&partial).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(err.to_string().contains(FILES[0]));
    }

    #[test]
    fn verify_file_sha256_detects_tampering() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILES[0]);
        let payload = b"MZ preview setup fixture";
        fs::write(&path, payload).unwrap();
        let digest = format!("{:x}", Sha256::digest(payload));
        verify_file_sha256(&path, payload.len() as u64, &digest, FILES[0]).unwrap();

        fs::write(&path, b"MZ tampered setup fixture").unwrap();
        let err = verify_file_sha256(&path, payload.len() as u64, &digest, FILES[0]).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn prepared_command_args_and_preview_upgrade_checks() {
        let dir = tempfile::tempdir().unwrap();
        let current = version();
        let prepared = Prepared {
            directory: dir,
            channel: ReleaseChannel::Preview,
            version: semver::Version::new(current.major, current.minor, current.patch + 1),
            preview_build: Some(21),
            setup_size: 2,
            setup_digest: "0".repeat(64),
        };
        assert!(prepared.is_newer());
        let target = Path::new("C:/Users/Test/AppData/Local/Kepik");
        assert_eq!(
            prepared.command_args(target, true),
            vec![
                OsString::from("--update-existing"),
                target.as_os_str().to_owned(),
                OsString::from(build_version()),
                OsString::from("--relaunch"),
            ]
        );
        assert_eq!(
            prepared.command_args(target, false),
            vec![
                OsString::from("--destination"),
                target.as_os_str().to_owned(),
                OsString::from(build_version()),
            ]
        );
    }

    #[test]
    fn check_upgrade_version_handles_preview_builds_and_blocks_downgrades() {
        let v060 = semver::Version::new(0, 6, 0);
        // 0.6.0+preview.20 -> 0.6.0+preview.21 allowed
        check_upgrade_version("0.6.0+preview.20", &v060, Some(21)).unwrap();
        // Local dev 0.6.0 -> 0.6.0+preview.21 allowed
        check_upgrade_version("0.6.0", &v060, Some(21)).unwrap();
        // Same build or downgrade rejected
        assert!(check_upgrade_version("0.6.0+preview.21", &v060, Some(21)).is_err());
        assert!(check_upgrade_version("0.6.0+preview.22", &v060, Some(21)).is_err());
        assert!(check_upgrade_version("0.7.0", &v060, Some(21)).is_err());
        // Malformed preview build rejected
        assert!(check_upgrade_version("0.6.0+preview.0", &v060, Some(21)).is_err());
    }

    #[test]
    fn can_in_app_update_matches_platform_and_verify_requires_pin() {
        assert_eq!(can_in_app_update(), cfg!(windows));
        if PIN.is_none() {
            assert!(!trusted_build());
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(FILES[0]);
            fs::write(&path, b"MZ").unwrap();
            assert_eq!(
                verify(&path).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
    }
}

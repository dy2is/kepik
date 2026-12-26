use super::*;
use std::path::PathBuf;

struct Fixture {
    _root: tempfile::TempDir,
    source: PathBuf,
    target: PathBuf,
    hash: String,
}

const CONTENT: &[u8] = b"MZoffline fixture";

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("app");
        let target = root.path().join("installed");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&target).unwrap();
        for name in NAMES {
            fs::write(source.join(name), CONTENT).unwrap();
        }
        Self {
            _root: root,
            source,
            target,
            hash: format!("{:x}", Sha256::digest(CONTENT)),
        }
    }

    fn pins(&self) -> [(u64, &str); NAMES.len()] {
        [(CONTENT.len() as u64, &self.hash); NAMES.len()]
    }

    fn apply(&self, expected: Mode) -> io::Result<()> {
        Package(&self.pins()).apply(&self.source, &self.target, expected, |_| {})
    }

    fn inspect(&self) -> io::Result<Mode> {
        Package(&self.pins()).inspect(&self.target)
    }
}

#[test]
fn fresh_current_update_repair_preserves_unrelated_files() {
    let f = Fixture::new();
    fs::remove_dir(&f.target).unwrap();
    assert_eq!(f.inspect().unwrap(), Mode::Install);
    let mut progress = Vec::new();
    Package(&f.pins())
        .apply(&f.source, &f.target, Mode::Install, |p| progress.push(p))
        .unwrap();
    assert_eq!(progress.first(), Some(&0.0));
    assert_eq!(progress.last(), Some(&1.0));
    assert!(progress.len() > 2 && progress.windows(2).all(|p| p[0] < p[1]));
    assert_eq!(f.inspect().unwrap(), Mode::Current);
    let data = f.target.join("notes.txt");
    fs::write(&data, b"preserve").unwrap();
    fs::write(f.target.join(MARKER), "0.0.1").unwrap();
    assert_eq!(f.inspect().unwrap(), Mode::Update);
    f.apply(Mode::Update).unwrap();
    assert_eq!(
        fs::read_to_string(f.target.join(MARKER)).unwrap().trim(),
        VERSION
    );
    fs::remove_file(f.target.join(NAMES[1])).unwrap();
    assert_eq!(f.inspect().unwrap(), Mode::Repair);
    f.apply(Mode::Repair).unwrap();
    assert_eq!(f.inspect().unwrap(), Mode::Current);
    assert_eq!(fs::read(data).unwrap(), b"preserve");
}

#[test]
fn detects_manual_installs_and_refuses_stale_confirmation() {
    let f = Fixture::new();
    fs::write(f.target.join(NAMES[1]), b"partial").unwrap();
    assert_eq!(f.inspect().unwrap(), Mode::Repair);
    fs::write(f.target.join(NAMES[2]), b"manual").unwrap();
    assert_eq!(f.inspect().unwrap(), Mode::Update);
    assert_eq!(
        f.apply(Mode::Install).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(fs::read(f.target.join(NAMES[2])).unwrap(), b"manual");
    f.apply(Mode::Update).unwrap();
    fs::remove_file(f.target.join(MARKER)).unwrap();
    assert_eq!(f.inspect().unwrap(), Mode::Current);
}

#[test]
fn rejects_missing_package_newer_and_malformed_versions() {
    let f = Fixture::new();
    assert_eq!(
        Package(&[]).verify(&f.source).unwrap_err().kind(),
        ErrorKind::NotFound
    );
    for marker in ["99999.0.0", "corrupt"] {
        fs::write(f.target.join(MARKER), marker).unwrap();
        assert_eq!(
            newer_version(&f.inspect().unwrap_err()),
            marker != "corrupt"
        );
        assert_eq!(f.inspect().unwrap_err().kind(), ErrorKind::InvalidData);
        assert_eq!(
            f.apply(Mode::Update).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(fs::read_to_string(f.target.join(MARKER)).unwrap(), marker);
    }
}

#[test]
fn same_length_tampering_in_last_file_never_replaces_any_executable() {
    let f = Fixture::new();
    let desktop = f.target.join(NAMES[0]);
    fs::write(&desktop, b"previous").unwrap();
    let mut tampered = CONTENT.to_vec();
    tampered[3] ^= 1;
    fs::write(f.source.join(NAMES[3]), tampered).unwrap();
    assert_eq!(
        f.apply(Mode::Update).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(fs::read(desktop).unwrap(), b"previous");
    for name in [NAMES[1], NAMES[2], NAMES[3], MARKER] {
        assert!(!f.target.join(name).exists());
    }
}

#[test]
fn failed_publish_restores_existing_files_and_removes_new_ones() {
    let f = Fixture::new();
    let desktop = f.target.join(NAMES[0]);
    fs::write(&desktop, b"previous").unwrap();
    fs::write(f.target.join(MARKER), "0.0.1").unwrap();
    let stage = tempfile::tempdir_in(&f.target).unwrap();
    // Force a real filesystem error after two successful moves.
    for name in &NAMES[..2] {
        fs::write(stage.path().join(name), CONTENT).unwrap();
    }
    assert_eq!(
        publish(stage, &f.target).unwrap_err().kind(),
        ErrorKind::NotFound
    );
    assert_eq!(fs::read(desktop).unwrap(), b"previous");
    assert_eq!(fs::read(f.target.join(MARKER)).unwrap(), b"0.0.1");
    assert!(!f.target.join(NAMES[1]).exists());
}

#[test]
fn setup_lock_excludes_a_second_writer() {
    let f = Fixture::new();
    let guard = acquire_lock(&f.target).unwrap();
    assert_eq!(
        f.apply(Mode::Install).unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
    assert!(!f.target.join(NAMES[0]).exists());
    drop(guard);
    f.apply(Mode::Install).unwrap();
}

#[test]
fn no_legacy_or_parent_traversal() {
    let f = Fixture::new();
    for suffix in [".KeRn/app", "../elsewhere"] {
        assert_eq!(
            check_directory(&f.target.join(suffix)).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }
}

#[cfg(unix)]
#[test]
fn rejects_symlinked_parents_payloads_and_destinations() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let alias = f.target.join("alias");
    symlink(&f.source, &alias).unwrap();
    assert_eq!(
        check_directory(&alias.join("nested")).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    for name in [LOCK, MARKER, NAMES[0]] {
        let path = f.target.join(name);
        symlink(f.source.join(NAMES[0]), &path).unwrap();
        assert_eq!(
            f.apply(Mode::Install).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        fs::remove_file(path).unwrap();
    }
    fs::remove_file(f.source.join(NAMES[1])).unwrap();
    symlink(f.source.join(NAMES[0]), f.source.join(NAMES[1])).unwrap();
    assert_eq!(
        f.apply(Mode::Install).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
}

#[cfg(windows)]
#[test]
fn locked_windows_binary_rolls_back_earlier_moves() {
    use std::os::windows::fs::OpenOptionsExt;
    let f = Fixture::new();
    fs::write(f.target.join(NAMES[0]), b"previous").unwrap();
    let locked = f.target.join(NAMES[1]);
    fs::write(&locked, b"busy").unwrap();
    let _hold = OpenOptions::new()
        .read(true)
        .share_mode(1 | 4) // Permit rename, deny write.
        .open(&locked)
        .unwrap();
    assert!(f.apply(Mode::Update).is_err());
    assert_eq!(fs::read(f.target.join(NAMES[0])).unwrap(), b"previous");
    assert_eq!(fs::read(locked).unwrap(), b"busy");
}

#[test]
fn incomplete_rollback_retains_the_original_for_recovery() {
    let f = Fixture::new();
    fs::write(f.target.join(NAMES[0]), b"previous").unwrap();
    let stage = tempfile::tempdir_in(&f.target).unwrap();
    let backup = stage.path().join("previous").join(NAMES[0]);
    // Inject a directory at the low-level publish boundary. The original
    // file cannot be renamed back over it after the second move fails.
    fs::create_dir(stage.path().join(NAMES[0])).unwrap();
    let error = publish(stage, &f.target).unwrap_err();
    assert!(rollback_incomplete(&error));
    assert_eq!(fs::read(backup).unwrap(), b"previous");
}

#[test]
fn refuses_a_newer_version_appearing_while_staging() {
    let f = Fixture::new();
    let error = Package(&f.pins())
        .apply(&f.source, &f.target, Mode::Install, |p| {
            if p > 0.0 {
                fs::write(f.target.join(MARKER), "99999.0.0").unwrap();
            }
        })
        .unwrap_err();
    assert!(newer_version(&error));
    assert!(!f.target.join(NAMES[0]).exists());
}

#[cfg(windows)]
#[test]
fn windows_install_accepts_verbatim_unicode_paths_and_rejects_nonlocal_targets() {
    let mut f = Fixture::new();
    let root = fs::canonicalize(&f.target).unwrap();
    f.target = root.join("D\u{e9}mo Kepik");
    f.apply(Mode::Install).unwrap();
    assert_eq!(f.inspect().unwrap(), Mode::Current);
    for path in [
        r"\\example.invalid\share\Kepik",
        r"\\?\UNC\example.invalid\share\Kepik",
        r"C:\",
        r"C:\Kepik:alternate",
        r"C:\Kepik.",
    ] {
        assert_eq!(
            check_directory(Path::new(path)).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }
}

#[test]
fn installed_version_distinguishes_manual_unknown_and_invalid_markers() {
    let f = Fixture::new();
    fs::write(f.target.join(NAMES[0]), CONTENT).unwrap();
    assert_eq!(installed_version(&f.target).unwrap(), None);
    let marker = f.target.join(MARKER);
    let nightly = "0.7.0-nightly.20261214.1+windows";
    fs::write(&marker, format!("{nightly}\r\n")).unwrap();
    assert_eq!(
        installed_version(&f.target).unwrap().unwrap().to_string(),
        nightly
    );
    for invalid in ["0.7.0-nightly.01", "0.7.0\n0.6.0", ""] {
        fs::write(&marker, invalid).unwrap();
        assert_eq!(
            installed_version(&f.target).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }
}

#[test]
fn stable_and_nightly_follow_semver_without_cross_channel_downgrades() {
    let f = Fixture::new();
    let pins = f.pins();
    let package = Package(&pins);
    let inspect = |installed: &str, offered: &str| {
        fs::write(f.target.join(MARKER), installed).unwrap();
        package.inspect_release(&f.target, &Version::parse(offered).unwrap())
    };
    let nightly = "0.7.0-nightly.20261214.1";
    for (older, newer) in [
        ("0.6.0", nightly),
        ("0.6.0", "0.6.0+preview.1"),
        ("0.6.0+preview.9", "0.6.0+preview.10"),
        (nightly, "0.7.0"),
        ("0.7.0-nightly.20261214.9", "0.7.0-nightly.20261214.10"),
        ("0.7.0-nightly.20261214.10", "0.7.0-nightly.20261215.1"),
    ] {
        assert_eq!(inspect(older, newer).unwrap(), Mode::Update);
        assert!(newer_version(&inspect(newer, older).unwrap_err()));
    }
    assert_eq!(
        inspect("0.7.0-nightly.20261214.1+windows", nightly).unwrap(),
        Mode::Repair
    );
}

#[test]
fn standalone_preview_checks_bytes_before_publishing() {
    let f = Fixture::new();
    let pins = f.pins();
    let package = Package(&pins);
    let absent = f.source.join("absent");
    let compress = |data: &[u8]| {
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    };
    let valid = compress(CONTENT);
    let altered = compress(b"MZinvalid fixture");
    let mut bytes = [valid.as_slice(); 4];
    bytes[1] = &altered;
    assert!(package
        .apply_from(&absent, &f.target, Mode::Install, |_| {}, &bytes)
        .is_err());
    assert!(!f.target.join(NAMES[0]).exists());
    let mut bounded = Vec::new();
    assert!(unpack(&valid, 3, &mut bounded).is_err());
    assert!(bounded.len() <= 4);
    bytes[1] = &valid;
    package
        .apply_from(&absent, &f.target, Mode::Install, |_| {}, &bytes)
        .unwrap();
    assert_eq!(f.inspect().unwrap(), Mode::Current);
}

#[test]
fn full_preview_installs_offline_and_repairs_without_sibling_files() {
    if crate::EMBEDDED.is_empty() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let absent = root.path().join("no-app");
    let target = root.path().join("Kepik");
    verify_source(&absent).unwrap();
    apply(&absent, &target, Mode::Install, |_| {}).unwrap();
    assert_eq!(inspect(&target).unwrap(), Mode::Current);
    fs::write(target.join(NAMES[0]), b"damaged").unwrap();
    assert_eq!(inspect(&target).unwrap(), Mode::Repair);
    apply(&absent, &target, Mode::Repair, |_| {}).unwrap();
    assert_eq!(inspect(&target).unwrap(), Mode::Current);
    assert_eq!(
        installed_version(&target).unwrap().unwrap().to_string(),
        VERSION
    );
}

#[test]
fn uninstall_removes_binaries_and_empty_target_while_preserving_other_files_and_data() {
    let f = Fixture::new();
    f.apply(Mode::Install).unwrap();
    let user_data = f._root.path().join(".kepik");
    fs::create_dir_all(&user_data).unwrap();
    fs::write(user_data.join("sessions.db"), b"keep-me").unwrap();

    let mut progress = Vec::new();
    uninstall(&f.target, |p| progress.push(p)).unwrap();
    assert_eq!(progress.last(), Some(&1.0));
    assert!(!f.target.exists());
    assert_eq!(fs::read(user_data.join("sessions.db")).unwrap(), b"keep-me");

    // Re-running uninstall on an absent folder succeeds cleanly.
    uninstall(&f.target, |_| {}).unwrap();

    // Unrelated files in a shared folder prevent deleting the folder itself.
    let f2 = Fixture::new();
    f2.apply(Mode::Install).unwrap();
    let unrelated = f2.target.join("other-tool.exe");
    fs::write(&unrelated, b"unrelated").unwrap();
    uninstall(&f2.target, |_| {}).unwrap();
    assert!(f2.target.is_dir());
    assert_eq!(fs::read(&unrelated).unwrap(), b"unrelated");
    for name in NAMES.into_iter().chain([MARKER, LOCK]) {
        assert!(!f2.target.join(name).exists());
    }
}

#[test]
fn uninstall_rejects_invalid_or_traversing_paths() {
    let err = uninstall(Path::new("relative/Kepik"), |_| {}).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
}

#[test]
fn apply_with_retry_stages_once_with_monotonic_progress_and_fires_grace_once() {
    let f = Fixture::new();
    f.apply(Mode::Install).unwrap();
    fs::write(f.target.join(NAMES[0]), b"previous").unwrap();
    fs::write(f.target.join(MARKER), "0.0.1").unwrap();
    assert_eq!(f.inspect().unwrap(), Mode::Update);

    let mut progress = Vec::new();
    let grace_calls = std::sync::atomic::AtomicUsize::new(0);
    let mut probe_calls = 0usize;
    Package(&f.pins())
        .apply_from_with_retry(
            &f.source,
            &f.target,
            Mode::Update,
            |p| progress.push(p),
            &[],
            RetryPlan {
                wait: PublishWait {
                    timeout: Duration::from_secs(2),
                    poll_interval: Duration::from_millis(10),
                    grace_period: Duration::from_millis(25),
                    on_grace_elapsed: |dir: &Path| {
                        assert_eq!(dir, f.target.as_path());
                        grace_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    },
                },
                target_unlocked: |_: &Path| {
                    probe_calls += 1;
                    if grace_calls.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                        Err(Error::new(ErrorKind::WouldBlock, "locked"))
                    } else {
                        Ok(())
                    }
                },
            },
        )
        .unwrap();

    assert_eq!(grace_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(probe_calls >= 2);
    assert_eq!(progress.first(), Some(&0.0));
    assert_eq!(progress.last(), Some(&1.0));
    assert!(progress.windows(2).all(|p| p[0] < p[1]));
    assert_eq!(progress.iter().filter(|&&p| p == 0.0).count(), 1);
    assert_eq!(
        progress.iter().filter(|&&p| p < 0.8 - 1e-5).count(),
        NAMES.len()
    );
    assert_eq!(
        progress.iter().filter(|&&p| (p - 0.8).abs() < 1e-5).count(),
        1
    );
    assert_eq!(f.inspect().unwrap(), Mode::Current);
}

#[test]
fn apply_with_retry_returns_would_block_after_budget_without_restaging() {
    let f = Fixture::new();
    f.apply(Mode::Install).unwrap();
    fs::write(f.target.join(NAMES[0]), b"previous").unwrap();
    fs::write(f.target.join(MARKER), "0.0.1").unwrap();

    let mut progress = Vec::new();
    let mut grace_calls = 0usize;
    let err = Package(&f.pins())
        .apply_from_with_retry(
            &f.source,
            &f.target,
            Mode::Update,
            |p| progress.push(p),
            &[],
            RetryPlan {
                wait: PublishWait {
                    timeout: Duration::from_millis(60),
                    poll_interval: Duration::from_millis(10),
                    grace_period: Duration::from_millis(20),
                    on_grace_elapsed: |_: &Path| grace_calls += 1,
                },
                target_unlocked: |_: &Path| Err(Error::new(ErrorKind::WouldBlock, "still locked")),
            },
        )
        .unwrap_err();

    assert_eq!(err.kind(), ErrorKind::WouldBlock);
    assert_eq!(grace_calls, 1);
    assert_eq!(progress.first(), Some(&0.0));
    assert!(progress.windows(2).all(|p| p[0] < p[1]));
    assert!(*progress.last().unwrap() < 1.0);
    assert_eq!(progress.iter().filter(|&&p| p == 0.0).count(), 1);
    assert_eq!(
        progress.iter().filter(|&&p| p < 0.8 - 1e-5).count(),
        NAMES.len()
    );
    assert_eq!(
        progress.iter().filter(|&&p| (p - 0.8).abs() < 1e-5).count(),
        1
    );
    assert_eq!(fs::read(f.target.join(NAMES[0])).unwrap(), b"previous");
    let leftovers = fs::read_dir(&f.target)
        .unwrap()
        .filter_map(Result::ok)
        .any(|e| e.file_name().to_string_lossy().starts_with(".kepik-setup-"));
    assert!(!leftovers);
}

#[test]
fn apply_with_retry_waits_for_setup_lock_before_staging() {
    let f = Fixture::new();
    let guard = acquire_lock(&f.target).unwrap();
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(40));
        drop(guard);
    });

    let mut progress = Vec::new();
    let mut grace_calls = 0usize;
    Package(&f.pins())
        .apply_from_with_retry(
            &f.source,
            &f.target,
            Mode::Install,
            |p| progress.push(p),
            &[],
            RetryPlan {
                wait: PublishWait {
                    timeout: Duration::from_secs(2),
                    poll_interval: Duration::from_millis(10),
                    grace_period: Duration::from_millis(10),
                    on_grace_elapsed: |_: &Path| grace_calls += 1,
                },
                target_unlocked: target_files_unlocked,
            },
        )
        .unwrap();
    releaser.join().unwrap();

    assert_eq!(grace_calls, 0);
    assert_eq!(progress.first(), Some(&0.0));
    assert_eq!(progress.last(), Some(&1.0));
    assert!(progress.windows(2).all(|p| p[0] < p[1]));
    assert_eq!(f.inspect().unwrap(), Mode::Current);
}

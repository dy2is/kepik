use super::*;

#[test]
fn discovery_prefers_the_last_valid_custom_install_then_the_local_install() {
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().join("AppData");
    let profile = dir.path().join("Profile");
    let manual = profile.join(".local/bin");
    let managed = local.join("Programs/Kepik");
    let custom = dir.path().join("Création/Kepik");
    assert_eq!(discover_with_registry(&profile, &local, || None), managed);
    for folder in [&manual, &managed, &custom] {
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join(NAMES[0]), b"fixture").unwrap();
        if *folder == custom {
            let marker = location_file(&local);
            fs::create_dir_all(marker.parent().unwrap()).unwrap();
            fs::write(marker, custom.to_str().unwrap()).unwrap();
        }
        assert_eq!(&discover_with_registry(&profile, &local, || None), folder);
    }
    fs::remove_file(custom.join(NAMES[0])).unwrap();
    assert_eq!(discover_with_registry(&profile, &local, || None), managed);
}

#[test]
fn discovery_checks_the_registry_only_after_the_marker_and_before_default_locations() {
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().join("AppData");
    let managed = local.join("Programs/Kepik");
    let registered = dir.path().join("Registered");
    let custom = dir.path().join("Custom");
    let marker = location_file(&local);
    for folder in [&managed, &registered, &custom] {
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join(NAMES[0]), b"fixture").unwrap();
    }
    fs::create_dir_all(marker.parent().unwrap()).unwrap();
    fs::write(&marker, custom.to_str().unwrap()).unwrap();
    assert_eq!(
        discover_with_registry(dir.path(), &local, || panic!("unexpected registry read")),
        custom
    );
    fs::remove_file(custom.join(NAMES[0])).unwrap();
    let discover_registered =
        || discover_with_registry(dir.path(), &local, || Some(registered.clone()));
    assert_eq!(discover_registered(), registered);
    fs::remove_file(registered.join(NAMES[0])).unwrap();
    assert_eq!(discover_registered(), managed);
}

#[test]
fn browse_uses_a_dedicated_folder_except_for_existing_copies() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let target = path.join("Kepik");
    assert_eq!(choose(path.clone()), target);
    assert_eq!(choose(target.clone()), target);
    fs::write(path.join(NAMES[2]), b"fixture").unwrap();
    assert_eq!(choose(path.clone()), path);
}

#[test]
fn unsupported_or_traversing_remembered_paths_are_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().join("AppData");
    let marker = location_file(&local);
    fs::create_dir_all(marker.parent().unwrap()).unwrap();
    let invalid = dir.path().join("AppData/..");
    fs::write(dir.path().join(NAMES[0]), b"fixture").unwrap();
    fs::write(marker, invalid.to_str().unwrap()).unwrap();
    assert_eq!(
        discover_with_registry(dir.path(), &local, || None),
        local.join("Programs/Kepik")
    );
}

#[test]
fn cli_args_parse_upgrade_relaunch_and_uninstall() {
    let default = PathBuf::from(r"C:\Users\Alice\AppData\Local\Programs\Kepik");
    let custom = PathBuf::from(r"D:\Apps\Kepik");
    let args = |items: &[&str]| items.iter().map(OsString::from).collect::<Vec<_>>();

    assert_eq!(
        parse_args_with(
            args(&[
                "--update-existing",
                r"D:\Apps\Kepik",
                "0.6.0+preview.20",
                "--relaunch"
            ]),
            default.clone(),
            true,
        ),
        (
            custom.clone(),
            Startup::Upgrade {
                previous: "0.6.0+preview.20".into(),
                relaunch: true,
            },
        )
    );
    assert_eq!(
        parse_args_with(
            args(&["--update-existing", r"D:\Apps\Kepik", "0.6.0"]),
            default.clone(),
            true,
        ),
        (
            custom.clone(),
            Startup::Upgrade {
                previous: "0.6.0".into(),
                relaunch: false,
            },
        )
    );
    assert_eq!(
        parse_args_with(
            args(&["--update-existing", r"D:\Apps\Kepik", "0.6.0", "--relaunch"]),
            default.clone(),
            false,
        ),
        (default.clone(), Startup::Check)
    );
    assert_eq!(
        parse_args_with(
            args(&["--uninstall", r"D:\Apps\Kepik"]),
            default.clone(),
            true
        ),
        (custom, Startup::UninstallConfirm)
    );
    assert_eq!(
        parse_args_with(args(&["--uninstall"]), default.clone(), true),
        (default, Startup::UninstallConfirm)
    );
}

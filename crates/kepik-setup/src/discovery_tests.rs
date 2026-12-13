use super::*;

#[test]
fn discovery_prefers_the_last_valid_custom_install_then_the_local_install() {
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().join("AppData");
    let profile = dir.path().join("Profile");
    let manual = profile.join(".local/bin");
    let managed = local.join("Programs/Kepik");
    let custom = dir.path().join("Création/Kepik");
    assert_eq!(discover(&profile, &local), managed);
    for folder in [&manual, &managed, &custom] {
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join(NAMES[0]), b"fixture").unwrap();
        if *folder == custom {
            let marker = location_file(&local);
            fs::create_dir_all(marker.parent().unwrap()).unwrap();
            fs::write(marker, custom.to_str().unwrap()).unwrap();
        }
        assert_eq!(&discover(&profile, &local), folder);
    }
    fs::remove_file(custom.join(NAMES[0])).unwrap();
    assert_eq!(discover(&profile, &local), managed);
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
    assert_eq!(discover(dir.path(), &local), local.join("Programs/Kepik"));
}

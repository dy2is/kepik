#![cfg(target_os = "linux")]

use kepik_core::tools::{Access, FsTool, PathCapability};
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use tempfile::tempdir;

#[test]
fn absolute_paths_are_refused_in_normal_mode_and_named_opt_in_is_contained() {
    let root = tempdir().unwrap();
    fs::write(root.path().join("inside.txt"), "inside\n").unwrap();

    let tool = FsTool::new(root.path()).unwrap();
    let absolute = root.path().join("inside.txt");
    assert_eq!(
        tool.read_file(&absolute.to_string_lossy(), 20)
            .unwrap_err()
            .kind(),
        ErrorKind::PermissionDenied
    );

    let capability = PathCapability::workspace(root.path(), Access::ReadWrite).unwrap();
    assert!(capability
        .resolve_existing(&absolute.to_string_lossy())
        .is_err());
    assert_eq!(
        capability
            .resolve_existing_absolute_in_root(&absolute.to_string_lossy())
            .unwrap(),
        absolute
    );
}

#[test]
fn parent_symlink_swap_cannot_redirect_read_or_edit() {
    let root = tempdir().unwrap();
    let outside = tempdir().unwrap();
    fs::create_dir(root.path().join("safe")).unwrap();
    fs::write(root.path().join("safe/file.txt"), "inside\n").unwrap();
    fs::write(outside.path().join("file.txt"), "outside\n").unwrap();

    let tool = FsTool::new(root.path()).unwrap();
    fs::rename(root.path().join("safe"), root.path().join("safe-old")).unwrap();
    symlink(outside.path(), root.path().join("safe")).unwrap();

    assert!(tool.read_file("safe/file.txt", 20).is_err());
    assert!(tool
        .edit_file("safe/file.txt", "outside\n", "changed\n")
        .is_err());
    assert_eq!(
        fs::read_to_string(outside.path().join("file.txt")).unwrap(),
        "outside\n"
    );
}

#[test]
fn parent_rename_outside_root_is_refused_before_mutation() {
    let outer = tempdir().unwrap();
    let root = outer.path().join("workspace");
    let moved = outer.path().join("moved-out");
    fs::create_dir_all(root.join("parent")).unwrap();
    fs::write(root.join("parent/file.txt"), "old\n").unwrap();

    let tool = FsTool::new(&root).unwrap();
    fs::rename(root.join("parent"), &moved).unwrap();
    fs::create_dir(root.join("parent")).unwrap();
    fs::write(root.join("parent/file.txt"), "replacement\n").unwrap();

    let error = tool
        .edit_file("parent/file.txt", "old\n", "new\n")
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    assert_eq!(fs::read_to_string(moved.join("file.txt")).unwrap(), "old\n");
    assert_eq!(
        fs::read_to_string(root.join("parent/file.txt")).unwrap(),
        "replacement\n"
    );
}

#[test]
fn capability_refuses_parent_renamed_outside_root() {
    let outer = tempdir().unwrap();
    let root = outer.path().join("workspace");
    let moved = outer.path().join("moved-out");
    fs::create_dir_all(root.join("parent")).unwrap();
    fs::write(root.join("parent/file.txt"), "old\n").unwrap();

    let capability = PathCapability::workspace(&root, Access::ReadWrite).unwrap();
    fs::rename(root.join("parent"), &moved).unwrap();
    assert!(capability.resolve_existing("parent/file.txt").is_err());
    assert!(capability.resolve_create("parent/new.txt").is_err());
}

#[test]
fn hard_linked_target_is_readable_but_never_mutated() {
    let root = tempdir().unwrap();
    fs::write(root.path().join("source.txt"), "shared\n").unwrap();
    fs::hard_link(
        root.path().join("source.txt"),
        root.path().join("alias.txt"),
    )
    .unwrap();
    let inode = fs::metadata(root.path().join("source.txt")).unwrap().ino();

    let tool = FsTool::new(root.path()).unwrap();
    assert!(tool.read_file("alias.txt", 20).unwrap().contains("shared"));
    let error = tool
        .edit_file("alias.txt", "shared\n", "changed\n")
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    assert_eq!(
        fs::metadata(root.path().join("alias.txt")).unwrap().ino(),
        inode
    );
    assert_eq!(
        fs::read_to_string(root.path().join("source.txt")).unwrap(),
        "shared\n"
    );
}

#[test]
fn temp_name_collision_is_not_truncated_and_write_retries() {
    let root = tempdir().unwrap();
    fs::write(root.path().join("file.txt"), "old\n").unwrap();
    let collision = root.path().join(".file.txt.kepik-tmp");
    fs::write(&collision, "do not truncate\n").unwrap();

    let tool = FsTool::new(root.path()).unwrap();
    tool.edit_file("file.txt", "old\n", "new\n").unwrap();

    assert_eq!(fs::read_to_string(&collision).unwrap(), "do not truncate\n");
    assert_eq!(
        fs::read_to_string(root.path().join("file.txt")).unwrap(),
        "new\n"
    );
}

#[test]
fn atomic_replace_preserves_mode_and_owner() {
    let root = tempdir().unwrap();
    let target = root.path().join("file.txt");
    fs::write(&target, "old\n").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
    let before = fs::metadata(&target).unwrap();

    let tool = FsTool::new(root.path()).unwrap();
    tool.edit_file("file.txt", "old\n", "new\n").unwrap();

    let after = fs::metadata(&target).unwrap();
    assert_eq!(after.mode() & 0o7777, before.mode() & 0o7777);
    assert_eq!(after.uid(), before.uid());
    assert_eq!(after.gid(), before.gid());
}

#[test]
fn atomic_create_does_not_replace_an_existing_name() {
    let root = tempdir().unwrap();
    let tool = FsTool::new(root.path()).unwrap();
    tool.edit_file("new.txt", "", "created\n").unwrap();
    assert_eq!(
        fs::read_to_string(root.path().join("new.txt")).unwrap(),
        "created\n"
    );
    let error = tool.edit_file("new.txt", "", "wrong\n").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::AlreadyExists);
}

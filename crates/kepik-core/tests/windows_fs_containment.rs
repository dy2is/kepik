use kepik_core::tools::fs::windows_containment::{
    is_contained_in_windows_root, is_device_attribute, is_reparse_point,
    is_reserved_dos_device_name, normalize_windows_verbatim_path, validate_windows_relative_path,
    FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
};
use std::io::ErrorKind;

#[test]
fn rejects_drive_prefixes_and_drive_relative_paths() {
    for candidate in [
        r"C:\file.txt",
        "C:/file.txt",
        r"z:\nested\file.rs",
        "C:file.txt",
        "c:sub\\file.txt",
        "D:",
        "sub/C:sneaky.txt",
    ] {
        let err = validate_windows_relative_path(candidate)
            .expect_err(&format!("must reject drive path {candidate:?}"));
        assert_eq!(err.kind(), ErrorKind::PermissionDenied);
    }
}

#[test]
fn rejects_unc_device_and_verbatim_prefixes() {
    for candidate in [
        r"\\server\share\file.txt",
        "//server/share/file.txt",
        r"\\?\C:\workspace\file.txt",
        r"\\?\UNC\server\share\file.txt",
        r"\\.\COM1",
        r"\\.\PhysicalDrive0",
        r"\??\C:\Windows\System32",
        "//?/C:/workspace/file.txt",
        "//./NUL",
    ] {
        let err = validate_windows_relative_path(candidate).expect_err(&format!(
            "must reject UNC/device/verbatim path {candidate:?}"
        ));
        assert_eq!(err.kind(), ErrorKind::PermissionDenied);
    }
}

#[test]
fn rejects_alternate_data_streams() {
    for candidate in [
        "file.txt:Zone.Identifier",
        "file.txt::$DATA",
        ":hidden",
        r"sub\dir:stream\file.txt",
        "readme.md:secret:$DATA",
    ] {
        let err = validate_windows_relative_path(candidate)
            .expect_err(&format!("must reject ADS path {candidate:?}"));
        assert_eq!(err.kind(), ErrorKind::PermissionDenied);
    }
}

#[test]
fn rejects_all_reserved_dos_device_names_with_or_without_extensions() {
    let devices = [
        "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM1", "COM2", "COM3", "COM4", "COM5",
        "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7",
        "LPT8", "LPT9",
    ];
    for device in devices {
        assert!(is_reserved_dos_device_name(device));
        assert!(is_reserved_dos_device_name(&device.to_lowercase()));
        assert!(is_reserved_dos_device_name(&format!("{device}.txt")));
        assert!(is_reserved_dos_device_name(&format!(
            "{}.tar.gz",
            device.to_lowercase()
        )));

        assert!(validate_windows_relative_path(device).is_err());
        assert!(validate_windows_relative_path(&format!("dir/{device}.rs")).is_err());
        assert!(validate_windows_relative_path(&format!(
            r"dir\{}\file.txt",
            device.to_lowercase()
        ))
        .is_err());
    }

    // Superscript COM/LPT variants recognized by Win32 RtlIsDosDeviceName_U
    for variant in ["COM\u{00B9}", "COM\u{00B2}", "COM\u{00B3}", "LPT\u{00B9}"] {
        assert!(is_reserved_dos_device_name(variant));
        assert!(validate_windows_relative_path(variant).is_err());
    }

    // Safe non-device lookalikes must be allowed
    for safe in [
        "COM0",
        "COM10",
        "LPT0",
        "LPT10",
        "CONSOLE",
        "NULLABLE",
        "PRINTER",
        "AUXILIARY",
    ] {
        assert!(!is_reserved_dos_device_name(safe));
        assert!(validate_windows_relative_path(safe).is_ok());
    }
}

#[test]
fn rejects_parent_traversal_nul_and_trailing_dots_or_spaces() {
    for candidate in [
        "..",
        "../a",
        r"..\a",
        "a/b/../../c",
        r"a\b\..\..\..\c",
        "a\0b",
        "foo.",
        "foo...",
        "foo ",
        "dir/bar. ",
        "dir /bar.txt",
        "dir./bar.txt",
    ] {
        let err = validate_windows_relative_path(candidate)
            .expect_err(&format!("must reject {candidate:?}"));
        assert_eq!(err.kind(), ErrorKind::PermissionDenied);
    }
}

#[test]
fn normalizes_verbatim_prefixes_and_enforces_case_insensitive_root_containment() {
    assert_eq!(
        normalize_windows_verbatim_path(r"\\?\C:\Users\Alice\Repo\"),
        r"C:\Users\Alice\Repo"
    );
    assert_eq!(
        normalize_windows_verbatim_path(r"\\?\UNC\server\share\repo\"),
        r"\\server\share\repo"
    );
    assert_eq!(normalize_windows_verbatim_path(r"\\?\C:\"), r"C:\");

    assert!(is_contained_in_windows_root(
        r"\\?\C:\Repo",
        r"c:\repo\src\lib.rs"
    ));
    assert!(is_contained_in_windows_root(
        r"C:\Repo",
        r"\\?\c:\REPO\src\lib.rs"
    ));
    assert!(is_contained_in_windows_root(r"C:\", r"c:\anything.txt"));

    // Must not allow sibling prefix collision or drive-relative or traversal
    assert!(!is_contained_in_windows_root(
        r"C:\Repo",
        r"C:\Repo-other\lib.rs"
    ));
    assert!(!is_contained_in_windows_root(r"C:\Repo", "C:Repo\\lib.rs"));
    assert!(!is_contained_in_windows_root(
        r"C:\Repo",
        r"C:\Repo\..\Secret\lib.rs"
    ));
    assert!(!is_contained_in_windows_root(
        r"\\?\UNC\srv\share\repo",
        r"\\srv\share\repo2\lib.rs"
    ));
}

#[test]
fn reparse_point_and_device_attribute_constants_and_helpers() {
    assert_eq!(FILE_ATTRIBUTE_REPARSE_POINT, 0x0000_0400);
    assert_eq!(FILE_ATTRIBUTE_DEVICE, 0x0000_0040);
    assert_eq!(FILE_FLAG_OPEN_REPARSE_POINT, 0x0020_0000);

    // Directory junction: FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT
    assert!(is_reparse_point(0x0010 | 0x0400));
    // Regular archive file
    assert!(!is_reparse_point(0x0020));
    assert!(!is_device_attribute(0x0020));
    assert!(is_device_attribute(0x0040));
}

use kepik_core::version::{parse_feature_flags, parse_release_version, ReleaseVersion};

#[test]
fn release_versions_require_a_valid_semver_core() {
    assert_eq!(
        parse_release_version("1.2.3").unwrap(),
        ReleaseVersion::new(1, 2, 3)
    );
    for malformed in [
        "",
        "1",
        "1.2",
        "1.2.3.4",
        "v1.2.3",
        "1.2.x",
        "01.2.3",
        "1.2.3-01",
        "1.2.3-",
        "1.2.3-alpha..1",
        "1.2.3-alpha_beta",
        "1.2.3+build..2",
        "1.2.3+build_meta",
        "18446744073709551616.0.0",
    ] {
        assert!(
            parse_release_version(malformed).is_err(),
            "{malformed:?} must be rejected"
        );
    }
}

#[test]
fn release_version_ordering_follows_semver_precedence() {
    let alpha = parse_release_version("1.0.0-alpha.1").unwrap();
    let beta = parse_release_version("1.0.0-beta").unwrap();
    let release = parse_release_version("1.0.0+build.7").unwrap();
    assert!(alpha < beta);
    assert!(beta < release);
    assert_eq!(
        release,
        parse_release_version("1.0.0+another-build").unwrap(),
        "build metadata must not affect precedence"
    );
}

#[test]
fn feature_gate_ignores_unknown_flags_and_canonicalizes_known_flags() {
    let flags = parse_feature_flags(["future.v9", "queue.v0", "queue.v0", "unknown"]);
    assert!(flags.supports("queue.v0"));
    assert!(!flags.supports("future.v9"));
    assert_eq!(flags.known(), &["queue.v0"]);
    assert_eq!(flags.ignored_unknown_count(), 2);
}

#[test]
fn feature_gate_does_not_let_unknown_flags_override_known_capabilities() {
    let flags = parse_feature_flags(["future.v9", "queue.v0"]);
    assert_eq!(flags.known(), &["queue.v0"]);
    assert!(!flags.supports("steer.v1"));
}

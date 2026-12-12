//! Generated `kepik.version/1` release manifest.
//!
//! `build.rs` produces the document at build time from the declared single
//! sources (root workspace version/MSRV, `release/versions.conf`, the local git
//! commit, and Cargo's `TARGET`). Consumers — `kern --version`, `doctor --json`
//! and the daemon `version` RPC — read this module instead of restating the
//! version anywhere.

mod generated {
    include!(concat!(env!("OUT_DIR"), "/manifest_consts.rs"));
}

pub use generated::{
    MANIFEST_BUILD_TARGET, MANIFEST_GIT_COMMIT, MANIFEST_GIT_COMMIT_SOURCE, MANIFEST_VERSION,
};

/// The only feature identifiers currently understood by the runtime.
///
/// Feature negotiation is deliberately forward-compatible: a newer peer may
/// advertise a feature this binary does not know, but that feature must never
/// enable an older binary's behavior by accident.
const KNOWN_FEATURES: &[&str] = &["queue.v0", "steer.v1"];

/// A parsed semantic release version.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReleaseVersion {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    prerelease: Vec<PrereleaseIdentifier>,
}

impl ReleaseVersion {
    pub const fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self {
            major,
            minor,
            patch,
            prerelease: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum PrereleaseIdentifier {
    /// SemVer numeric identifiers have no integer-size ceiling. Keep the
    /// validated digit sequence and compare by length, then lexically.
    Numeric(String),
    Text(String),
}

impl Ord for ReleaseVersion {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.major
            .cmp(&other.major)
            .then(self.minor.cmp(&other.minor))
            .then(self.patch.cmp(&other.patch))
            .then_with(
                || match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
                    (true, true) => std::cmp::Ordering::Equal,
                    (true, false) => std::cmp::Ordering::Greater,
                    (false, true) => std::cmp::Ordering::Less,
                    (false, false) => self.prerelease.cmp(&other.prerelease),
                },
            )
    }
}

impl PartialOrd for ReleaseVersion {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PrereleaseIdentifier {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        match (self, other) {
            (Self::Numeric(left), Self::Numeric(right)) => {
                left.len().cmp(&right.len()).then_with(|| left.cmp(right))
            }
            (Self::Numeric(_), Self::Text(_)) => std::cmp::Ordering::Less,
            (Self::Text(_), Self::Numeric(_)) => std::cmp::Ordering::Greater,
            (Self::Text(left), Self::Text(right)) => left.cmp(right),
        }
    }
}

impl PartialOrd for PrereleaseIdentifier {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// An invalid semantic release version.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VersionParseError(String);

impl std::fmt::Display for VersionParseError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for VersionParseError {}

/// Parse a strict SemVer 2.0.0 release version.
///
/// The build metadata is validated but intentionally excluded from ordering,
/// as required by SemVer precedence.
pub fn parse_release_version(input: &str) -> Result<ReleaseVersion, VersionParseError> {
    let (without_build, build) = input
        .split_once('+')
        .map_or((input, None), |(base, value)| (base, Some(value)));
    if let Some(build) = build {
        validate_identifiers(build, false)?;
    }

    let (core, prerelease) = without_build
        .split_once('-')
        .map_or((without_build, None), |(core, value)| (core, Some(value)));
    let components: Vec<&str> = core.split('.').collect();
    if components.len() != 3 {
        return Err(VersionParseError(format!(
            "version must contain major.minor.patch: {input:?}"
        )));
    }
    let major = parse_numeric_component(components[0], "major")?;
    let minor = parse_numeric_component(components[1], "minor")?;
    let patch = parse_numeric_component(components[2], "patch")?;
    let prerelease = prerelease
        .map(|value| {
            validate_identifiers(value, true)?;
            value
                .split('.')
                .map(|identifier| {
                    if identifier.bytes().all(|byte| byte.is_ascii_digit()) {
                        // Numeric identifiers keep their digit string: SemVer
                        // gives them no integer-size ceiling, so a `u64` parse
                        // would reject a legitimate "1.0.0-18446744073709551616".
                        // Leading zeros were already rejected in
                        // `validate_identifiers`, so the stored string is a
                        // canonical digit sequence.
                        Ok(PrereleaseIdentifier::Numeric(identifier.to_owned()))
                    } else {
                        Ok(PrereleaseIdentifier::Text(identifier.to_owned()))
                    }
                })
                .collect()
        })
        .transpose()?
        .unwrap_or_default();

    Ok(ReleaseVersion {
        major,
        minor,
        patch,
        prerelease,
    })
}

fn parse_numeric_component(value: &str, name: &str) -> Result<u64, VersionParseError> {
    if value.is_empty() || (value.len() > 1 && value.starts_with('0')) {
        return Err(VersionParseError(format!(
            "{name} must be a non-negative integer without leading zeroes: {value:?}"
        )));
    }
    value.parse().map_err(|_| {
        VersionParseError(format!(
            "{name} is too large to fit in an unsigned integer: {value:?}"
        ))
    })
}

fn validate_identifiers(
    value: &str,
    reject_numeric_leading_zero: bool,
) -> Result<(), VersionParseError> {
    if value.is_empty() {
        return Err(VersionParseError(
            "version identifier cannot be empty".into(),
        ));
    }
    for identifier in value.split('.') {
        if identifier.is_empty()
            || !identifier
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            || (reject_numeric_leading_zero
                && identifier.len() > 1
                && identifier.bytes().all(|byte| byte.is_ascii_digit())
                && identifier.starts_with('0'))
        {
            return Err(VersionParseError(format!(
                "invalid version identifier: {identifier:?}"
            )));
        }
    }
    Ok(())
}

/// The recognized feature flags from a peer's version response.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FeatureFlags {
    known: Vec<String>,
    ignored_unknown: usize,
}

impl FeatureFlags {
    pub fn supports(&self, feature: &str) -> bool {
        self.known.iter().any(|known| known == feature)
    }

    pub fn known(&self) -> &[String] {
        &self.known
    }

    pub const fn ignored_unknown_count(&self) -> usize {
        self.ignored_unknown
    }
}

/// Parse peer feature flags without allowing unknown flags to grant behavior.
///
/// Known flags are deduplicated and returned in the stable contract order;
/// unknown flags are ignored and counted for diagnostics.
pub fn parse_feature_flags<I, S>(features: I) -> FeatureFlags
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut parsed = FeatureFlags::default();
    for feature in features {
        let feature = feature.as_ref();
        if KNOWN_FEATURES.contains(&feature) {
            if !parsed.known.iter().any(|known| known == feature) {
                parsed.known.push(feature.to_owned());
            }
        } else {
            parsed.ignored_unknown += 1;
        }
    }
    parsed.known.sort_by_key(|feature| {
        KNOWN_FEATURES
            .iter()
            .position(|known| known == feature)
            .expect("known feature was checked before insertion")
    });
    parsed
}

/// The exact generated `kepik.version/1` document embedded at build time.
pub const VERSION_MANIFEST_JSON: &str =
    include_str!(concat!(env!("OUT_DIR"), "/kepik.version.json"));

/// Parses the embedded manifest. Build-time generation guarantees valid JSON.
pub fn version_manifest() -> serde_json::Value {
    serde_json::from_str(VERSION_MANIFEST_JSON).expect("generated kepik.version/1 is valid JSON")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_is_generated_from_the_declared_single_sources() {
        let manifest = version_manifest();
        assert_eq!(manifest["schema"], "kepik.version/1");
        assert_eq!(manifest["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(manifest["version"], MANIFEST_VERSION);
        assert_eq!(manifest["protocol"], kepik_types::PROTOCOL);
        assert_eq!(
            manifest["schema_version"].as_u64().unwrap(),
            u64::from(kepik_types::SCHEMA_VERSION)
        );
        assert_eq!(
            manifest["provider_artifact_schema_version"]
                .as_u64()
                .unwrap(),
            u64::from(kepik_types::PROVIDER_ARTIFACT_SCHEMA_VERSION)
        );
        assert_eq!(manifest["storage_contract"], kepik_types::STORAGE_CONTRACT);
        assert_eq!(
            manifest["native_journal_role"],
            kepik_types::NATIVE_JOURNAL_ROLE
        );
        assert_eq!(
            manifest["features"],
            serde_json::json!([kepik_types::QUEUE_FEATURE])
        );
        assert_eq!(manifest["build_target"], MANIFEST_BUILD_TARGET);
        assert_eq!(manifest["git_commit"], MANIFEST_GIT_COMMIT);
        assert_eq!(manifest["git_commit_source"], MANIFEST_GIT_COMMIT_SOURCE);
        assert_eq!(manifest["msrv_status"], "provisional-pending-ci");
    }

    #[test]
    fn manifest_json_round_trips_through_the_typed_constants() {
        let reparsed: serde_json::Value =
            serde_json::from_str(VERSION_MANIFEST_JSON).expect("embedded manifest is JSON");
        assert_eq!(reparsed, version_manifest());
        assert!(!VERSION_MANIFEST_JSON.contains("TODO"));
        assert!(!VERSION_MANIFEST_JSON.contains("0.0.0"));
    }

    #[test]
    fn semver_spec_precedence_chain_is_strictly_increasing() {
        let chain = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
        ];
        let parsed: Vec<ReleaseVersion> = chain
            .iter()
            .map(|version| parse_release_version(version).expect("valid SemVer"))
            .collect();
        for pair in parsed.windows(2) {
            assert!(
                pair[0] < pair[1],
                "{:?} must precede {:?}",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn the_canonical_manifest_version_is_a_valid_release_version() {
        let parsed = parse_release_version(MANIFEST_VERSION)
            .expect("the single canonical workspace version must be strict SemVer");
        assert_eq!(parsed.major, 0);
    }
}

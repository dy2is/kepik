//! Capability-profile store (P1: M3 groundwork, pure kepik-core).
//!
//! Durable per-endpoint profile doc at `<kepik_home>/health-<hash16>.json` with
//! EXACT Python naming (`client.py:114 HEALTH_PATH`): the hash16 is the first
//! 16 hex chars of sha256 over `BASE_URL.rstrip('/')`. Root key
//! `"schema": "kepik.health/1"`; one key per model id holding a capability
//! profile.
//!
//! `view(model)` is pure and total: missing, failed (`ok` absent or false),
//! stale (older than the injected TTL), corrupt, foreign-schema, non-JSON, or
//! ENOSPC all resolve to [`View::Fenced`] — fail-open is the ONLY corruption
//! policy. A fresh profile with `suspected_ts` inside the injected quarantine
//! window is also Fenced.
//! The TTL and the quarantine window are INJECTED via
//! [`CapabilityStore::open`]/[`CapsOptions`]; this slice reads NO environment
//! (KEPIK_HEALTH_TTL env wiring is a later slice, intentionally not here).
//!
//! Writes are atomic (temp file + rename + fsync, in-process write lock; NO
//! `.lock` sidecar) and preserve unknown keys at doc root AND inside existing
//! profiles; no profile is ever deleted on a write path — invalidation is
//! expressed through `suspected_ts` + view quarantine, not deletion.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Doc-root schema marker. Anything else (or nothing) is a foreign document.
pub const HEALTH_DOC_SCHEMA: &str = "kepik.health/1";
/// Python-parity default TTL (`client.py:119`, `KEPIK_HEALTH_TTL`): 7 days.
pub const DEFAULT_PROFILE_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
/// Default breaker quarantine view window (design §4.3): 10 minutes.
pub const DEFAULT_QUARANTINE_WINDOW: Duration = Duration::from_secs(600);

/// The first 16 hex chars of sha256 over `base_url.rstrip('/')` — EXACTLY the
/// Python file-name key (client.py:114). Trailing slashes are normalization,
/// so `https://x` and `https://x/` re-key to the SAME health file.
pub fn endpoint_hash(base_url: &str) -> String {
    let digest = Sha256::digest(base_url.trim_end_matches('/').as_bytes());
    let mut out = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write;
        write!(out, "{byte:02x}").expect("writing to a String cannot fail");
    }
    out
}

/// Injected staleness policy. This slice reads NO environment: the TTL and the
/// quarantine window come from the caller (`KEPIK_HEALTH_TTL` env wiring is a
/// later slice).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapsOptions {
    /// A profile older than this is stale and views exactly as missing.
    pub ttl: Duration,
    /// A fresh profile whose `suspected_ts` is within this window is Fenced.
    pub suspected_window: Duration,
}

impl Default for CapsOptions {
    fn default() -> Self {
        Self {
            ttl: DEFAULT_PROFILE_TTL,
            suspected_window: DEFAULT_QUARANTINE_WINDOW,
        }
    }
}

/// One capability profile, keyed by model id in the health doc. Field shapes
/// mirror the Python probe result + `_cal_save` samples; `suspected_ts` is the
/// Rust-only quarantine mark (design §4.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapabilityProfile {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub error: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttft: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_tools: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub py_repl: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits_source: Option<String>,
    /// Bytes-per-prompt-token samples (`_cal_save` shape). Lenient on read:
    /// a malformed calibration never poisons the rest of the profile.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_calibration"
    )]
    pub calibration: Option<Vec<f64>>,
    /// Rust-only durable quarantine mark (design §4.3). Absent means clear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suspected_ts: Option<f64>,
}

impl CapabilityProfile {
    fn parse(value: &Value) -> Option<Self> {
        let profile: Self = serde_json::from_value(value.clone()).ok()?;
        // A profile that did not record a successful probe, or has no usable
        // timestamp, has no provable capability measurement: it can never be
        // trusted as measured (fail-open).
        if !profile.ok || !profile.ts.is_some_and(|ts| ts.is_finite()) {
            return None;
        }
        Some(profile)
    }
}

fn lenient_calibration<'de, D>(deserializer: D) -> Result<Option<Vec<f64>>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(match value {
        Value::Array(items) => Some(
            items
                .into_iter()
                .filter_map(|item| item.as_f64())
                .filter(|sample| sample.is_finite())
                .collect(),
        ),
        _ => None,
    })
}

/// Running median over calibration samples, mirroring Python `_median`
/// (client.py `_cal_save`/`calibrated_bytes_per_token`): sorted middle value.
/// This is the number `resolve_chars_per_token` receives at the boundary.
pub fn calibration_median(samples: &[f64]) -> Option<f64> {
    let mut sorted: Vec<f64> = samples
        .iter()
        .copied()
        .filter(|sample| sample.is_finite())
        .collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(f64::total_cmp);
    let n = sorted.len();
    Some(if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    })
}

/// The view a caller gets for a model. Two variants, total: either the model
/// is trusted as measured, or it is fenced (missing, stale, quarantined, or
/// any corruption of the backing doc).
#[derive(Debug, Clone, PartialEq)]
pub enum View {
    Fenced,
    Measured(Box<CapabilityProfile>),
}

#[derive(Debug)]
pub enum StoreError {
    Io(std::io::Error),
    Json(serde_json::Error),
    /// The doc parses as JSON but carries a different schema marker: a write
    /// must never silently clobber a foreign document.
    ForeignSchema(String),
    LockPoisoned,
    MissingProfile(String),
    /// A JSON timestamp must be finite: serialization otherwise turns NaN or
    /// infinity into `null`, silently dropping a quarantine mark on read.
    NonFiniteTimestamp(&'static str),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "capability store I/O error: {error}"),
            Self::Json(error) => write!(f, "capability store JSON error: {error}"),
            Self::ForeignSchema(found) => write!(
                f,
                "capability store refused to overwrite a foreign document (schema: {found})"
            ),
            Self::LockPoisoned => write!(f, "capability store lock poisoned"),
            Self::MissingProfile(model) => write!(f, "no profile for model {model:?}"),
            Self::NonFiniteTimestamp(field) => {
                write!(f, "capability store refused a non-finite {field} timestamp")
            }
        }
    }
}

impl std::error::Error for StoreError {}

/// Durable per-endpoint capability store over `<kepik_home>/health-<hash16>.json`.
#[derive(Debug)]
pub struct CapabilityStore {
    file: PathBuf,
    options: CapsOptions,
    /// Guards the read-modify-rename cycle only; `view` itself never locks
    /// (a rename is atomic, so a reader always sees a complete doc).
    write_lock: Mutex<()>,
}

impl CapabilityStore {
    pub fn open(
        kepik_home: impl AsRef<Path>,
        base_url: &str,
        options: CapsOptions,
    ) -> std::io::Result<Self> {
        let home = kepik_home.as_ref().to_path_buf();
        std::fs::create_dir_all(&home)?;
        let file = home.join(format!("health-{}.json", endpoint_hash(base_url)));
        Ok(Self {
            file,
            options,
            write_lock: Mutex::new(()),
        })
    }

    pub fn file_path(&self) -> &Path {
        &self.file
    }

    pub fn options(&self) -> CapsOptions {
        self.options
    }

    /// Pure, total, fail-open. Never panics and never touches the network or
    /// the environment; corruption, foreign schema, non-JSON, an unusable
    /// timestamp, and a profile that did not record a successful probe
    /// (`ok` absent or false) all resolve to [`View::Fenced`].
    pub fn view(&self, model: &str) -> View {
        let Some(doc) = self.load_value() else {
            return View::Fenced;
        };
        if !schema_ok(&doc) {
            return View::Fenced;
        }
        let Some(value) = doc.get(model) else {
            return View::Fenced;
        };
        let Some(profile) = CapabilityProfile::parse(value) else {
            return View::Fenced;
        };
        self.resolve_freshness(profile)
    }

    fn resolve_freshness(&self, profile: CapabilityProfile) -> View {
        // `ts` is Some+finite by construction of CapabilityProfile::parse.
        let ts = profile.ts.expect("parse guarantees a usable ts");
        let now = unix_now();
        let age = now - ts;
        if age > self.options.ttl.as_secs_f64() {
            // Stale is treated exactly as missing; the row stays durable and
            // a later re-probe overwrites it.
            return View::Fenced;
        }
        if let Some(suspected) = profile.suspected_ts.filter(|ts| ts.is_finite()) {
            if now - suspected <= self.options.suspected_window.as_secs_f64() {
                return View::Fenced;
            }
        }
        View::Measured(Box::new(profile))
    }

    /// Upsert one model's profile. Unknown keys at doc root and inside the
    /// existing profile for that model are preserved; no other model's row is
    /// touched (no deletions on write paths). The doc is replaced atomically.
    pub fn store_profile(&self, profile: &CapabilityProfile) -> Result<(), StoreError> {
        validate_profile_timestamps(profile)?;
        self.write_profile(&profile.model, |old| {
            let value = serde_json::to_value(profile).map_err(StoreError::Json)?;
            Ok(merge_profile_fields(&value, old))
        })
    }

    /// Mark a model suspected (breaker quarantine) without rewriting its
    /// measured fields. Refuses silently-missing rows: a quarantine mark must
    /// poison an EXISTING profile, never fabricate one. A durable row that is
    /// not an object is not a profile, so it counts as missing.
    pub fn set_suspected(&self, model: &str, suspected_ts: f64) -> Result<(), StoreError> {
        if !suspected_ts.is_finite() {
            return Err(StoreError::NonFiniteTimestamp("suspected_ts"));
        }
        self.write_profile(model, |old| {
            let Some(object) = old.and_then(Value::as_object) else {
                return Err(StoreError::MissingProfile(model.to_string()));
            };
            let mut object = object.clone();
            object.insert("suspected_ts".into(), Value::from(suspected_ts));
            Ok(Value::Object(object))
        })
    }

    /// Clear the quarantine mark (probe success path). Like
    /// [`CapabilityStore::set_suspected`], a non-object row counts as missing.
    pub fn clear_suspected(&self, model: &str) -> Result<(), StoreError> {
        self.write_profile(model, |old| {
            let Some(object) = old.and_then(Value::as_object) else {
                return Err(StoreError::MissingProfile(model.to_string()));
            };
            let mut object = object.clone();
            object.remove("suspected_ts");
            Ok(Value::Object(object))
        })
    }

    fn write_profile(
        &self,
        model: &str,
        compute: impl FnOnce(Option<&Value>) -> Result<Value, StoreError>,
    ) -> Result<(), StoreError> {
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| StoreError::LockPoisoned)?;
        let mut doc = match self.load_value() {
            // Missing or corrupt: fail-open, start a fresh doc (the corrupt
            // bytes are replaced by a complete atomic write).
            None => fresh_doc(),
            Some(doc) => {
                if !schema_ok(&doc) {
                    return Err(StoreError::ForeignSchema(
                        doc.get("schema")
                            .and_then(Value::as_str)
                            .unwrap_or("<absent>")
                            .to_string(),
                    ));
                }
                doc
            }
        };
        let merged = compute(doc.get(model))?;
        doc.as_object_mut()
            .expect("fresh/loaded doc is an object")
            .insert(model.to_string(), merged);
        self.atomic_write(&doc)
    }

    fn load_value(&self) -> Option<Value> {
        let bytes = std::fs::read(&self.file).ok()?;
        serde_json::from_slice::<Value>(&bytes)
            .ok()
            .filter(|value| value.is_object())
    }

    /// Flush a sibling temporary file and publish it with one rename. A
    /// failure before replacement, including ENOSPC, leaves the live doc intact.
    fn atomic_write(&self, doc: &Value) -> Result<(), StoreError> {
        use std::io::Write;
        if let Some(parent) = self.file.parent() {
            std::fs::create_dir_all(parent).map_err(StoreError::Io)?;
        }
        let temp_name = format!(
            ".{}.tmp-{}",
            self.file
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("health"),
            uuid::Uuid::new_v4().simple()
        );
        #[cfg(not(windows))]
        let destination = &self.file;
        // Resolve the existing directory once, including long Windows names.
        // The destination may be missing or held by a reader.
        #[cfg(windows)]
        let destination = &{
            let parent = self
                .file
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            let name = self
                .file
                .file_name()
                .expect("store generates a health filename");
            std::fs::canonicalize(parent)
                .map_err(StoreError::Io)?
                .join(name)
        };
        let temp = destination.with_file_name(temp_name);
        let bytes = serde_json::to_vec_pretty(doc).map_err(StoreError::Json)?;
        let mut file = std::fs::File::create_new(&temp).map_err(StoreError::Io)?;
        let result = (|| -> Result<(), StoreError> {
            file.write_all(&bytes).map_err(StoreError::Io)?;
            file.flush().map_err(StoreError::Io)?;
            file.sync_all().map_err(StoreError::Io)?;
            drop(file);
            publish_profile(&temp, destination).map_err(StoreError::Io)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        result
    }
}

#[cfg(not(windows))]
fn publish_profile(temp: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::rename(temp, destination)?;
    if let Some(parent) = destination.parent() {
        std::fs::File::open(parent)?.sync_all()?;
    }
    Ok(())
}

#[cfg(windows)]
fn publish_profile(temp: &Path, destination: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    // Opening the parent as a normal file to flush it returns access denied
    // after a successful Windows rename. Request write-through on the move.
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let from = wide(temp);
    let to = wide(destination);
    // SAFETY: the two buffers are NUL-terminated and live through the call.
    // Their names are generated locally under the same canonical directory.
    let moved = unsafe {
        MoveFileExW(
            from.as_ptr(),
            to.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if moved == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Refuses a profile whose timestamps cannot survive a JSON round-trip.
///
/// JSON has no `NaN`/`Infinity` literal: serde serializes both to `null`.
/// A `null` `suspected_ts` reads back as "no quarantine mark", so a
/// non-finite value silently CLEARS a quarantine instead of applying one.
/// A non-finite `ts` reads back as "no usable timestamp" and fences the
/// profile. Both are silent degradations of a caller-supplied measurement,
/// so the write is refused explicitly.
fn validate_profile_timestamps(profile: &CapabilityProfile) -> Result<(), StoreError> {
    if profile.ts.is_some_and(|ts| !ts.is_finite()) {
        return Err(StoreError::NonFiniteTimestamp("ts"));
    }
    if profile.suspected_ts.is_some_and(|ts| !ts.is_finite()) {
        return Err(StoreError::NonFiniteTimestamp("suspected_ts"));
    }
    Ok(())
}

fn fresh_doc() -> Value {
    let mut doc = Map::new();
    doc.insert("schema".to_string(), Value::from(HEALTH_DOC_SCHEMA));
    Value::Object(doc)
}

fn schema_ok(doc: &Value) -> bool {
    doc.get("schema").and_then(Value::as_str) == Some(HEALTH_DOC_SCHEMA)
}

/// Known profile fields, the ONLY keys a write may set or clear inside a
/// profile value. Everything else in the pre-existing profile value is
/// preserved untouched (Python `save_health` passthrough semantics, plus
/// per-profile unknown-key retention).
const KNOWN_PROFILE_FIELDS: &[&str] = &[
    "model",
    "ok",
    "error",
    "ttft",
    "total_s",
    "ts",
    "protocol",
    "native_tools",
    "py_repl",
    "vision",
    "context_length",
    "max_output_tokens",
    "limits_source",
    "calibration",
    "suspected_ts",
];

/// Merge a freshly serialized profile over an existing profile value. A known
/// field present in `new` replaces the old value; a known field ABSENT from
/// `new` (an optional field set to None, or `suspected_ts` cleared) removes
/// the key; unknown old keys survive.
fn merge_profile_fields(new: &Value, old: Option<&Value>) -> Value {
    let mut base = old
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let new_object = new.as_object().expect("serialized profile is an object");
    let base_object = base.as_object_mut().expect("base is an object");
    for key in KNOWN_PROFILE_FIELDS {
        match new_object.get(*key) {
            Some(value) => {
                base_object.insert((*key).to_string(), value.clone());
            }
            None => {
                base_object.remove(*key);
            }
        }
    }
    base
}

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs_f64())
        // A pre-epoch clock makes every age huge: everything views stale,
        // which is the fail-open direction.
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_budget::resolve_chars_per_token;
    use serde_json::{json, Value};
    use sha2::{Digest, Sha256};
    use std::fs;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    use tempfile::tempdir;

    fn now_ts() -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs_f64()
    }

    fn profile(model: &str) -> CapabilityProfile {
        CapabilityProfile {
            model: model.to_string(),
            ok: true,
            error: String::new(),
            ttft: Some(0.42),
            total_s: Some(0.61),
            ts: Some(now_ts()),
            protocol: Some("anthropic".to_string()),
            native_tools: Some(true),
            py_repl: None,
            vision: None,
            context_length: Some(200000),
            max_output_tokens: Some(8192),
            limits_source: Some("provider catalog".to_string()),
            calibration: None,
            suspected_ts: None,
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_profile_lock_preserves_existing_bytes_and_retry_replaces_once() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

        let root = tempdir().unwrap();
        let home = root
            .path()
            .join("Données [été]")
            .join("répertoire".repeat(16));
        let store = CapabilityStore::open(&home, "https://x", CapsOptions::default()).unwrap();
        store.store_profile(&profile("before")).unwrap();
        let before = fs::read(store.file_path()).unwrap();
        let reader = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(store.file_path())
            .unwrap();
        assert!(matches!(
            store.store_profile(&profile("after")),
            Err(StoreError::Io(_))
        ));
        assert_eq!(fs::read(store.file_path()).unwrap(), before);
        assert_eq!(fs::read_dir(&home).unwrap().count(), 1);
        drop(reader);
        store.store_profile(&profile("after")).unwrap();
        let fresh = CapabilityStore::open(&home, "https://x", CapsOptions::default()).unwrap();
        for model in ["before", "after"] {
            assert!(matches!(fresh.view(model), View::Measured(_)));
        }
        assert_eq!(fs::read_dir(&home).unwrap().count(), 1);
    }

    #[test]
    fn view_ttl_expiry_forces_fenced() {
        let home = tempdir().unwrap();
        // Options are injected, not read from any environment.
        let store = CapabilityStore::open(
            home.path(),
            "https://x",
            CapsOptions {
                ttl: Duration::from_secs(3600),
                suspected_window: Duration::from_secs(600),
            },
        )
        .unwrap();
        // A fresh profile is measured...
        store.store_profile(&profile("model-a")).unwrap();
        assert_eq!(view_of(&store, "model-a"), ViewKind::Measured);
        // ...inside the TTL boundary and beyond it.
        let mut stale = profile("model-a");
        stale.ts = Some(now_ts() - 3600.0 + 60.0);
        store.store_profile(&stale).unwrap();
        assert_eq!(view_of(&store, "model-a"), ViewKind::Measured);
        let mut expired = profile("model-a");
        expired.ts = Some(now_ts() - 3600.0 - 60.0);
        store.store_profile(&expired).unwrap();
        let view = store.view("model-a");
        assert_eq!(
            view,
            View::Fenced,
            "a profile older than the injected TTL must be treated exactly as missing"
        );
        // The durable row is left in place: only the VIEW fences.
        let raw = fs::read_to_string(store.file_path()).unwrap();
        assert!(raw.contains("model-a"));
        // Same doc, default TTL (7 days): the 1-hour-old profile is fresh again
        // — staleness is a property of the injected options, not the file.
        let defaults = CapabilityStore::open(
            home.path(),
            "https://x",
            CapsOptions {
                ttl: Duration::from_secs(7 * 24 * 3600),
                suspected_window: Duration::from_secs(600),
            },
        )
        .unwrap();
        assert_eq!(view_of(&defaults, "model-a"), ViewKind::Measured);
        // Missing model is fenced.
        assert_eq!(defaults.view("never-seen"), View::Fenced);
    }

    #[test]
    fn corrupt_file_fails_open_to_fenced() {
        let home = tempdir().unwrap();
        let store =
            CapabilityStore::open(home.path(), "https://x", CapsOptions::default()).unwrap();
        let missing = store.view("m");
        assert_eq!(missing, View::Fenced, "missing file must be Fenced");
        fs::write(store.file_path(), b"{ not json").unwrap();
        assert_eq!(store.view("m"), View::Fenced, "non-JSON must be Fenced");
        fs::write(store.file_path(), b"[]").unwrap();
        assert_eq!(
            store.view("m"),
            View::Fenced,
            "non-object JSON must be Fenced"
        );
        fs::write(store.file_path(), b"").unwrap();
        assert_eq!(store.view("m"), View::Fenced, "empty file must be Fenced");
        let foreign = json!({ "schema": "kepik.other/9", "m": { "ok": true } });
        fs::write(store.file_path(), foreign.to_string()).unwrap();
        assert_eq!(
            store.view("m"),
            View::Fenced,
            "foreign schema must be Fenced"
        );
        let no_schema = json!({ "m": { "ok": true } });
        fs::write(store.file_path(), no_schema.to_string()).unwrap();
        assert_eq!(
            store.view("m"),
            View::Fenced,
            "missing schema root must be Fenced"
        );
        // No panic, no state: after restoring a valid doc the view recovers.
        // (A foreign document is deliberately protected from writes — it must
        // be removed by an operator, not silently clobbered; a corrupt file on
        // the other hand fails open to a fresh doc on the next write.)
        fs::remove_file(store.file_path()).unwrap();
        store.store_profile(&profile("m")).unwrap();
        assert_eq!(view_of(&store, "m"), ViewKind::Measured);
    }

    #[test]
    fn endpoint_hash_names_file_like_python() {
        // Python: hashlib.sha256(BASE_URL.rstrip('/').encode()).hexdigest()[:16]
        assert_eq!(endpoint_hash("https://x"), "76d6c019db51ab35");
        assert_eq!(
            endpoint_hash("https://x/"),
            "76d6c019db51ab35",
            "trailing slashes must be rstrip'd before hashing (client.py:114)"
        );
        assert_eq!(endpoint_hash("http://127.0.0.1:8790"), "acfd0e95daeafcab");
        assert_eq!(
            endpoint_hash("https://example.com/api/v1//"),
            "7105cb40ddd328fc"
        );
        for input in [
            "https://x",
            "https://api.openai.com/",
            "https://generativelanguage.googleapis.com",
        ] {
            let hash = endpoint_hash(input);
            assert_eq!(hash.len(), 16, "hash must be exactly 16 hex chars");
            assert!(
                hash.chars().all(|c| c.is_ascii_hexdigit()),
                "hash must be lowercase hex"
            );
        }
        // Golden ground truth: the RAW sha256 of a URL and of the same URL
        // with a trailing slash DO differ — the file-name equality above is
        // normalization (rstrip), not coincidence.
        let bare = Sha256::digest(b"https://x");
        let slashed = Sha256::digest(b"https://x/");
        assert_ne!(hex(bare.as_slice()), hex(slashed.as_slice()));
        // The store file lands at <home>/health-<hash16>.json, identical for
        // both spellings (same endpoint re-keys to the same doc).
        let home = tempdir().unwrap();
        let a = CapabilityStore::open(home.path(), "https://x/", CapsOptions::default()).unwrap();
        let b = CapabilityStore::open(home.path(), "https://x", CapsOptions::default()).unwrap();
        assert_eq!(a.file_path(), b.file_path());
        assert_eq!(
            a.file_path().file_name().unwrap().to_str().unwrap(),
            "health-76d6c019db51ab35.json"
        );
    }

    #[test]
    fn unknown_keys_preserved_on_atomic_write() {
        let home = tempdir().unwrap();
        let store =
            CapabilityStore::open(home.path(), "https://x", CapsOptions::default()).unwrap();
        store.store_profile(&profile("model-a")).unwrap();
        // Seed unknown keys exactly where a previous Python-era doc would have
        // them: at doc root and INSIDE an existing profile.
        let mut doc: Value = serde_json::from_slice(&fs::read(store.file_path()).unwrap()).unwrap();
        doc["doc_note"] = json!(42);
        doc["model-a"]["custom_x"] = json!("keep-me");
        fs::write(store.file_path(), doc.to_string()).unwrap();
        // Writing a DIFFERENT model must preserve both.
        store.store_profile(&profile("model-b")).unwrap();
        // Rewriting model-a itself must preserve its unknown keys too.
        let mut next = profile("model-a");
        next.ok = false;
        next.error = "e".to_string();
        store.store_profile(&next).unwrap();
        let reloaded: Value =
            serde_json::from_slice(&fs::read(store.file_path()).unwrap()).unwrap();
        assert_eq!(reloaded["schema"], "kepik.health/1");
        assert_eq!(reloaded["doc_note"], 42, "doc-root unknown key dropped");
        assert_eq!(
            reloaded["model-a"]["custom_x"], "keep-me",
            "profile-level unknown key dropped"
        );
        assert_eq!(reloaded["model-a"]["ok"], false);
        assert!(reloaded.get("model-b").is_some());
        assert!(reloaded["model-b"].get("custom_x").is_none());
        // Unknown keys ride the ATOMIC write path: the rename leaves a finished
        // doc and no temp litter in the home directory.
        let entries: Vec<_> = fs::read_dir(home.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["health-76d6c019db51ab35.json".to_string()]);
    }

    #[test]
    fn suspected_ts_quarantines_view_for_10min() {
        let home = tempdir().unwrap();
        let store =
            CapabilityStore::open(home.path(), "https://x", CapsOptions::default()).unwrap();
        let base = profile("model-q");
        store.store_profile(&base).unwrap();
        assert_eq!(view_of(&store, "model-q"), ViewKind::Measured);
        // Suspected just now: inside the 10-minute window -> quarantined.
        let mut nowish = base.clone();
        nowish.suspected_ts = Some(now_ts());
        store.store_profile(&nowish).unwrap();
        assert_eq!(store.view("model-q"), View::Fenced);
        // Suspected 5 minutes ago: still inside the window -> quarantined.
        let mut five = base.clone();
        five.suspected_ts = Some(now_ts() - 300.0);
        store.store_profile(&five).unwrap();
        assert_eq!(store.view("model-q"), View::Fenced);
        // Suspected 11 minutes ago: outside the window; profile is fresh
        // again (stale-fenced is a probe-trigger concern, not a poison mark).
        let mut eleven = base.clone();
        eleven.suspected_ts = Some(now_ts() - 660.0);
        store.store_profile(&eleven).unwrap();
        assert_eq!(view_of(&store, "model-q"), ViewKind::Measured);
        // A shorter injected window re-quarantines the same row.
        let fast = CapabilityStore::open(
            home.path(),
            "https://x",
            CapsOptions {
                ttl: Duration::from_secs(7 * 24 * 3600),
                suspected_window: Duration::from_secs(120),
            },
        )
        .unwrap();
        // Suspected 5 minutes ago: OUTSIDE the injected 120 s window (Measured
        // there) but INSIDE the default 600 s window (quarantined there). The
        // window is an injected option, not a file property.
        let mut far = base.clone();
        far.suspected_ts = Some(now_ts() - 300.0);
        store.store_profile(&far).unwrap();
        assert_eq!(view_of(&fast, "model-q"), ViewKind::Measured);
        assert_eq!(store.view("model-q"), View::Fenced);
        // The durable mark survives clear-then-set round-trips and a write
        // path that clears it releases the view.
        store.clear_suspected("model-q").unwrap();
        assert_eq!(view_of(&store, "model-q"), ViewKind::Measured);
        store.set_suspected("model-q", now_ts()).unwrap();
        assert_eq!(store.view("model-q"), View::Fenced);
        // set/clear on a missing row refuses instead of fabricating one.
        assert!(matches!(
            store.set_suspected("nope", now_ts()),
            Err(StoreError::MissingProfile(_))
        ));
    }

    #[test]
    fn calibration_passthrough_to_resolve_chars_per_token() {
        let home = tempdir().unwrap();
        let store =
            CapabilityStore::open(home.path(), "https://x", CapsOptions::default()).unwrap();
        let mut measured = profile("model-c");
        measured.calibration = Some(vec![4.0, 2.0, 6.0]);
        store.store_profile(&measured).unwrap();
        let View::Measured(roundtrip) = store.view("model-c") else {
            panic!("fresh calibrated profile must be Measured");
        };
        // The running median (Python `_median`: sorted, middle value) is what
        // the engine feeds resolve_chars_per_token at the boundary.
        let samples = roundtrip.calibration.unwrap();
        assert_eq!(samples, vec![4.0, 2.0, 6.0]);
        assert_eq!(calibration_median(&samples), Some(4.0));
        assert_eq!(calibration_median(&[2.0, 4.0]), Some(3.0));
        let chars_per_token = resolve_chars_per_token(calibration_median(&samples));
        assert_eq!(chars_per_token, 4.0);
        // Uncalibrated profile -> conservative 3.0 fallback via the SAME
        // boundary call (the pure resolver owns the fallback).
        store.store_profile(&profile("model-d")).unwrap();
        let View::Measured(uncalibrated) = store.view("model-d") else {
            panic!("expected Measured");
        };
        assert_eq!(
            resolve_chars_per_token(
                uncalibrated
                    .calibration
                    .as_deref()
                    .and_then(calibration_median)
            ),
            3.0
        );
        // A malformed calibration in the doc is lenient (fail-open): the
        // profile stays Measured, the calibration simply counts as absent.
        let mut doc: Value = serde_json::from_slice(&fs::read(store.file_path()).unwrap()).unwrap();
        doc["model-c"]["calibration"] = json!("not-a-list");
        fs::write(store.file_path(), doc.to_string()).unwrap();
        let View::Measured(lenient) = store.view("model-c") else {
            panic!("malformed calibration must not fence an otherwise valid profile");
        };
        assert_eq!(lenient.calibration, None);
    }

    // -- helpers -----------------------------------------------------------

    #[derive(Debug, PartialEq)]
    enum ViewKind {
        Measured,
    }

    fn view_of(store: &CapabilityStore, model: &str) -> ViewKind {
        match store.view(model) {
            View::Fenced => panic!("expected Measured for {model}, got Fenced"),
            View::Measured(_) => ViewKind::Measured,
        }
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

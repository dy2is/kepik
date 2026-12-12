//! Compare a snapshot of model-card claims with operator-reviewed, local
//! model-card archives.
//!
//! For every model record in the snapshot this checks that the archived
//! `{model_id}.md` card hashes to the digest the snapshot recorded, and that the
//! card's `## Endpoints` table agrees with every endpoint claim the snapshot
//! makes about that model. A match is reported as a count of endpoint claims
//! across archived cards.
//!
//! What this tool explicitly does NOT establish (and says so in its output):
//! * provenance or authenticity — a matching SHA-256 identifies the archived
//!   *bytes*, so it says nothing about who wrote them or whether they really
//!   came from the advertised URL;
//! * observation freshness — the timestamp is validated as a plausible unsigned
//!   64-bit epoch second and never compared with any clock, so a stale card that
//!   matches its digest is still a match;
//! * live API support — a card is a human-read documentation snapshot, not a
//!   probe, so a `Supported` row proves what the card said, not what the endpoint
//!   does today;
//! * that any endpoint is reachable, credentialed or enabled for this operator.
//!
//! A `Matched …` line is a bytes-and-layout comparison, not a gate approval.
//!
//! The accepted card format is deliberately NARROW, because widening it turns
//! non-evidence into evidence: exactly one literal `## Endpoints` heading
//! followed by an `Endpoint | Route | Support` table (only the Route column
//! identifies paths; Endpoint labels are ignored), or a two-column
//! `Endpoint | Support` / `Endpoint | Status` table whose FIRST column holds the
//! paths directly. Rows need leading and trailing pipes, the table must be the
//! only content in that section, paths must be plain versioned API paths or
//! single-backtick code spans, and target statuses must be the literal
//! `Supported` / `Not supported`. Every other layout is refused.
//!
//! Inputs are read through pinned `O_NOFOLLOW` directory descriptors: no path
//! component may be a symlink or `..`, and every card must be a regular file of
//! at most 256 KiB. This is POSIX work (rustix), matching the Python tool's
//! refusal to run without `O_NOFOLLOW` / `O_DIRECTORY` / `O_NONBLOCK`.
//!
//! Ported from `scripts/kepik-verify-openai-model-evidence.py`. That tool had no
//! companion offline test, so the refusals below are drawn from its source.

use crate::support::{sha256_hex, ExitCode, ToolError, ToolResult};
use regex::Regex;
use rustix::fs::{fstat, open, openat, FileType, Mode, OFlags};
use serde::de::{self, DeserializeSeed, Deserializer, Error as _, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fmt;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::path::{Component, Path};
use std::sync::OnceLock;

/// Every input (snapshot and each card) is capped at 256 KiB, read one byte
/// beyond the cap so an oversized or growing file is refused, not truncated.
const MAX_FILE_BYTES: u64 = 256 * 1024;
const MAX_MODELS: usize = 256;
const MAX_TABLE_ROWS: usize = 256;
const SOURCE: &str = "https://developers.openai.com/api/docs/models/";
/// The only two routes whose support a snapshot may claim, and the claim key
/// that names each. Any other route in a card is parsed but carries no claim.
const ENDPOINTS: [(&str, &str); 2] = [
    ("responses", "v1/responses"),
    ("chat_completions", "v1/chat/completions"),
];
const REQUIRED_FIELDS: [&str; 4] = [
    "model_id",
    "source_url",
    "observed_at_unix_s",
    "source_sha256",
];
const OPTIONAL_FIELDS: [&str; 2] = ["responses", "chat_completions"];
const USAGE: &str =
    "usage: kepik-devtools model-evidence <snapshot.json> <archived-cards-directory>";

/// The subcommand contract type `fn(&[String]) -> ToolResult<ExitCode>`, named
/// for readability (the same shape every module in this crate exposes).
type Handler = fn(&[String]) -> ToolResult<ExitCode>;

/// The subcommands this module contributes to the `kepik-devtools` binary.
pub fn subcommands() -> Vec<(&'static str, Handler)> {
    vec![("model-evidence", run)]
}

fn run(argv: &[String]) -> ToolResult<ExitCode> {
    let [snapshot, archive] = argv else {
        return Err(ToolError::new(format!(
            "{USAGE}; expected 2 arguments, got {}",
            argv.len()
        )));
    };
    match verify(Path::new(snapshot), Path::new(archive)) {
        Ok(summary) => {
            println!("{}", summary.line());
            Ok(ExitCode::Ok)
        }
        Err(refusal) => {
            // A refusal is a finding about the evidence (exit 1), not a usage
            // error: the operator invoked the tool correctly, the evidence failed.
            eprintln!("kepik-devtools model-evidence: verification failed: {refusal}.");
            Ok(ExitCode::Findings)
        }
    }
}

struct Summary {
    models: usize,
    claims: usize,
}

impl Summary {
    fn line(&self) -> String {
        format!(
            "Matched {} endpoint claim(s) across {} archived model card(s). A matching digest \
             identifies the archived bytes only, not their origin or authenticity; observation \
             freshness was not checked.",
            self.claims, self.models
        )
    }
}

// ---------------------------------------------------------------------------
// Strict snapshot JSON.
//
// `support::read_json` (and `serde_json::from_str`) silently keep the last of a
// duplicate key and accept floats; the snapshot format refuses both. This
// visitor reproduces the Python `object_pairs_hook` / `parse_int` / `parse_float`
// refusals at every nesting depth. It is tool policy, not a copy of a support
// primitive. NOTE: `ping_check` now carries a near-identical strict visitor with
// a *different* number policy (it allows floats); a shared, policy-parameterized
// strict-JSON reader should be promoted into `support` — reported in `needs`.
// ---------------------------------------------------------------------------

struct StrictSeed;

impl<'de> DeserializeSeed<'de> for StrictSeed {
    type Value = Value;
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(StrictVisitor)
    }
}

struct StrictVisitor;

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a snapshot JSON value")
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }
    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Value, E> {
        Ok(Value::Number(value.into()))
    }
    // A negative integer token (including `-0`) is never an unsigned counter.
    fn visit_i64<E: de::Error>(self, _value: i64) -> Result<Value, E> {
        Err(E::custom(
            "snapshot integers must be unsigned 64-bit values",
        ))
    }
    // A float token, or an integer too large for u64 (serde_json falls back to
    // f64), is refused: every snapshot number is an unsigned 64-bit integer.
    fn visit_f64<E: de::Error>(self, _value: f64) -> Result<Value, E> {
        Err(E::custom(
            "snapshot numbers must be unsigned 64-bit integers",
        ))
    }
    fn visit_str<E: de::Error>(self, value: &str) -> Result<Value, E> {
        Ok(Value::String(value.to_owned()))
    }
    fn visit_string<E: de::Error>(self, value: String) -> Result<Value, E> {
        Ok(Value::String(value))
    }
    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut out = Vec::new();
        while let Some(value) = seq.next_element_seed(StrictSeed)? {
            out.push(value);
        }
        Ok(Value::Array(out))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut object = Map::new();
        while let Some(key) = map.next_key_seed(StrictSeed)? {
            let key = match key {
                Value::String(key) => key,
                _ => return Err(A::Error::custom("snapshot object key is not a string")),
            };
            if object.contains_key(&key) {
                return Err(A::Error::custom(format!("duplicate snapshot key {key:?}")));
            }
            object.insert(key, map.next_value_seed(StrictSeed)?);
        }
        Ok(Value::Object(object))
    }
}

/// Only this module's visitor raises data-category errors while parsing a
/// snapshot, so a data error carries a policy message worth keeping; everything
/// else is malformed JSON. serde_json appends " at line L column C", which is
/// dropped from the policy message but kept for genuine syntax errors.
fn classify_snapshot_error(error: &serde_json::Error) -> String {
    if error.classify() == serde_json::error::Category::Data {
        let text = error.to_string();
        return text.split(" at line ").next().unwrap_or(&text).to_owned();
    }
    format!("malformed snapshot JSON: {error}")
}

fn parse_snapshot(raw: &[u8]) -> ToolResult<Vec<Value>> {
    let text = std::str::from_utf8(raw)
        .map_err(|_| ToolError::new("malformed snapshot JSON: the snapshot is not UTF-8"))?;
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let value = StrictSeed
        .deserialize(&mut deserializer)
        .map_err(|error| ToolError::new(classify_snapshot_error(&error)))?;
    deserializer
        .end()
        .map_err(|error| ToolError::new(classify_snapshot_error(&error)))?;

    let object = match value {
        Value::Object(object) => object,
        _ => return Err(schema_refusal()),
    };
    if object.len() != 2 || !object.contains_key("schema_version") || !object.contains_key("models")
    {
        return Err(schema_refusal());
    }
    match object.get("schema_version") {
        Some(version) if version.is_u64() && version.as_u64() == Some(1) => {}
        _ => return Err(schema_refusal()),
    }
    let models = match object.get("models") {
        Some(Value::Array(models)) => models.clone(),
        _ => return Err(schema_refusal()),
    };
    if models.len() > MAX_MODELS {
        return Err(schema_refusal());
    }
    // Strengthening over Python, which returned exit 0 for an empty snapshot:
    // a comparison over zero models establishes nothing. See
    // `an_empty_snapshot_is_not_evidence`.
    if models.is_empty() {
        return Err(ToolError::new(
            "the snapshot lists no models, so nothing is compared; an empty snapshot is not evidence",
        ));
    }
    Ok(models)
}

fn schema_refusal() -> ToolError {
    ToolError::new("expected a version 1 snapshot with at most 256 models")
}

// ---------------------------------------------------------------------------
// Model-record validation.
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct Claim {
    name: String,
    digest: String,
    responses: Option<bool>,
    chat_completions: Option<bool>,
}

fn validate_model(record: &Value, seen: &mut HashSet<String>) -> ToolResult<Claim> {
    let object = record
        .as_object()
        .ok_or_else(|| ToolError::new("invalid model record fields: a record must be an object"))?;
    for key in object.keys() {
        if !REQUIRED_FIELDS.contains(&key.as_str()) && !OPTIONAL_FIELDS.contains(&key.as_str()) {
            return Err(ToolError::new(format!(
                "invalid model record fields: unknown field {key:?}"
            )));
        }
    }
    for field in REQUIRED_FIELDS {
        if !object.contains_key(field) {
            return Err(ToolError::new(format!(
                "invalid model record fields: missing field {field:?}"
            )));
        }
    }

    let name = object
        .get("model_id")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::new("invalid exact model slug: model_id must be a string"))?;
    if !slug().is_match(name) || name.contains("..") {
        return Err(ToolError::new(format!(
            "invalid exact model slug: {name:?}"
        )));
    }
    if !seen.insert(name.to_owned()) {
        return Err(ToolError::new(format!(
            "duplicate exact model slug: {name:?}"
        )));
    }

    let expected_url = format!("{SOURCE}{name}.md");
    if object.get("source_url").and_then(Value::as_str) != Some(expected_url.as_str()) {
        return Err(ToolError::new(format!(
            "invalid exact source URL: expected {expected_url:?}"
        )));
    }

    let observed_ok = object
        .get("observed_at_unix_s")
        .is_some_and(|v| v.is_u64() && v.as_u64().is_some_and(|n| n > 0));
    if !observed_ok {
        return Err(ToolError::new(
            "observation time must be a positive unsigned 64-bit UTC epoch second",
        ));
    }

    let digest = object
        .get("source_sha256")
        .and_then(Value::as_str)
        .filter(|d| digest_re().is_match(d))
        .ok_or_else(|| {
            ToolError::new("invalid lowercase SHA-256 digest: expected 64 lowercase hex characters")
        })?
        .to_owned();

    let responses = endpoint_claim(object, "responses")?;
    let chat_completions = endpoint_claim(object, "chat_completions")?;
    Ok(Claim {
        name: name.to_owned(),
        digest,
        responses,
        chat_completions,
    })
}

fn endpoint_claim(object: &Map<String, Value>, key: &str) -> ToolResult<Option<bool>> {
    match object.get(key) {
        None => Ok(None),
        Some(value) => value.as_bool().map(Some).ok_or_else(|| {
            ToolError::new(format!(
                "endpoint claims must be boolean: {key:?} is not true or false"
            ))
        }),
    }
}

// ---------------------------------------------------------------------------
// Card layout. The narrowness here is the whole point: every deviation is a
// refusal, never a lenient reinterpretation.
// ---------------------------------------------------------------------------

fn endpoint_section(raw: &[u8]) -> ToolResult<Vec<String>> {
    let text = std::str::from_utf8(raw).map_err(|_| ToolError::new("archive is not UTF-8"))?;
    let text = text.replace("\r\n", "\n");
    if text.starts_with('\u{feff}') {
        return Err(ToolError::new(
            "unsupported control characters in archive: leading byte-order mark",
        ));
    }
    for (index, line) in text.split('\n').enumerate() {
        if let Some(ch) = line
            .chars()
            .find(|c| matches!(c, '\u{0}'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{7f}'))
        {
            return Err(ToolError::new(format!(
                "unsupported control characters in archive: line {} contains U+{:04X}",
                index + 1,
                ch as u32
            )));
        }
    }

    let lines: Vec<&str> = text.split('\n').collect();
    let mut cursor = 0usize;
    if text.starts_with("---\n") {
        // Skip YAML front matter through its closing delimiter; an unterminated
        // block is refused rather than scanned as body.
        cursor = 1;
        let mut closed = false;
        let mut probe = cursor;
        while probe < lines.len() {
            if lines[probe] == "---" || lines[probe] == "..." {
                cursor = probe + 1;
                closed = true;
                break;
            }
            probe += 1;
        }
        if !closed {
            return Err(ToolError::new("unterminated archive front matter"));
        }
    }

    let mut section: Vec<String> = Vec::new();
    let mut found = false;
    let mut active = false;
    let mut fence: Option<String> = None;
    while cursor < lines.len() {
        let line = lines[cursor];
        cursor += 1;
        let marker = fence_re().captures(line);
        if let Some(open_run) = fence.clone() {
            if let Some(caps) = &marker {
                let run = caps.get(1).unwrap().as_str();
                let rest = caps.get(2).unwrap().as_str();
                if run.starts_with(open_run.as_str()) && rest.trim_matches([' ', '\t']).is_empty() {
                    fence = None;
                }
            }
            continue;
        }
        if let Some(caps) = &marker {
            let run = caps.get(1).unwrap().as_str();
            let rest = caps.get(2).unwrap().as_str();
            if active || (run.starts_with('`') && rest.contains('`')) {
                return Err(ToolError::new("unexpected fence in archive format"));
            }
            fence = Some(run.to_owned());
            continue;
        }
        if line.contains("<!--") || html_lead().is_match(line) {
            return Err(ToolError::new(
                "raw HTML is outside the supported archive format",
            ));
        }
        if let Some(caps) = heading_re().captures(line) {
            let marks = caps.get(1).unwrap().as_str();
            // Only H1/H2 are section boundaries; an H3+ line inside the section
            // is body content and will fail the table-row check below.
            if marks.len() <= 2 {
                active = false;
                let title = heading_title(caps.get(2).map(|m| m.as_str()).unwrap_or(""));
                if marks == "##" && title == "Endpoints" {
                    if found || line != "## Endpoints" {
                        return Err(ToolError::new("duplicate or nonliteral Endpoints heading"));
                    }
                    found = true;
                    active = true;
                }
                continue;
            }
        }
        if active {
            section.push(line.to_owned());
        }
    }
    if fence.is_some() || !found {
        return Err(ToolError::new(
            "missing Endpoints heading or unterminated fence",
        ));
    }
    Ok(section)
}

/// Strip a trailing ATX closing sequence (`[ \t]+#+$`) after right-trimming
/// spaces/tabs, exactly as the Python title normalization does.
fn heading_title(raw: &str) -> String {
    let trimmed = raw.trim_end_matches([' ', '\t']);
    close_hash().replace(trimmed, "").into_owned()
}

fn cells(line: &str) -> ToolResult<Vec<String>> {
    if !row_lead().is_match(line) {
        return Err(ToolError::new("expected a top-level Endpoints table row"));
    }
    let row = line.trim_matches([' ', '\t']);
    if !row.ends_with('|') || row.contains("\\|") {
        return Err(ToolError::new(
            "missing or escaped Endpoints table row boundary",
        ));
    }
    let inner = row.get(1..row.len().saturating_sub(1)).unwrap_or("");
    let parts: Vec<String> = inner
        .splitn(4, '|')
        .map(|cell| cell.trim_matches([' ', '\t']).to_owned())
        .collect();
    if !(2..=3).contains(&parts.len()) || parts.iter().any(|cell| cell.is_empty()) {
        return Err(ToolError::new("malformed Endpoints table cells"));
    }
    Ok(parts)
}

fn endpoint_facts(raw: &[u8]) -> ToolResult<Vec<(&'static str, bool)>> {
    let mut section = endpoint_section(raw)?;
    while section
        .last()
        .is_some_and(|line| line.trim_matches([' ', '\t']).is_empty())
    {
        section.pop();
    }
    let start = section
        .iter()
        .position(|line| !line.trim_matches([' ', '\t']).is_empty())
        .unwrap_or(section.len());
    let count = section.len() - start;
    if !(2..=MAX_TABLE_ROWS + 2).contains(&count) {
        return Err(ToolError::new(
            "expected one Endpoints table with at most 256 data rows",
        ));
    }
    let header = cells(&section[start])?;
    let separator = cells(&section[start + 1])?;
    let route_column = if header == ["Endpoint", "Route", "Support"] {
        1
    } else if header == ["Endpoint", "Support"] || header == ["Endpoint", "Status"] {
        0
    } else {
        return Err(ToolError::new("invalid Endpoints table header"));
    };
    if separator.len() != header.len() || !separator.iter().all(|cell| sep_cell().is_match(cell)) {
        return Err(ToolError::new(
            "invalid Endpoints table header or separator",
        ));
    }

    let mut facts: Vec<(&'static str, bool)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for line in &section[start + 2..] {
        let row = cells(line)?;
        if row.len() != header.len() {
            return Err(ToolError::new("invalid Endpoints table row width"));
        }
        let mut path = row[route_column].as_str();
        let status = row[route_column + 1].as_str();
        if code_span().is_match(path) {
            path = &path[1..path.len() - 1];
        }
        if !api_path().is_match(path) {
            return Err(ToolError::new(format!(
                "invalid endpoint path in table: {path:?}"
            )));
        }
        if !seen.insert(path.to_owned()) {
            return Err(ToolError::new(format!(
                "duplicate Endpoints table row: {path:?}"
            )));
        }
        if let Some(target) = target_route(path) {
            let supported = match status {
                "Supported" => true,
                "Not supported" => false,
                _ => {
                    return Err(ToolError::new(format!(
                        "target endpoint {target} lacks an explicit support status: {status:?}"
                    )))
                }
            };
            facts.push((target, supported));
        }
    }
    Ok(facts)
}

fn target_route(path: &str) -> Option<&'static str> {
    match path {
        "v1/responses" => Some("v1/responses"),
        "v1/chat/completions" => Some("v1/chat/completions"),
        _ => None,
    }
}

fn status_word(supported: bool) -> &'static str {
    if supported {
        "Supported"
    } else {
        "Not supported"
    }
}

// ---------------------------------------------------------------------------
// Pinned, no-follow reads.
// ---------------------------------------------------------------------------

/// Open every component of `path` with `O_NOFOLLOW | O_DIRECTORY`, pinning each
/// parent while opening its child, so a symlink or a `..` anywhere is refused
/// and pathname checks cannot be raced by replacements.
fn open_directory_chain(path: &Path) -> ToolResult<OwnedFd> {
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(ToolError::at(
            &path.display().to_string(),
            "parent path components are not allowed",
        ));
    }
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let anchor = if path.is_absolute() { "/" } else { "." };
    let mut fd = open(anchor, flags, Mode::empty()).map_err(|error| {
        ToolError::at(
            &path.display().to_string(),
            format!("cannot open directory anchor: {error}"),
        )
    })?;
    let mut components = path.components();
    if path.is_absolute() {
        components.next();
    }
    for component in components {
        fd = openat(&fd, component.as_os_str(), flags, Mode::empty()).map_err(|error| {
            ToolError::at(
                &path.display().to_string(),
                format!("cannot open directory component without following symlinks: {error}"),
            )
        })?;
    }
    Ok(fd)
}

/// Read one regular file of at most 256 KiB from a pinned directory descriptor,
/// never following a symlink and never blocking on a FIFO.
fn read_card(directory: &OwnedFd, name: &OsStr) -> ToolResult<Vec<u8>> {
    if name.is_empty() || name == OsStr::new(".") || name == OsStr::new("..") {
        return Err(ToolError::new(
            "expected a file name, not a directory component",
        ));
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = openat(directory, name, flags, Mode::empty()).map_err(|error| {
        ToolError::new(format!("cannot open without following symlinks: {error}"))
    })?;
    let stat = fstat(&fd).map_err(|error| ToolError::new(format!("cannot stat: {error}")))?;
    let size = u64::try_from(stat.st_size).unwrap_or(u64::MAX);
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile || size > MAX_FILE_BYTES {
        return Err(ToolError::new(
            "input must be a regular file of at most 256 KiB",
        ));
    }
    let file = std::fs::File::from(fd);
    let mut buffer = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut buffer)
        .map_err(|error| ToolError::new(format!("cannot read: {error}")))?;
    if buffer.len() as u64 > MAX_FILE_BYTES {
        return Err(ToolError::new("input exceeds 256 KiB"));
    }
    Ok(buffer)
}

// ---------------------------------------------------------------------------
// Verification.
// ---------------------------------------------------------------------------

fn verify(snapshot_path: &Path, archive_dir: &Path) -> ToolResult<Summary> {
    let parent = snapshot_path.parent().unwrap_or_else(|| Path::new("."));
    let snapshot_dir = open_directory_chain(parent).map_err(|error| {
        ToolError::new(format!(
            "cannot safely read snapshot file {}: {error}",
            snapshot_path.display()
        ))
    })?;
    let snapshot_name = snapshot_path.file_name().ok_or_else(|| {
        ToolError::new(format!(
            "cannot safely read snapshot file {}: no file name",
            snapshot_path.display()
        ))
    })?;
    let raw = read_card(&snapshot_dir, snapshot_name).map_err(|error| {
        ToolError::new(format!(
            "cannot safely read snapshot file {}: {error}",
            snapshot_path.display()
        ))
    })?;
    let models = parse_snapshot(&raw)?;

    let archive = open_directory_chain(archive_dir).map_err(|error| {
        ToolError::new(format!(
            "cannot safely open archive directory {}: {error}",
            archive_dir.display()
        ))
    })?;

    let mut seen: HashSet<String> = HashSet::new();
    let mut claims = 0usize;
    for (offset, record) in models.iter().enumerate() {
        let index = offset + 1;
        let claim = validate_model(record, &mut seen)
            .map_err(|error| ToolError::new(format!("model record {index}: {error}")))?;
        let card_name = format!("{}.md", claim.name);
        let card = read_card(&archive, OsStr::new(&card_name)).map_err(|error| {
            ToolError::new(format!(
                "model record {index}: cannot safely read archive {card_name}: {error}"
            ))
        })?;
        // Hash the exact bytes that were read and will be parsed, so the digest
        // and the layout check can never diverge.
        let digest = sha256_hex(&card);
        if digest != claim.digest {
            return Err(ToolError::new(format!(
                "model record {index}: archived card {card_name} hashes to {digest}, not the \
                 recorded source_sha256 {}",
                claim.digest
            )));
        }
        let facts = endpoint_facts(&card).map_err(|error| {
            ToolError::new(format!("model record {index} ({card_name}): {error}"))
        })?;
        for (key, route) in ENDPOINTS {
            let claimed = match key {
                "responses" => claim.responses,
                _ => claim.chat_completions,
            };
            if let Some(value) = claimed {
                let fact = facts
                    .iter()
                    .find(|(r, _)| *r == route)
                    .map(|(_, supported)| *supported)
                    .ok_or_else(|| {
                        ToolError::new(format!(
                            "model record {index} ({card_name}): missing required endpoint row for {route}"
                        ))
                    })?;
                if fact != value {
                    return Err(ToolError::new(format!(
                        "model record {index} ({card_name}): endpoint support claim for {route} \
                         does not match the card (card says {}, snapshot claims {})",
                        status_word(fact),
                        status_word(value)
                    )));
                }
                claims += 1;
            }
        }
    }
    // Strengthening over Python, which exited 0 after matching zero claims: a
    // run that compared no endpoint claim is not evidence. See
    // `a_run_that_matched_no_claim_is_not_evidence`.
    if claims == 0 {
        return Err(ToolError::new(
            "no endpoint claim was matched across the archived cards; a run that compares nothing is not evidence",
        ));
    }
    Ok(Summary {
        models: models.len(),
        claims,
    })
}

// ---------------------------------------------------------------------------
// Compiled card patterns. Anchored with \A..\z for Python `fullmatch` semantics
// (no trailing-newline leniency).
// ---------------------------------------------------------------------------

fn compiled(slot: &'static OnceLock<Regex>, pattern: &'static str) -> &'static Regex {
    slot.get_or_init(|| Regex::new(pattern).expect("card patterns are literals and always compile"))
}

fn slug() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    compiled(&R, r"\A[a-z0-9][a-z0-9._-]{0,127}\z")
}
fn digest_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    compiled(&R, r"\A[0-9a-f]{64}\z")
}
fn api_path() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    compiled(&R, r"\Av[0-9]+(?:/[a-z0-9_-]+)+\z")
}
fn heading_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    compiled(&R, r"\A {0,3}(#{1,6})(?:[ \t]+(.*))?\z")
}
fn fence_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    compiled(&R, r"\A {0,3}(`{3,}|~{3,})(.*)\z")
}
fn row_lead() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    compiled(&R, r"\A {0,3}\|")
}
fn html_lead() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    compiled(&R, r"\A *<[!?/A-Za-z]")
}
fn sep_cell() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    compiled(&R, r"\A:?-{3,}:?\z")
}
fn code_span() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    compiled(&R, r"\A`[^`]+`\z")
}
fn close_hash() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    compiled(&R, r"[ \t]+#+\z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    const PREFIX: &str = "https://developers.openai.com/api/docs/models/";

    /// A card that satisfies the narrow format and carries both target routes.
    const VALID_CARD: &str = "## Endpoints\n\n\
         | Endpoint | Route | Support |\n\
         | --- | --- | --- |\n\
         | Responses | `v1/responses` | Supported |\n\
         | Chat | v1/chat/completions | Not supported |\n";

    fn three_col(rows: &str) -> String {
        format!("## Endpoints\n\n| Endpoint | Route | Support |\n| --- | --- | --- |\n{rows}\n")
    }

    fn facts_of(text: &str) -> ToolResult<Vec<(&'static str, bool)>> {
        endpoint_facts(text.as_bytes())
    }

    fn refusal_of(text: &str) -> String {
        match endpoint_facts(text.as_bytes()) {
            Ok(facts) => panic!("expected a refusal, got facts {facts:?}"),
            Err(error) => error.0,
        }
    }

    fn record(name: &str) -> Value {
        serde_json::json!({
            "model_id": name,
            "source_url": format!("{PREFIX}{name}.md"),
            "observed_at_unix_s": 1_765_000_000u64,
            "source_sha256": "0".repeat(64),
            "responses": true,
        })
    }

    fn validate(value: &Value) -> ToolResult<Claim> {
        validate_model(value, &mut HashSet::new())
    }

    fn record_refusal(value: &Value) -> String {
        match validate(value) {
            Ok(_) => panic!("expected a refusal"),
            Err(error) => error.0,
        }
    }

    fn model_for(name: &str, card: &str, responses: Option<bool>, chat: Option<bool>) -> Value {
        let mut model = serde_json::json!({
            "model_id": name,
            "source_url": format!("{PREFIX}{name}.md"),
            "observed_at_unix_s": 1_765_000_000u64,
            "source_sha256": sha256_hex(card.as_bytes()),
        });
        if let Some(value) = responses {
            model["responses"] = serde_json::json!(value);
        }
        if let Some(value) = chat {
            model["chat_completions"] = serde_json::json!(value);
        }
        model
    }

    fn snapshot_of(models: &[Value]) -> String {
        serde_json::json!({ "schema_version": 1, "models": models }).to_string()
    }

    /// Write a snapshot and an archive of cards into a disposable tree.
    fn fixture(dir: &Path, snapshot_json: &str, cards: &[(&str, &str)]) -> (PathBuf, PathBuf) {
        let archive = dir.join("archive");
        fs::create_dir_all(&archive).expect("mkdir archive");
        for (name, text) in cards {
            fs::write(archive.join(format!("{name}.md")), text).expect("write card");
        }
        let snapshot = dir.join("snapshot.json");
        fs::write(&snapshot, snapshot_json).expect("write snapshot");
        (snapshot, archive)
    }

    fn verify_refusal(snapshot: &Path, archive: &Path) -> String {
        match verify(snapshot, archive) {
            Ok(summary) => panic!("expected a refusal, got {} claims", summary.claims),
            Err(error) => error.0,
        }
    }

    // -- card layout: the accepted narrow formats --------------------------

    #[test]
    fn a_three_column_card_with_code_span_routes_is_evidence() {
        let facts = facts_of(VALID_CARD).expect("valid card");
        assert_eq!(
            facts,
            vec![("v1/responses", true), ("v1/chat/completions", false)]
        );
    }

    #[test]
    fn a_two_column_endpoint_support_card_reads_paths_from_the_first_column() {
        let card = "## Endpoints\n\n| Endpoint | Support |\n| --- | --- |\n\
                    | v1/responses | Supported |\n| v1/chat/completions | Not supported |\n";
        assert_eq!(
            facts_of(card).expect("valid card"),
            vec![("v1/responses", true), ("v1/chat/completions", false)]
        );
    }

    #[test]
    fn a_two_column_endpoint_status_card_is_also_accepted() {
        let card = "## Endpoints\n\n| Endpoint | Status |\n| --- | --- |\n\
                    | `v1/responses` | Not supported |\n";
        assert_eq!(
            facts_of(card).expect("valid card"),
            vec![("v1/responses", false)]
        );
    }

    #[test]
    fn only_the_route_column_identifies_paths_and_labels_are_ignored() {
        // The Endpoint label looks like a route but must be ignored; the Route
        // column is the only source of paths.
        let card = three_col("| v1/chat/completions | v1/responses | Supported |");
        assert_eq!(
            facts_of(&card).expect("valid card"),
            vec![("v1/responses", true)]
        );
    }

    #[test]
    fn a_non_target_route_carries_no_claim_even_with_an_odd_status() {
        let card = three_col("| Models | v1/models | whatever |");
        assert_eq!(facts_of(&card).expect("valid card"), vec![]);
    }

    #[test]
    fn crlf_line_endings_and_front_matter_are_accepted() {
        let card = "---\ntitle: model\n---\r\n## Endpoints\r\n\r\n\
                    | Endpoint | Route | Support |\r\n| --- | --- | --- |\r\n\
                    | R | v1/responses | Supported |\r\n";
        assert_eq!(
            facts_of(card).expect("valid card"),
            vec![("v1/responses", true)]
        );
    }

    #[test]
    fn a_heading_inside_a_closed_fence_is_not_a_heading() {
        let card = "~~~\n## Endpoints\n~~~\n\n## Endpoints\n\n\
                    | Endpoint | Route | Support |\n| --- | --- | --- |\n\
                    | R | v1/responses | Supported |\n";
        assert_eq!(
            facts_of(card).expect("valid card"),
            vec![("v1/responses", true)]
        );
    }

    // -- card layout: refusals ---------------------------------------------

    #[test]
    fn a_card_without_the_endpoints_heading_is_not_evidence() {
        let card = "| Endpoint | Route | Support |\n| --- | --- | --- |\n\
                    | R | v1/responses | Supported |\n";
        assert!(refusal_of(card).contains("missing Endpoints heading"));
    }

    #[test]
    fn two_endpoints_headings_are_not_evidence() {
        let card = format!("{VALID_CARD}\n## Endpoints\n\n| Endpoint | Route | Support |\n");
        assert!(refusal_of(&card).contains("duplicate or nonliteral Endpoints heading"));
    }

    #[test]
    fn a_heading_that_only_reads_as_endpoints_is_not_the_literal_heading() {
        for heading in [
            "## Endpoints ##",
            "## Endpoints ",
            " ## Endpoints",
            "##  Endpoints",
        ] {
            let card = format!("{heading}\n\n| Endpoint | Route | Support |\n| --- | --- | --- |\n| R | v1/responses | Supported |\n");
            assert!(
                refusal_of(&card).contains("duplicate or nonliteral Endpoints heading"),
                "heading {heading:?} must be refused"
            );
        }
    }

    #[test]
    fn a_lowercase_or_tab_indented_heading_is_not_the_endpoints_heading() {
        for heading in ["## endpoints", "\t## Endpoints", "    ## Endpoints"] {
            let card = format!("{heading}\n\n| Endpoint | Route | Support |\n| --- | --- | --- |\n| R | v1/responses | Supported |\n");
            assert!(
                refusal_of(&card).contains("missing Endpoints heading"),
                "heading {heading:?} must not open the section"
            );
        }
    }

    #[test]
    fn prose_after_the_table_is_not_evidence() {
        let card = format!("{VALID_CARD}\nThis model is great.\n");
        assert!(refusal_of(&card).contains("expected a top-level Endpoints table row"));
    }

    #[test]
    fn prose_before_the_table_is_not_evidence() {
        let card = "## Endpoints\n\nSome prose.\n\n| Endpoint | Route | Support |\n| --- | --- | --- |\n| R | v1/responses | Supported |\n";
        assert!(refusal_of(card).contains("expected a top-level Endpoints table row"));
    }

    #[test]
    fn a_level_three_heading_is_not_a_section_boundary() {
        let card = format!("{VALID_CARD}\n### Details\n");
        assert!(refusal_of(&card).contains("expected a top-level Endpoints table row"));
    }

    #[test]
    fn a_missing_trailing_pipe_is_not_a_table_row() {
        let card = "## Endpoints\n\n| Endpoint | Route | Support |\n| --- | --- | --- |\n| R | v1/responses | Supported\n";
        assert!(refusal_of(card).contains("boundary"));
    }

    #[test]
    fn a_missing_leading_pipe_is_not_a_table_row() {
        let card = "## Endpoints\n\nEndpoint | Route | Support |\n| --- | --- | --- |\n| R | v1/responses | Supported |\n";
        assert!(refusal_of(card).contains("expected a top-level Endpoints table row"));
    }

    #[test]
    fn an_escaped_pipe_is_not_a_table_row() {
        let card = three_col(r"| R | v1/responses \| x | Supported |");
        assert!(refusal_of(&card).contains("boundary"));
    }

    #[test]
    fn a_triple_backtick_fence_inside_the_section_is_not_evidence() {
        let card = "## Endpoints\n\n```\n| Endpoint | Route | Support |\n```\n";
        assert!(refusal_of(card).contains("unexpected fence in archive format"));
    }

    #[test]
    fn a_backtick_info_string_containing_a_backtick_is_refused() {
        let card = "```ru`st\ncode\n```\n\n## Endpoints\n\n| Endpoint | Route | Support |\n| --- | --- | --- |\n| R | v1/responses | Supported |\n";
        assert!(refusal_of(card).contains("unexpected fence in archive format"));
    }

    #[test]
    fn an_unterminated_fence_is_not_evidence() {
        let card = "```\ncode that never closes\n";
        assert!(refusal_of(card).contains("unterminated fence"));
    }

    #[test]
    fn a_lowercase_supported_status_is_not_a_status() {
        let card = three_col("| R | v1/responses | supported |");
        assert!(refusal_of(&card).contains("lacks an explicit support status"));
    }

    #[test]
    fn other_status_wordings_are_not_statuses() {
        for status in ["Not Supported", "Unsupported", "Yes", "TRUE", ""] {
            let card = three_col(&format!("| R | v1/responses | {status} |"));
            // An empty cell is refused earlier as a malformed cell; either way
            // the row is not evidence.
            let message = refusal_of(&card);
            assert!(
                message.contains("lacks an explicit support status")
                    || message.contains("malformed Endpoints table cells"),
                "status {status:?} must be refused, got {message}"
            );
        }
    }

    #[test]
    fn a_path_in_the_endpoint_column_is_not_a_route() {
        // Three columns: the path sits in Endpoint, a label sits in Route.
        let card = three_col("| v1/responses | Responses | Supported |");
        assert!(refusal_of(&card).contains("invalid endpoint path in table"));
    }

    #[test]
    fn a_two_column_table_with_the_path_in_the_second_column_is_refused() {
        let card =
            "## Endpoints\n\n| Endpoint | Support |\n| --- | --- |\n| Supported | v1/responses |\n";
        assert!(refusal_of(card).contains("invalid endpoint path in table"));
    }

    #[test]
    fn an_unversioned_or_malformed_path_is_not_an_api_path() {
        for path in [
            "responses",
            "/v1/responses",
            "v1",
            "V1/responses",
            "v1/Responses",
            "v1/responses/",
            "v1/a.b",
            "v1//x",
        ] {
            let card = three_col(&format!("| R | {path} | Supported |"));
            assert!(
                refusal_of(&card).contains("invalid endpoint path in table"),
                "path {path:?} must be refused"
            );
        }
    }

    #[test]
    fn a_double_backtick_span_is_not_a_single_code_span() {
        let card = three_col("| R | ``v1/responses`` | Supported |");
        assert!(refusal_of(&card).contains("invalid endpoint path in table"));
    }

    #[test]
    fn a_duplicate_route_row_is_not_two_claims() {
        let card =
            three_col("| R | v1/responses | Supported |\n| R2 | v1/responses | Not supported |");
        assert!(refusal_of(&card).contains("duplicate Endpoints table row"));
    }

    #[test]
    fn a_four_column_row_is_not_a_route_row() {
        let card = "## Endpoints\n\n| Endpoint | Route | Support | Extra |\n| --- | --- | --- | --- |\n| R | v1/responses | Supported | x |\n";
        assert!(refusal_of(card).contains("malformed Endpoints table cells"));
    }

    #[test]
    fn an_empty_cell_is_not_a_route_row() {
        let card = three_col("| R |  | Supported |");
        assert!(refusal_of(&card).contains("malformed Endpoints table cells"));
    }

    #[test]
    fn an_unsupported_table_header_is_not_evidence() {
        for header in [
            "| Endpoint | URL | Support |",
            "| Route | Support |",
            "| endpoint | route | support |",
        ] {
            let card = format!(
                "## Endpoints\n\n{header}\n| --- | --- | --- |\n| R | v1/responses | Supported |\n"
            );
            let message = refusal_of(&card);
            assert!(
                message.contains("invalid Endpoints table header")
                    || message.contains("expected a top-level Endpoints table row"),
                "header {header:?} must be refused, got {message}"
            );
        }
    }

    #[test]
    fn a_bad_separator_is_not_a_table() {
        for separator in ["| == | == | == |", "| -- | -- | -- |", "| --- | --- |"] {
            let card = format!("## Endpoints\n\n| Endpoint | Route | Support |\n{separator}\n| R | v1/responses | Supported |\n");
            assert!(
                refusal_of(&card).contains("invalid Endpoints table header or separator"),
                "separator {separator:?} must be refused"
            );
        }
    }

    #[test]
    fn a_missing_separator_is_not_a_table() {
        let card =
            "## Endpoints\n\n| Endpoint | Route | Support |\n| R | v1/responses | Supported |\n";
        assert!(refusal_of(card).contains("invalid Endpoints table header or separator"));
    }

    #[test]
    fn a_row_width_mismatch_is_not_evidence() {
        let card = "## Endpoints\n\n| Endpoint | Route | Support |\n| --- | --- | --- |\n| R | v1/responses |\n";
        assert!(refusal_of(card).contains("invalid Endpoints table row width"));
    }

    #[test]
    fn a_blank_line_inside_the_table_is_not_evidence() {
        let card = "## Endpoints\n\n| Endpoint | Route | Support |\n| --- | --- | --- |\n\n| R | v1/responses | Supported |\n";
        assert!(refusal_of(card).contains("expected a top-level Endpoints table row"));
    }

    #[test]
    fn more_than_256_data_rows_are_not_evidence() {
        let mut rows = String::new();
        for index in 0..=MAX_TABLE_ROWS {
            rows.push_str(&format!("| R{index} | v1/r{index} | Supported |\n"));
        }
        let card = three_col(rows.trim_end());
        assert!(refusal_of(&card).contains("at most 256 data rows"));
    }

    #[test]
    fn raw_html_in_the_card_is_not_evidence() {
        for html in ["<!-- a comment -->", "<div>", " <div>"] {
            let card = format!("{VALID_CARD}\n{html}\n");
            assert!(
                refusal_of(&card).contains("raw HTML"),
                "html {html:?} must be refused"
            );
        }
    }

    #[test]
    fn a_byte_order_mark_is_not_evidence() {
        let card = format!("\u{feff}{VALID_CARD}");
        assert!(refusal_of(&card).contains("control characters"));
    }

    #[test]
    fn control_characters_in_the_card_are_not_evidence() {
        for ch in ['\u{0}', '\u{7}', '\u{1f}', '\u{7f}', '\r'] {
            // Embed mid-line so a lone `\r` is not normalized away as CRLF.
            let card = format!("## Endpoints\n\n| Endpoint | Route | Support |\n| --- | --- | --- |\n| R | v1/responses | Supported{ch} |\n");
            assert!(
                refusal_of(&card).contains("control characters"),
                "control U+{:04X} must be refused",
                ch as u32
            );
        }
    }

    #[test]
    fn a_non_utf8_card_is_not_evidence() {
        let mut bytes = VALID_CARD.as_bytes().to_vec();
        bytes.push(0xff);
        let message = endpoint_facts(&bytes)
            .expect_err("non-UTF-8 must be refused")
            .0;
        assert!(message.contains("not UTF-8"));
    }

    #[test]
    fn unterminated_front_matter_is_not_evidence() {
        let card = format!("---\ntitle: model\n{VALID_CARD}");
        assert!(refusal_of(&card).contains("unterminated archive front matter"));
    }

    // -- snapshot parsing refusals -----------------------------------------

    #[test]
    fn a_duplicate_snapshot_key_is_refused() {
        let raw = br#"{"schema_version":1,"schema_version":1,"models":[]}"#;
        let message = parse_snapshot(raw)
            .expect_err("duplicate key must be refused")
            .0;
        assert!(message.contains("duplicate snapshot key"), "{message}");
    }

    #[test]
    fn a_duplicate_nested_model_field_is_refused() {
        let raw = format!(
            "{{\"schema_version\":1,\"models\":[{{\"model_id\":\"a\",\"model_id\":\"b\",\"source_url\":\"{PREFIX}a.md\",\"observed_at_unix_s\":1,\"source_sha256\":\"{}\"}}]}}",
            "0".repeat(64)
        );
        let message = parse_snapshot(raw.as_bytes())
            .expect_err("duplicate must be refused")
            .0;
        assert!(message.contains("duplicate snapshot key"), "{message}");
    }

    #[test]
    fn a_float_in_the_snapshot_is_refused() {
        let raw = br#"{"schema_version":1,"models":[{"model_id":"a","source_url":"u","observed_at_unix_s":1.5,"source_sha256":"d"}]}"#;
        let message = parse_snapshot(raw).expect_err("float must be refused").0;
        assert!(message.contains("unsigned 64-bit integers"), "{message}");
    }

    #[test]
    fn a_negative_integer_in_the_snapshot_is_refused() {
        let raw = br#"{"schema_version":1,"models":[{"model_id":"a","source_url":"u","observed_at_unix_s":-1,"source_sha256":"d"}]}"#;
        let message = parse_snapshot(raw).expect_err("negative must be refused").0;
        assert!(message.contains("unsigned 64-bit values"), "{message}");
    }

    #[test]
    fn an_integer_above_u64_is_refused_at_parse() {
        // 2^64 does not fit u64; serde_json falls back to f64 and the visitor
        // refuses it uniformly at parse time (Python parsed it, then rejected it
        // per-field). Strengthening: see `needs`/module note.
        let raw = br#"{"schema_version":1,"models":[{"model_id":"a","source_url":"u","observed_at_unix_s":18446744073709551616,"source_sha256":"d"}]}"#;
        let message = parse_snapshot(raw).expect_err("overflow must be refused").0;
        assert!(message.contains("unsigned 64-bit integers"), "{message}");
    }

    #[test]
    fn a_non_finite_constant_is_refused() {
        let raw = br#"{"schema_version":1,"models":[{"model_id":"a","source_url":"u","observed_at_unix_s":NaN,"source_sha256":"d"}]}"#;
        assert!(parse_snapshot(raw).is_err());
    }

    #[test]
    fn malformed_snapshot_json_is_refused() {
        assert!(parse_snapshot(b"{not json").is_err());
        assert!(parse_snapshot(b"").is_err());
    }

    #[test]
    fn a_non_utf8_snapshot_is_refused() {
        assert!(parse_snapshot(&[0xff, 0xfe]).is_err());
    }

    #[test]
    fn a_wrong_schema_version_is_refused() {
        for version in ["2", "\"1\"", "true", "1.0"] {
            let raw = format!("{{\"schema_version\":{version},\"models\":[]}}");
            assert!(parse_snapshot(raw.as_bytes()).is_err(), "version {version}");
        }
    }

    #[test]
    fn extra_or_missing_top_level_keys_are_refused() {
        assert!(parse_snapshot(br#"{"schema_version":1,"models":[],"extra":1}"#).is_err());
        assert!(parse_snapshot(br#"{"schema_version":1}"#).is_err());
        assert!(parse_snapshot(br#"{"models":[]}"#).is_err());
    }

    #[test]
    fn a_non_object_snapshot_is_refused() {
        assert!(parse_snapshot(b"[]").is_err());
        assert!(parse_snapshot(b"1").is_err());
    }

    #[test]
    fn more_than_256_models_are_refused() {
        let models: Vec<Value> = (0..=MAX_MODELS).map(|_| Value::Null).collect();
        let raw = snapshot_of(&models);
        assert!(parse_snapshot(raw.as_bytes()).is_err());
    }

    #[test]
    fn an_empty_snapshot_is_not_evidence() {
        // Strengthening over Python's vacuous exit 0.
        let message = parse_snapshot(br#"{"schema_version":1,"models":[]}"#)
            .expect_err("empty snapshot must be refused")
            .0;
        assert!(message.contains("no models"), "{message}");
    }

    // -- model-record refusals ---------------------------------------------

    #[test]
    fn a_model_record_with_an_unknown_field_is_refused() {
        let mut value = record("a");
        value["extra"] = serde_json::json!(1);
        assert!(record_refusal(&value).contains("unknown field"));
    }

    #[test]
    fn a_model_record_missing_a_required_field_is_refused() {
        let mut value = record("a");
        value.as_object_mut().unwrap().remove("source_sha256");
        assert!(record_refusal(&value).contains("missing field"));
    }

    #[test]
    fn a_non_object_model_record_is_refused() {
        assert!(record_refusal(&serde_json::json!("a")).contains("must be an object"));
    }

    #[test]
    fn a_slug_that_is_not_exact_is_refused() {
        for name in ["GPT-4o", "a/b", "a..b", ".hidden", "-lead", "", "a b"] {
            let mut value = record("placeholder");
            value["model_id"] = serde_json::json!(name);
            value["source_url"] = serde_json::json!(format!("{PREFIX}{name}.md"));
            assert!(
                record_refusal(&value).contains("invalid exact model slug"),
                "slug {name:?} must be refused"
            );
        }
    }

    #[test]
    fn a_slug_longer_than_128_characters_is_refused() {
        let name = "a".repeat(129);
        let mut value = record("placeholder");
        value["model_id"] = serde_json::json!(name);
        assert!(record_refusal(&value).contains("invalid exact model slug"));
    }

    #[test]
    fn a_non_string_model_id_is_refused() {
        let mut value = record("a");
        value["model_id"] = serde_json::json!(5);
        assert!(record_refusal(&value).contains("model_id must be a string"));
    }

    #[test]
    fn duplicate_model_slugs_are_not_two_cards() {
        let mut seen = HashSet::new();
        validate_model(&record("a"), &mut seen).expect("first");
        let message = validate_model(&record("a"), &mut seen)
            .expect_err("duplicate slug must be refused")
            .0;
        assert!(message.contains("duplicate exact model slug"));
    }

    #[test]
    fn a_source_url_that_is_not_the_exact_card_url_is_refused() {
        let mut value = record("a");
        value["source_url"] = serde_json::json!("https://evil.example/a.md");
        assert!(record_refusal(&value).contains("invalid exact source URL"));
    }

    #[test]
    fn an_invalid_observation_time_is_refused() {
        for observed in [
            serde_json::json!(0),
            serde_json::json!(true),
            serde_json::json!("1"),
            serde_json::json!(1.5),
        ] {
            let mut value = record("a");
            value["observed_at_unix_s"] = observed;
            assert!(record_refusal(&value).contains("positive unsigned 64-bit"));
        }
    }

    #[test]
    fn a_short_or_uppercase_digest_is_refused() {
        for digest in [
            "0".repeat(63),
            "0".repeat(65),
            "A".repeat(64),
            "xyz".to_string(),
        ] {
            let mut value = record("a");
            value["source_sha256"] = serde_json::json!(digest);
            assert!(record_refusal(&value).contains("invalid lowercase SHA-256 digest"));
        }
    }

    #[test]
    fn a_non_boolean_endpoint_claim_is_refused() {
        for claim in [
            serde_json::json!("yes"),
            serde_json::json!(1),
            serde_json::json!(null),
        ] {
            let mut value = record("a");
            value["responses"] = claim;
            assert!(record_refusal(&value).contains("endpoint claims must be boolean"));
        }
    }

    #[test]
    fn a_valid_model_record_with_no_claims_is_accepted() {
        let mut value = record("a");
        value.as_object_mut().unwrap().remove("responses");
        let claim = validate(&value).expect("valid");
        assert_eq!(claim.name, "a");
        assert_eq!(claim.responses, None);
        assert_eq!(claim.chat_completions, None);
    }

    // -- end-to-end verification (disposable trees only) -------------------

    #[test]
    fn a_matching_archive_verifies_and_counts_claims() {
        let dir = tempfile::tempdir().expect("tempdir");
        let model = model_for("gpt-x", VALID_CARD, Some(true), Some(false));
        let (snapshot, archive) =
            fixture(dir.path(), &snapshot_of(&[model]), &[("gpt-x", VALID_CARD)]);
        let summary = verify(&snapshot, &archive).expect("should verify");
        assert_eq!(summary.models, 1);
        assert_eq!(summary.claims, 2);
    }

    #[test]
    fn a_card_row_that_is_not_claimed_is_still_parsed() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Only responses is claimed; the chat row exists but is not counted.
        let model = model_for("gpt-x", VALID_CARD, Some(true), None);
        let (snapshot, archive) =
            fixture(dir.path(), &snapshot_of(&[model]), &[("gpt-x", VALID_CARD)]);
        let summary = verify(&snapshot, &archive).expect("should verify");
        assert_eq!(summary.claims, 1);
    }

    #[test]
    fn a_digest_mismatch_is_not_evidence() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut model = model_for("gpt-x", VALID_CARD, Some(true), Some(false));
        model["source_sha256"] = serde_json::json!("f".repeat(64));
        let (snapshot, archive) =
            fixture(dir.path(), &snapshot_of(&[model]), &[("gpt-x", VALID_CARD)]);
        let message = verify_refusal(&snapshot, &archive);
        assert!(message.contains("hashes to"), "{message}");
        assert!(message.contains("model record 1"), "{message}");
    }

    #[test]
    fn a_claimed_endpoint_missing_from_the_card_is_not_evidence() {
        let dir = tempfile::tempdir().expect("tempdir");
        let card = "## Endpoints\n\n| Endpoint | Route | Support |\n| --- | --- | --- |\n| Chat | v1/chat/completions | Supported |\n";
        let model = model_for("gpt-x", card, Some(true), None);
        let (snapshot, archive) = fixture(dir.path(), &snapshot_of(&[model]), &[("gpt-x", card)]);
        assert!(verify_refusal(&snapshot, &archive).contains("missing required endpoint row"));
    }

    #[test]
    fn a_claim_that_contradicts_the_card_is_not_evidence() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Card says responses Supported; snapshot claims false.
        let model = model_for("gpt-x", VALID_CARD, Some(false), Some(false));
        let (snapshot, archive) =
            fixture(dir.path(), &snapshot_of(&[model]), &[("gpt-x", VALID_CARD)]);
        assert!(verify_refusal(&snapshot, &archive).contains("does not match the card"));
    }

    #[test]
    fn a_missing_card_is_not_evidence_and_names_the_record() {
        let dir = tempfile::tempdir().expect("tempdir");
        let model = model_for("gpt-x", VALID_CARD, Some(true), None);
        let (snapshot, archive) = fixture(dir.path(), &snapshot_of(&[model]), &[]);
        let message = verify_refusal(&snapshot, &archive);
        assert!(message.contains("model record 1"), "{message}");
        assert!(message.contains("cannot safely read archive"), "{message}");
    }

    #[test]
    fn a_run_that_matched_no_claim_is_not_evidence() {
        // Strengthening over Python's vacuous exit 0: the card parses and the
        // digest matches, but no endpoint claim was compared.
        let dir = tempfile::tempdir().expect("tempdir");
        let model = model_for("gpt-x", VALID_CARD, None, None);
        let (snapshot, archive) =
            fixture(dir.path(), &snapshot_of(&[model]), &[("gpt-x", VALID_CARD)]);
        assert!(verify_refusal(&snapshot, &archive).contains("compares nothing"));
    }

    #[test]
    fn a_symlinked_card_is_not_evidence() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real.md");
        fs::write(&real, VALID_CARD).expect("write real");
        let archive = dir.path().join("archive");
        fs::create_dir_all(&archive).expect("mkdir");
        std::os::unix::fs::symlink(&real, archive.join("gpt-x.md")).expect("symlink");
        let model = model_for("gpt-x", VALID_CARD, Some(true), None);
        let snapshot = dir.path().join("snapshot.json");
        fs::write(&snapshot, snapshot_of(&[model])).expect("write snapshot");
        assert!(verify_refusal(&snapshot, &archive).contains("cannot safely read archive"));
    }

    #[test]
    fn a_symlinked_archive_directory_is_not_evidence() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        fs::create_dir_all(&real).expect("mkdir real");
        fs::write(real.join("gpt-x.md"), VALID_CARD).expect("write card");
        let link = dir.path().join("archive");
        std::os::unix::fs::symlink(&real, &link).expect("symlink dir");
        let model = model_for("gpt-x", VALID_CARD, Some(true), None);
        let snapshot = dir.path().join("snapshot.json");
        fs::write(&snapshot, snapshot_of(&[model])).expect("write snapshot");
        assert!(verify_refusal(&snapshot, &link).contains("cannot safely open archive directory"));
    }

    #[test]
    fn a_symlinked_snapshot_is_not_evidence() {
        let dir = tempfile::tempdir().expect("tempdir");
        let model = model_for("gpt-x", VALID_CARD, Some(true), None);
        let real = dir.path().join("real.json");
        fs::write(&real, snapshot_of(&[model])).expect("write real");
        let archive = dir.path().join("archive");
        fs::create_dir_all(&archive).expect("mkdir");
        fs::write(archive.join("gpt-x.md"), VALID_CARD).expect("write card");
        let link = dir.path().join("snapshot.json");
        std::os::unix::fs::symlink(&real, &link).expect("symlink snapshot");
        assert!(verify_refusal(&link, &archive).contains("cannot safely read snapshot file"));
    }

    #[test]
    fn a_parent_path_component_is_refused() {
        let message = open_directory_chain(Path::new("/nonexistent/../x"))
            .expect_err(".. must be refused")
            .0;
        assert!(message.contains("parent path components are not allowed"));
    }

    #[test]
    fn an_oversized_card_is_not_evidence() {
        let dir = tempfile::tempdir().expect("tempdir");
        let big = "x".repeat((MAX_FILE_BYTES + 1) as usize);
        let archive = dir.path().join("archive");
        fs::create_dir_all(&archive).expect("mkdir");
        fs::write(archive.join("gpt-x.md"), &big).expect("write big");
        let model = model_for("gpt-x", &big, Some(true), None);
        let snapshot = dir.path().join("snapshot.json");
        fs::write(&snapshot, snapshot_of(&[model])).expect("write snapshot");
        let message = verify_refusal(&snapshot, &archive);
        assert!(message.contains("256 KiB"), "{message}");
    }

    #[test]
    fn a_non_regular_card_is_not_evidence() {
        let dir = tempfile::tempdir().expect("tempdir");
        let archive = dir.path().join("archive");
        fs::create_dir_all(&archive).expect("mkdir");
        // A directory where a card file is expected is not a regular file.
        fs::create_dir_all(archive.join("gpt-x.md")).expect("mkdir card");
        let model = model_for("gpt-x", VALID_CARD, Some(true), None);
        let snapshot = dir.path().join("snapshot.json");
        fs::write(&snapshot, snapshot_of(&[model])).expect("write snapshot");
        assert!(verify_refusal(&snapshot, &archive).contains("regular file"));
    }

    #[test]
    fn a_fifo_card_is_not_evidence() {
        let dir = tempfile::tempdir().expect("tempdir");
        let archive = dir.path().join("archive");
        fs::create_dir_all(&archive).expect("mkdir");
        let dir_fd = open(
            &archive,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .expect("open archive");
        rustix::fs::mkfifoat(&dir_fd, "gpt-x.md", Mode::RUSR | Mode::WUSR).expect("mkfifo");
        let model = model_for("gpt-x", VALID_CARD, Some(true), None);
        let snapshot = dir.path().join("snapshot.json");
        fs::write(&snapshot, snapshot_of(&[model])).expect("write snapshot");
        assert!(verify_refusal(&snapshot, &archive).contains("regular file"));
    }

    #[test]
    fn a_directory_component_as_a_file_name_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fd = open(
            dir.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .expect("open dir");
        for name in ["", ".", ".."] {
            let message = read_card(&fd, OsStr::new(name))
                .expect_err("a directory component must be refused")
                .0;
            assert!(
                message.contains("expected a file name"),
                "{name:?}: {message}"
            );
        }
    }

    // -- CLI surface --------------------------------------------------------

    #[test]
    fn the_subcommand_is_registered_under_its_name() {
        let commands = subcommands();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].0, "model-evidence");
    }

    #[test]
    fn anything_but_two_arguments_is_a_usage_error() {
        for argv in [
            vec![],
            vec!["only.json".to_string()],
            vec!["a".to_string(), "b".to_string(), "c".to_string()],
        ] {
            assert!(run(&argv).is_err(), "argv {argv:?} must be a usage error");
        }
    }

    #[test]
    fn a_verification_refusal_is_a_finding_not_a_usage_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (snapshot, archive) = fixture(dir.path(), "{not json", &[]);
        let code = run(&[
            snapshot.display().to_string(),
            archive.display().to_string(),
        ])
        .expect("run returns an exit code, not Err, for a refusal");
        assert_eq!(code, ExitCode::Findings);
    }

    #[test]
    fn the_summary_states_what_was_not_established() {
        let line = Summary {
            models: 2,
            claims: 3,
        }
        .line();
        assert!(line.contains("Matched 3 endpoint claim(s) across 2 archived model card(s)"));
        assert!(line.contains("bytes only"), "{line}");
        assert!(line.contains("authenticity"), "{line}");
        assert!(line.contains("freshness was not checked"), "{line}");
    }
}

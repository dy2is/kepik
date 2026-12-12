//! Anti-slop registers are checked by the normal Rust suite, not a side script.
//!
//! K0.3 (mechanism register) and K0.4 (symptom traceability matrix) are the
//! discipline that keeps remediation from becoming additive sprawl. Both are
//! plain JSON documents under `docs/research/slop/`, and both are validated
//! here so `cargo test --workspace --locked` is the only gate — no second
//! runtime, no interpreter, no separate CI step.
//!
//! Every validator carries negative controls: a mutation that the validator
//! accepts is a hole, so the tests assert the rejection, not just the happy
//! path.

use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repository root resolves")
}

fn research_dir() -> PathBuf {
    repo_root().join("docs/research/slop")
}

fn read_json(name: &str) -> Value {
    let path = research_dir().join(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("{} is not valid JSON: {error}", path.display()))
}

// ---- K0.3: mechanism register ---------------------------------------------

const REQUIRED_FIELDS: &[&str] = &[
    "id",
    "owner",
    "contract",
    "paths",
    "tests",
    "negative_control",
    "cost",
    "removal_condition",
];

/// Validate the register. `path_exists` is injected so the negative controls
/// can exercise the missing-path arm without touching the filesystem.
fn validate_register(
    document: &Value,
    path_exists: impl Fn(&str) -> bool,
) -> Result<usize, String> {
    if document.get("schema_version").and_then(Value::as_u64) != Some(1) {
        return Err("unsupported schema_version".into());
    }
    let entries = document
        .get("entries")
        .and_then(Value::as_array)
        .filter(|entries| !entries.is_empty())
        .ok_or("entries must be a non-empty array")?;

    let mut ids = BTreeSet::new();
    for (index, entry) in entries.iter().enumerate() {
        let object = entry
            .as_object()
            .ok_or_else(|| format!("entry {index} is not an object"))?;
        for field in REQUIRED_FIELDS {
            if !object.contains_key(*field) {
                return Err(format!("entry {index} missing {field}"));
            }
        }
        let id =
            nonempty_str(entry, "id").ok_or_else(|| format!("entry {index} has an empty id"))?;
        if !ids.insert(id.to_owned()) {
            return Err(format!("duplicate id {id}"));
        }
        let cost = entry.get("cost").and_then(Value::as_str).unwrap_or("");
        if !matches!(cost, "S" | "M" | "L") {
            return Err(format!("{id}: cost must be S, M or L"));
        }
        for field in ["paths", "tests"] {
            let values = entry
                .get(field)
                .and_then(Value::as_array)
                .filter(|values| !values.is_empty())
                .ok_or_else(|| format!("{id}: {field} must be a non-empty array"))?;
            if values
                .iter()
                .any(|value| !value.as_str().is_some_and(|text| !text.trim().is_empty()))
            {
                return Err(format!("{id}: {field} must contain non-empty strings"));
            }
        }
        for field in ["owner", "contract", "negative_control", "removal_condition"] {
            if nonempty_str(entry, field).is_none() {
                return Err(format!("{id}: {field} must be non-empty"));
            }
        }
        for relative in entry["paths"].as_array().expect("checked above") {
            let relative = relative.as_str().expect("checked above");
            if !path_exists(relative) {
                return Err(format!("{id}: registered path does not exist: {relative}"));
            }
        }
    }
    Ok(entries.len())
}

fn nonempty_str<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    value
        .get(field)
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
}

#[test]
fn mechanism_register_is_complete_and_every_path_exists() {
    let document = read_json("mechanism-register.json");
    let root = repo_root();
    let count = validate_register(&document, |relative| root.join(relative).exists())
        .unwrap_or_else(|error| panic!("mechanism register: {error}"));
    assert!(count > 0, "the register must not be empty");
}

#[test]
fn mechanism_register_rejects_incomplete_entries() {
    let base = json!({
        "id": "demo.mechanism",
        "owner": "demo",
        "contract": "demo invariant",
        "paths": ["src/lib.rs"],
        "tests": ["demo::test"],
        "negative_control": "demo::negative",
        "cost": "S",
        "removal_condition": "remove when obsolete",
    });
    let wrap = |entry: Value| json!({"schema_version": 1, "entries": [entry]});

    // The valid shape passes, so the mutations below are the only difference.
    assert!(validate_register(&wrap(base.clone()), |_| true).is_ok());

    let mut missing_owner = base.as_object().unwrap().clone();
    missing_owner.remove("owner");
    let error = validate_register(&wrap(Value::Object(missing_owner)), |_| true)
        .expect_err("a mechanism without an owner must be rejected");
    assert!(error.contains("missing owner"), "{error}");

    let mut bad_cost = base.clone();
    bad_cost["cost"] = json!("XL");
    let error =
        validate_register(&wrap(bad_cost), |_| true).expect_err("an unknown cost must be rejected");
    assert!(error.contains("cost must be"), "{error}");

    let mut empty_tests = base.clone();
    empty_tests["tests"] = json!([]);
    let error = validate_register(&wrap(empty_tests), |_| true)
        .expect_err("a mechanism without tests must be rejected");
    assert!(error.contains("tests must be a non-empty array"), "{error}");

    let mut blank_contract = base.clone();
    blank_contract["contract"] = json!("   ");
    let error = validate_register(&wrap(blank_contract), |_| true)
        .expect_err("a blank contract must be rejected");
    assert!(error.contains("contract must be non-empty"), "{error}");

    let error = validate_register(&wrap(base.clone()), |_| false)
        .expect_err("a registered path that does not exist must be rejected");
    assert!(error.contains("registered path does not exist"), "{error}");

    let duplicate = json!({"schema_version": 1, "entries": [base.clone(), base]});
    let error =
        validate_register(&duplicate, |_| true).expect_err("two mechanisms cannot share an id");
    assert!(error.contains("duplicate id"), "{error}");
}

// ---- K0.4: symptom traceability matrix ------------------------------------

/// The taxonomy's symptom headings: `#### X-NN. Title`.
fn taxonomy_ids(text: &str) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("#### ") else {
            continue;
        };
        let Some((id, _)) = rest.split_once(". ") else {
            continue;
        };
        let bytes = id.as_bytes();
        // Exactly `A-01` shape: one letter, dash, two digits.
        if bytes.len() == 4
            && bytes[0].is_ascii_uppercase()
            && bytes[1] == b'-'
            && bytes[2].is_ascii_digit()
            && bytes[3].is_ascii_digit()
        {
            ids.insert(id.to_owned());
        }
    }
    ids
}

fn validate_matrix(taxonomy: &str, document: &Value) -> Result<usize, String> {
    let ids = taxonomy_ids(taxonomy);
    if ids.is_empty() {
        return Err("no symptom headings found in the taxonomy".into());
    }
    if document.get("schema_version").and_then(Value::as_u64) != Some(1) {
        return Err("unsupported schema_version".into());
    }
    let rows = document
        .get("rows")
        .and_then(Value::as_array)
        .filter(|rows| !rows.is_empty())
        .ok_or("rows must be a non-empty array")?;

    let mut seen = BTreeSet::new();
    for (index, row) in rows.iter().enumerate() {
        let symptoms = row
            .get("symptoms")
            .and_then(Value::as_array)
            .filter(|symptoms| !symptoms.is_empty())
            .ok_or_else(|| format!("row {index}: symptoms must be a non-empty array"))?;
        for symptom in symptoms {
            let id = symptom
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| format!("row {index}: symptom ids must be non-empty strings"))?;
            if !ids.contains(id) {
                return Err(format!("row {index}: unknown symptom id {id}"));
            }
            if !seen.insert(id.to_owned()) {
                return Err(format!("row {index}: duplicate coverage for {id}"));
            }
        }
        let disposition = row.get("disposition").and_then(Value::as_str).unwrap_or("");
        if !matches!(
            disposition,
            "addressed" | "partial" | "deferred" | "out-of-scope"
        ) {
            return Err(format!(
                "row {index}: disposition must be addressed, partial, deferred or out-of-scope"
            ));
        }
        let plan_ids = row
            .get("plan_ids")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("row {index}: plan_ids must be an array"))?;
        if matches!(disposition, "addressed" | "partial") && plan_ids.is_empty() {
            return Err(format!(
                "row {index}: {disposition} rows must name plan ids"
            ));
        }
        // Matrix theater: a row that claims work is done must name the test
        // that proves it. A plan id alone says what SHOULD address the symptom,
        // never what does. Without this, `addressed` decays into an assertion
        // about a plan document while the mechanism is still absent.
        if matches!(disposition, "addressed" | "partial") && nonempty_str(row, "evidence").is_none()
        {
            return Err(format!(
                "row {index}: {disposition} rows must cite evidence naming a test"
            ));
        }
        if disposition == "deferred" && nonempty_str(row, "trigger").is_none() {
            return Err(format!("row {index}: deferred rows must name a trigger"));
        }
        if disposition == "out-of-scope" && nonempty_str(row, "owner").is_none() {
            return Err(format!("row {index}: out-of-scope rows must name an owner"));
        }
    }
    let missing: Vec<&String> = ids.difference(&seen).collect();
    if !missing.is_empty() {
        return Err(format!("missing matrix rows for {missing:?}"));
    }
    Ok(ids.len())
}

#[test]
fn every_taxonomy_symptom_has_a_disposition() {
    let taxonomy = std::fs::read_to_string(research_dir().join("SLOP-SYMPTOMS.md"))
        .expect("the taxonomy is checked in");
    let document = read_json("symptom-matrix.json");
    let covered = validate_matrix(&taxonomy, &document)
        .unwrap_or_else(|error| panic!("symptom matrix: {error}"));
    assert_eq!(
        covered, 64,
        "the corpus defines 64 symptoms; a silent drop must fail"
    );
}

#[test]
fn symptom_matrix_rejects_gaps_and_unowned_rows() {
    let taxonomy = "#### T-01. oracle\n#### T-02. mock\n";
    let good = json!({
        "schema_version": 1,
        "rows": [
            {"symptoms": ["T-01"], "disposition": "addressed", "plan_ids": ["KA1"],
             "evidence": "demo::tests::the_oracle_cannot_be_weakened"},
            {"symptoms": ["T-02"], "disposition": "deferred", "plan_ids": [], "trigger": "later"},
        ]
    });
    assert!(validate_matrix(taxonomy, &good).is_ok());

    let missing_row = json!({"schema_version": 1, "rows": [good["rows"][0]]});
    let error =
        validate_matrix(taxonomy, &missing_row).expect_err("an uncovered symptom must be rejected");
    assert!(error.contains("missing matrix rows"), "{error}");

    let no_plan = json!({
        "schema_version": 1,
        "rows": [
            {"symptoms": ["T-01"], "disposition": "addressed", "plan_ids": [],
             "evidence": "demo::tests::x"},
            good["rows"][1],
        ]
    });
    let error = validate_matrix(taxonomy, &no_plan)
        .expect_err("an addressed row without a plan id must be rejected");
    assert!(error.contains("must name plan ids"), "{error}");

    // Matrix theater: the plan id is present, so only the missing evidence can
    // be the reason this fails. A plan document is not a mechanism.
    let no_evidence = json!({
        "schema_version": 1,
        "rows": [
            {"symptoms": ["T-01"], "disposition": "addressed", "plan_ids": ["KA1"]},
            good["rows"][1],
        ]
    });
    let error = validate_matrix(taxonomy, &no_evidence)
        .expect_err("an addressed row with no evidence must be rejected");
    assert!(error.contains("must cite evidence"), "{error}");

    let blank_evidence = json!({
        "schema_version": 1,
        "rows": [
            {"symptoms": ["T-01"], "disposition": "partial", "plan_ids": ["KA1"],
             "evidence": "   "},
            good["rows"][1],
        ]
    });
    let error = validate_matrix(taxonomy, &blank_evidence)
        .expect_err("a partial row with blank evidence must be rejected");
    assert!(error.contains("must cite evidence"), "{error}");

    let unknown = json!({
        "schema_version": 1,
        "rows": [{"symptoms": ["T-99"], "disposition": "addressed", "plan_ids": ["KA1"],
                  "evidence": "demo::tests::x"}]
    });
    let error = validate_matrix(taxonomy, &unknown)
        .expect_err("an id absent from the taxonomy must be rejected");
    assert!(error.contains("unknown symptom id"), "{error}");

    let no_trigger = json!({
        "schema_version": 1,
        "rows": [
            good["rows"][0],
            {"symptoms": ["T-02"], "disposition": "deferred", "plan_ids": []},
        ]
    });
    let error = validate_matrix(taxonomy, &no_trigger)
        .expect_err("a deferred row without a trigger must be rejected");
    assert!(error.contains("must name a trigger"), "{error}");

    let no_owner = json!({
        "schema_version": 1,
        "rows": [
            good["rows"][0],
            {"symptoms": ["T-02"], "disposition": "out-of-scope", "plan_ids": []},
        ]
    });
    let error = validate_matrix(taxonomy, &no_owner)
        .expect_err("an out-of-scope row without an owner must be rejected");
    assert!(error.contains("must name an owner"), "{error}");

    let duplicated = json!({
        "schema_version": 1,
        "rows": [
            {"symptoms": ["T-01", "T-02"], "disposition": "addressed", "plan_ids": ["KA1"],
             "evidence": "demo::tests::x"},
            {"symptoms": ["T-01"], "disposition": "addressed", "plan_ids": ["KA2"],
             "evidence": "demo::tests::y"},
        ]
    });
    let error =
        validate_matrix(taxonomy, &duplicated).expect_err("two rows cannot claim the same symptom");
    assert!(error.contains("duplicate coverage"), "{error}");
}

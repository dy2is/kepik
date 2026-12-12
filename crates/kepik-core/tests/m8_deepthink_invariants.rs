//! Public read-only DeepThink projection over an actual journal reopen.

use kepik_core::tools::families::{read_only_view, FamilyId, FamilyReadOnlyInput};
use kepik_core::Journal;
use serde_json::{json, Value};
use tempfile::tempdir;

fn deepthink(rows: Vec<Value>) -> Value {
    read_only_view(
        FamilyId::Deepthink,
        &FamilyReadOnlyInput {
            journal_events: rows,
            ..Default::default()
        },
    )
    .unwrap()
    .payload
}

#[test]
fn reopened_journal_preserves_run_order_and_requires_a_score_to_close() {
    let home = tempdir().unwrap();
    let mut journal = Journal::new(home.path(), "m8-replay").unwrap();
    let rows = [
        (
            "dt_phase",
            json!({"run":"z","phase":"frame","task":"first"}),
        ),
        (
            "dt_phase",
            json!({"run":"a","phase":"frame","task":"second"}),
        ),
        (
            "dt_candidate",
            json!({"run":"a","cid":"h1","claim":"Done","status":"verified"}),
        ),
        ("dt_phase", json!({"run":"a","phase":"close"})),
        (
            "dt_score",
            json!({"run":"z","verdict":"done","ceiling_note":"time limit"}),
        ),
    ];
    let appended = rows
        .into_iter()
        .map(|(kind, fields)| journal.emit(kind, fields).unwrap().to_value())
        .collect();
    let live = deepthink(appended);
    drop(journal);
    let replayed = Journal::open_existing(home.path(), "m8-replay")
        .unwrap()
        .read_all()
        .unwrap()
        .iter()
        .map(|event| event.to_value())
        .collect();
    assert_eq!(live, deepthink(replayed));
    assert_eq!(
        live,
        json!([
            {"run":"z","phase":"frame","task":"first","closed":true,"last_ev":4},
            {"run":"a","phase":"close","task":"second","closed":false,"last_ev":3}
        ])
    );
}

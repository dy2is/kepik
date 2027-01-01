//! Engine-facing session journal boundary (SYN-08, M2 substrate).
//!
//! `Native` is the product target. `Flat` exists only to keep the
//! rollback-window runtime and the development differential oracle
//! unchanged; it is a migration-only retirement candidate (deleted at the
//! gated cutover/M12 with the other flat surfaces). There is NO runtime
//! format detection, configuration, or fallback: callers choose a backend
//! explicitly at construction.
//!
//! The port adds no locking, no redaction, no repair, and no retry. The
//! context snapshot delegates episode provenance checks to storage before
//! exposing coverage to the projector. Redaction stays exactly once inside
//! each storage writer; the restore-intent guard, torn-tail policy, journal
//! prefix verification and lock ordering remain storage-owned. Errors (including
//! native `WouldBlock` on a pending intent or foreign modification)
//! propagate to the engine unchanged.
//!
//! Read view: [`SessionEvent`] presents a [`NativeEvent`] through the flat
//! [`JournalEvent`] accessor contract (`kind`/`n`/`get`). The envelope wins:
//! `kind()`/`n()` read the native `kind`/`seq` fields, and `get()` reads the
//! payload only — imported `legacy` provenance and unknown `extra` envelope
//! keys never reach the model view. The converter strips `n`/`ts`/`kind`
//! from converted payloads, so the payload view is exact for imported data.
//!
//! Retirement (gated cutover/M12): delete the `Flat` variant, the flat
//! constructor family, and this port together with the flat storage
//! surface; `Engine` then holds `NativeJournal` directly. Nothing here adds
//! a product feature, config knob, wire field, or CLI surface that survives
//! that retirement.

use crate::engine::recovery::RecoveryRecord;
use crate::journal::{Journal, JournalEvent, TurnLease};
use crate::native_journal::{NativeEvent, NativeJournal, NativeTurnLease, SCHEMA};
use crate::storage::persisted_episode;
use serde_json::{Map, Value};
use std::io;
use std::path::{Path, PathBuf};

/// The engine's session journal: exactly one backend, chosen at construction.
pub(crate) enum SessionJournal {
    /// Rollback-window oracle path; RETIRE at cutover (M12).
    Flat(Journal),
    /// Product target (staged/import-only until the gates pass).
    Native(NativeJournal),
}

/// One accepted read view. Reduce WorkState from the original rows first,
/// then use only verified episodes for all prompt projection.
pub(super) struct ContextJournalSnapshot {
    events: Vec<Value>,
    journal_path: String,
    rejected: Vec<persisted_episode::Rejection>,
}

pub(super) struct ContextJournalProjection {
    pub events: Vec<Value>,
    pub journal_path: String,
    pub gaps: Vec<String>,
}

impl ContextJournalSnapshot {
    pub fn raw_events(&self) -> &[Value] {
        &self.events
    }

    pub fn into_projection(self) -> ContextJournalProjection {
        let Self {
            mut events,
            journal_path,
            rejected,
        } = self;
        if !rejected.is_empty() {
            let mut rejected_positions = rejected.iter().map(|gap| gap.row).peekable();
            let mut position = 0;
            events.retain(|_| {
                let keep = rejected_positions.next_if_eq(&position).is_none();
                position += 1;
                keep
            });
        }
        let gaps = rejected
            .into_iter()
            .map(|gap| format!("episode provenance gap at row {}: {}", gap.row, gap.reason))
            .collect();
        ContextJournalProjection {
            events,
            journal_path,
            gaps,
        }
    }

    #[cfg(test)]
    pub fn without_episodes(events: Vec<Value>, journal_path: &str) -> Self {
        assert!(
            !events.iter().any(persisted_episode::is_episode),
            "persisted episode fixtures must use the journal read seam"
        );
        Self {
            events,
            journal_path: journal_path.into(),
            rejected: Vec::new(),
        }
    }
}

/// Format-generic read view over one journal row, with the flat accessor
/// signatures so every existing engine call site keeps compiling unchanged.
/// The native row is boxed: `NativeEvent` is much larger than `JournalEvent`
/// (clippy::large_enum_variant), and reads are fsync-bound I/O where the
/// indirection is irrelevant.
pub(crate) enum SessionEvent {
    Flat(JournalEvent),
    Native(Box<NativeEvent>),
}

/// Exclusive foreground-turn ownership (H3). Enum-wrapped so the engine's
/// resume path can take the SAME lease a fresh turn takes, regardless of
/// backend; the lock is released when the guard drops. Field 0 is never
/// programmatically read — it exists purely for its `Drop` effect (RAII
/// release), the same discipline as the bare [`TurnLease`] guard.
#[allow(dead_code)]
pub(crate) enum SessionTurnLease {
    Flat(TurnLease),
    Native(NativeTurnLease),
}

impl SessionJournal {
    /// Append one event. The native arm mirrors flat's open-world tolerance
    /// (`journal.rs` `emit_locked`): a non-object is retained under `data`,
    /// never discarded. Redaction happens inside the storage writers only.
    pub fn emit(&mut self, kind: &str, fields: Value) -> io::Result<SessionEvent> {
        match self {
            Self::Flat(journal) => journal.emit(kind, fields).map(SessionEvent::Flat),
            Self::Native(journal) => {
                let payload = match fields {
                    Value::Object(map) => map,
                    value => Map::from_iter([("data".into(), value)]),
                };
                journal
                    .append(kind, payload)
                    .map(|event| SessionEvent::Native(Box::new(event)))
            }
        }
    }

    /// In-memory projection of all rows (flat: clone; native: clone of the
    /// verified in-memory events). Neither variant repairs torn bytes here.
    pub fn read_all(&self) -> io::Result<Vec<SessionEvent>> {
        match self {
            Self::Flat(journal) => Ok(journal
                .read_all()?
                .into_iter()
                .map(SessionEvent::Flat)
                .collect()),
            Self::Native(journal) => Ok(journal
                .events()
                .iter()
                .cloned()
                .map(|event| SessionEvent::Native(Box::new(event)))
                .collect()),
        }
    }

    /// Both backends expose borrowed fields. Never duplicate large tool
    /// results to locate the latest checklist.
    pub(super) fn plan_snapshot(&self) -> crate::tools::plan::PlanSnapshot {
        match self {
            Self::Flat(journal) => crate::tools::plan::project_records(journal.events()),
            Self::Native(journal) => crate::tools::plan::project_records(journal.events()),
        }
    }

    /// Borrow the flat journal directly. Only the staged backend needs an
    /// envelope conversion before the completion gate can inspect receipts.
    pub(super) fn evidence_events(&self) -> std::borrow::Cow<'_, [JournalEvent]> {
        match self {
            Self::Flat(journal) => std::borrow::Cow::Borrowed(journal.events()),
            Self::Native(journal) => {
                std::borrow::Cow::Owned(journal.events().iter().map(flat_event).collect())
            }
        }
    }

    /// Build the owned model view directly from the verified rows. In
    /// particular, avoid cloning all tool payloads into a temporary vector of
    /// SessionEvents before cloning them again for each context assembly.
    pub(super) fn projection_values(&self) -> Vec<Value> {
        match self {
            Self::Flat(journal) => journal
                .events()
                .iter()
                .map(JournalEvent::to_value)
                .collect(),
            Self::Native(journal) => journal
                .events()
                .iter()
                .map(|event| Value::Object(flat_event(event).fields))
                .collect(),
        }
    }

    pub(super) fn projected_messages(&self) -> Vec<crate::provider::ChatMessage> {
        match self {
            Self::Flat(journal) => super::project_messages(journal.events()),
            Self::Native(journal) => super::project_messages(journal.events()),
        }
    }

    /// Check persisted episodes against the one snapshot used for WorkState
    /// and context assembly. No second journal read, repair, or scratch write.
    pub(super) fn read_context_snapshot(&self) -> io::Result<ContextJournalSnapshot> {
        let events = self.projection_values();
        let path = self.events_path();
        let rejected = persisted_episode::rejections(path, &events);
        Ok(ContextJournalSnapshot {
            events,
            journal_path: path.to_string_lossy().into_owned(),
            rejected,
        })
    }

    /// Absorb foreign appends before a read/numbering decision. Flat never
    /// repairs on refresh; native verifies the prefix hash incrementally.
    pub fn refresh(&mut self) -> io::Result<()> {
        match self {
            Self::Flat(journal) => journal.refresh(),
            Self::Native(journal) => journal.refresh(),
        }
    }

    /// Dense 0-based row count on both backends (flat `n`, native `seq`), so
    /// the `call_{journal_event_count}_{index}` convention continues a
    /// converted session's numbering space unchanged.
    pub fn event_count(&self) -> usize {
        match self {
            Self::Flat(journal) => journal.event_count(),
            Self::Native(journal) => journal.events().len(),
        }
    }

    /// Path of the explicitly chosen backend's journal.
    pub fn events_path(&self) -> &Path {
        match self {
            Self::Flat(journal) => journal.events_path(),
            Self::Native(journal) => journal.path(),
        }
    }

    /// F6a1 delegation: flat/native content-addressed scratch offload. The
    /// `&str` (flat) vs `&[u8]` (native) signature mismatch is absorbed HERE
    /// at the enum wrapper; storage errors (including the arm-specific
    /// invalid-tag vocabulary) propagate unchanged. The context spine's
    /// production scratch writer consumes it for verified spill pointers.
    #[cfg(test)]
    pub fn offload(&self, tag: &str, content: &str) -> io::Result<PathBuf> {
        self.offload_with_names(tag, content, None)
    }

    pub fn offload_with_names(
        &self,
        tag: &str,
        content: &str,
        names: Option<&mut crate::storage::scratch::ScratchNames>,
    ) -> io::Result<PathBuf> {
        match self {
            Self::Flat(journal) => journal.offload_with_names(tag, content, names),
            Self::Native(journal) => journal.offload_with_names(tag, content.as_bytes(), names),
        }
    }

    /// Directory holding offloaded scratch bodies for this session — the
    /// same location `offload` writes to on both backends.
    pub fn scratch_dir(&self) -> PathBuf {
        match self {
            Self::Flat(journal) => journal.session_dir().join("scratch"),
            Self::Native(journal) => journal
                .path()
                .parent()
                .map(|parent| parent.join("scratch"))
                .unwrap_or_else(|| PathBuf::from("scratch")),
        }
    }

    /// Test-only flat-harness accessor (the existing `engine/tests.rs`
    /// restore-intent injection reads the session directory through the
    /// engine's journal field). Production surface stays exactly the six
    /// operations above; this shim retires with the `Flat` variant.
    #[cfg(test)]
    pub fn session_dir(&self) -> &std::path::Path {
        match self {
            Self::Flat(journal) => journal.session_dir(),
            Self::Native(_) => {
                unreachable!("session_dir is a flat-harness test accessor")
            }
        }
    }

    /// B4(b2): the flat session directory and its id, for the child runner
    /// that creates `sessions/<child>`. `None` on the native route, which has
    /// no child session tree (the staged/import-only posture).
    pub(crate) fn flat_session_dir_and_id(&self) -> Option<(&Path, String)> {
        match self {
            Self::Flat(journal) => {
                let dir = journal.session_dir();
                let id = dir.file_name()?.to_str()?.to_owned();
                Some((dir, id))
            }
            Self::Native(_) => None,
        }
    }

    /// Acquire the same exclusive foreground-turn lease a fresh turn takes.
    /// Both backends refuse a racing owner (`WouldBlock`) and only release on
    /// guard drop. The turn-lease acquired for an explicit refusal is held for
    /// the duration of the refusal, so the refused turn cannot race another
    /// resume mid-review.
    pub fn try_acquire_turn_lease(&self) -> io::Result<SessionTurnLease> {
        match self {
            Self::Flat(journal) => journal.try_acquire_turn_lease().map(SessionTurnLease::Flat),
            Self::Native(journal) => journal
                .try_acquire_turn_lease()
                .map(SessionTurnLease::Native),
        }
    }

    /// Whether a model-visible `user` row has no later `turn_end` (the open
    /// turn a resume attempts to continue). Staged seam (H3/M9 boot_resume and
    /// the daemon's turn-open refusal gate consume it); the gate's
    /// disposition check already covers a closed turn, so the pure engine
    /// resume path does not double-check it yet.
    #[allow(dead_code)]
    pub fn turn_is_open(&self) -> bool {
        match self {
            Self::Flat(journal) => journal.turn_is_open(),
            Self::Native(journal) => journal.turn_is_open(),
        }
    }

    /// H3: recovery facts over the current durable journal (facts-only;
    /// never mutates the journal, never invokes a provider or effect).
    pub fn recover(&self) -> io::Result<crate::engine::recovery::RecoverySummary> {
        match self {
            Self::Flat(journal) => crate::engine::recovery::recover_events(journal.events()),
            Self::Native(journal) => {
                crate::engine::recovery::recover_native_events(journal.events())
            }
        }
    }
}

fn flat_event(event: &NativeEvent) -> JournalEvent {
    let mut fields = event.payload.clone();
    // The verified envelope wins over same-named payload fields.
    fields.insert("n".into(), Value::from(event.seq));
    fields.insert("ts".into(), Value::from(event.ts));
    fields.insert("kind".into(), Value::from(event.kind.clone()));
    JournalEvent { fields }
}

impl SessionEvent {
    pub fn kind(&self) -> Option<&str> {
        match self {
            Self::Flat(event) => event.kind(),
            // Envelope wins: payload keys never shadow the native identity
            // (mirrors flat emit_locked dropping payload n/ts/kind keys).
            Self::Native(event) => Some(&event.kind),
        }
    }

    pub fn n(&self) -> Option<u64> {
        match self {
            Self::Flat(event) => event.n(),
            Self::Native(event) => Some(event.seq),
        }
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Self::Flat(event) => event.get(key),
            Self::Native(event) => event.payload.get(key),
        }
    }

    /// F6a1: one record's model view as a flat-shaped object. Flat delegates
    /// `JournalEvent::to_value` (the fields clone, n/ts/kind included);
    /// native clones the payload and then inserts the envelope n/ts/kind
    /// AFTER it, so any same-named payload keys are always overwritten by
    /// the envelope. `legacy` provenance and unknown `extra` envelope keys
    /// never enter the model view. Staged seam: F6a2/a3 consume it from the
    /// lib; until then only the port tests call it.
    #[allow(dead_code)]
    pub fn to_value(&self) -> Value {
        match self {
            Self::Flat(event) => event.to_value(),
            Self::Native(event) => Value::Object(flat_event(event).fields),
        }
    }

    /// F6a1: the same record as a native-envelope event. Native is a faithful
    /// clone (legacy/extra travel). Flat synthesizes the envelope: schema =
    /// the native SCHEMA, `seq = n or fallback_seq`, `event_id = "flat:{n}"`,
    /// and the pinned F6a1 ts convention — `fields["ts"]` when present
    /// (numeric), else `0.0` (documented in the RUST-PORT-STATUS F6a1 ledger
    /// row). The flat n/ts/kind keys are stripped from the payload: identity
    /// lives in the envelope, matching the importer's converted payloads.
    /// Staged seam: F6a2/a3 consume it from the lib; until then only the port
    /// tests call it.
    #[allow(dead_code)]
    pub fn to_native_event(&self, fallback_seq: u64) -> NativeEvent {
        match self {
            Self::Native(event) => event.as_ref().clone(),
            Self::Flat(event) => {
                let n = event.n().unwrap_or(fallback_seq);
                let ts = event
                    .fields
                    .get("ts")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let kind = event.kind().unwrap_or_default().to_owned();
                let mut payload = event.fields.clone();
                payload.remove("n");
                payload.remove("ts");
                payload.remove("kind");
                NativeEvent {
                    schema: SCHEMA.to_owned(),
                    seq: n,
                    event_id: format!("flat:{n}"),
                    ts,
                    kind,
                    payload,
                    legacy: None,
                    extra: Map::new(),
                }
            }
        }
    }
}

impl RecoveryRecord for SessionEvent {
    fn kind(&self) -> Option<&str> {
        SessionEvent::kind(self)
    }
    fn n(&self) -> Option<u64> {
        SessionEvent::n(self)
    }
    fn get(&self, field: &str) -> Option<&Value> {
        SessionEvent::get(self, field)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_journal::NativeJournal;
    use serde_json::json;
    use tempfile::tempdir;

    fn native_home() -> (tempfile::TempDir, NativeJournal) {
        let home = tempdir().unwrap();
        let journal = NativeJournal::create_session(home.path(), "port", Map::new()).unwrap();
        (home, journal)
    }

    fn cloned_values(journal: &SessionJournal) -> Vec<Value> {
        journal
            .read_all()
            .unwrap()
            .iter()
            .map(SessionEvent::to_value)
            .collect()
    }

    #[test]
    fn borrowed_projection_matches_owned_rows_on_both_backends() {
        let flat_home = tempdir().unwrap();
        let flat = SessionJournal::Flat(Journal::new(flat_home.path(), "port").unwrap());
        let (_native_home, native) = native_home();
        for mut journal in [flat, SessionJournal::Native(native)] {
            for (kind, fields) in [
                ("turn_start", json!({"turn_id":"t"})),
                ("user", json!({"text":"test 🦔","nested":{"z":1,"a":2}})),
                ("stream_text", json!({"payload":{"text":"draft"}})),
                (
                    "action",
                    json!({"name":"read","call_id":"c","arguments":{"path":"a"}}),
                ),
                ("tool_result", json!({"call_id":"c","text":"evidence"})),
                ("assistant", json!({"text":"answer"})),
                ("turn_end", json!({"reason":"done"})),
            ] {
                journal.emit(kind, fields).unwrap();
            }
            let snapshot = journal.read_context_snapshot().unwrap();
            // Persisted episode verification also depends on key order.
            assert_eq!(
                serde_json::to_vec(snapshot.raw_events()).unwrap(),
                serde_json::to_vec(&cloned_values(&journal)).unwrap()
            );
            assert_eq!(
                journal.projected_messages(),
                crate::engine::project_messages(&journal.read_all().unwrap())
            );
        }
    }

    #[test]
    #[ignore = "manual paired timing of synthetic journal projections"]
    fn benchmark_borrowed_projection() {
        use std::hint::black_box;
        use std::time::Instant;

        let home = tempdir().unwrap();
        let mut flat = Journal::new(home.path(), "timing").unwrap();
        let mut data = Vec::new();
        let body = "x".repeat(1024);
        for n in 0..4096 {
            let kind = if n % 8 == 0 {
                "assistant"
            } else {
                "stream_text"
            };
            let row = json!({"n":n,"kind":kind,"ts":n,"text":body,"usage":{"count":n}});
            serde_json::to_writer(&mut data, &row).unwrap();
            data.push(b'\n');
        }
        std::fs::write(flat.events_path(), &data).unwrap();
        flat.refresh().unwrap();
        let journal = SessionJournal::Flat(flat);
        let previous = || {
            let events = cloned_values(&journal);
            black_box(persisted_episode::rejections(
                journal.events_path(),
                &events,
            ));
            black_box(events);
            black_box(crate::engine::project_messages(
                &journal.read_all().unwrap(),
            ));
        };
        let current = || {
            black_box(journal.read_context_snapshot().unwrap());
            black_box(journal.projected_messages());
        };
        assert_eq!(journal.projection_values(), cloned_values(&journal));
        let mut timings = [[0_u128; 10]; 2];
        for pair in 0..=10 {
            for side in [pair % 2, 1 - pair % 2] {
                let start = Instant::now();
                if side == 0 {
                    previous();
                } else {
                    current();
                }
                if pair > 0 {
                    timings[side][pair - 1] = start.elapsed().as_micros();
                }
            }
        }
        let median = timings.map(|mut samples| {
            samples.sort_unstable();
            (samples[4] + samples[5]) / 2
        });
        println!(
            "projection rows={} bytes={} pairs=10 median_us old={} new={}",
            journal.event_count(),
            data.len(),
            median[0],
            median[1]
        );
    }

    #[test]
    fn accessor_and_recovery_record_parity_across_variants() {
        let flat_home = tempdir().unwrap();
        let mut flat = SessionJournal::Flat(Journal::new(flat_home.path(), "port").unwrap());
        let (_native_home, native) = native_home();
        let mut native = SessionJournal::Native(native);
        let flat_event = flat
            .emit("user", json!({"text":"hello","extra":{"kept":true}}))
            .unwrap();
        let native_event = native
            .emit("user", json!({"text":"hello","extra":{"kept":true}}))
            .unwrap();
        assert_eq!(flat_event.kind(), Some("user"));
        assert_eq!(native_event.kind(), Some("user"));
        assert_eq!(flat_event.n(), Some(0));
        // Native create_session seeds a meta row at seq 0.
        assert_eq!(native_event.n(), Some(1));
        assert_eq!(flat_event.get("text"), Some(&json!("hello")));
        assert_eq!(native_event.get("text"), Some(&json!("hello")));
        assert_eq!(flat_event.get("extra"), native_event.get("extra"));
        assert_eq!(flat_event.get("missing"), None);
        assert_eq!(native_event.get("missing"), None);
        // The RecoveryRecord view delegates to the same accessors.
        assert_eq!(RecoveryRecord::kind(&native_event), Some("user"));
        assert_eq!(RecoveryRecord::n(&native_event), Some(1));
        assert_eq!(
            RecoveryRecord::get(&native_event, "text"),
            Some(&json!("hello"))
        );
        // read_all wraps every row in the matching variant.
        assert_eq!(flat.read_all().unwrap().len(), 1);
        assert_eq!(native.read_all().unwrap().len(), 2);
        assert_eq!(native.read_all().unwrap()[0].kind(), Some("meta"));
    }

    #[test]
    fn native_envelope_wins_over_payload_collisions() {
        let event = NativeEvent {
            schema: "kepik.rust.session/1".into(),
            seq: 7,
            event_id: "ev_test".into(),
            ts: 1.0,
            kind: "user".into(),
            payload: Map::from_iter([
                ("n".into(), json!(99)),
                ("ts".into(), json!(0)),
                ("kind".into(), json!("fake")),
                ("text".into(), json!("hi")),
            ]),
            legacy: Some(json!({"n":123,"kind":"legacy"})),
            extra: Map::new(),
        };
        let view = SessionEvent::Native(Box::new(event));
        // Envelope identity wins; payload collisions never shadow it.
        assert_eq!(view.kind(), Some("user"));
        assert_eq!(view.n(), Some(7));
        assert_eq!(view.get("text"), Some(&json!("hi")));
        // Provenance and envelope extras never reach the content view.
        assert_eq!(view.get("legacy"), None);
        assert_eq!(view.get("schema"), None);
        assert_eq!(view.get("event_id"), None);
    }

    #[test]
    fn non_object_emit_wraps_under_data_on_both_backends() {
        let flat_home = tempdir().unwrap();
        let mut flat = SessionJournal::Flat(Journal::new(flat_home.path(), "port").unwrap());
        let (_native_home, native) = native_home();
        let mut native = SessionJournal::Native(native);
        for value in [json!(5), json!("text"), json!([1, 2]), json!(null)] {
            let flat_event = flat.emit("x", value.clone()).unwrap();
            let native_event = native.emit("x", value.clone()).unwrap();
            assert_eq!(flat_event.get("data"), Some(&value));
            assert_eq!(native_event.get("data"), Some(&value));
        }
        assert_eq!(native.event_count(), 5); // meta + 4 wrapped rows
    }

    #[test]
    fn refresh_absorbs_foreign_append_and_count_follows() {
        // Flat: a second handle appends; the port absorbs on refresh.
        let flat_home = tempdir().unwrap();
        let mut flat = SessionJournal::Flat(Journal::new(flat_home.path(), "port").unwrap());
        assert_eq!(flat.event_count(), 0);
        let mut foreign = Journal::open_existing(flat_home.path(), "port").unwrap();
        foreign.emit("user", json!({"text":"foreign"})).unwrap();
        flat.refresh().unwrap();
        assert_eq!(flat.event_count(), 1);
        assert_eq!(
            flat.read_all().unwrap()[0].get("text"),
            Some(&json!("foreign"))
        );
        // Native: same absorption through the prefix-verified refresh.
        let (native_home, native) = native_home();
        let mut native = SessionJournal::Native(native);
        assert_eq!(native.event_count(), 1); // meta
        let mut foreign = NativeJournal::open_session(native_home.path(), "port").unwrap();
        foreign
            .append("user", Map::from_iter([("text".into(), json!("foreign"))]))
            .unwrap();
        native.refresh().unwrap();
        assert_eq!(native.event_count(), 2);
        assert_eq!(
            native.read_all().unwrap()[1].get("text"),
            Some(&json!("foreign"))
        );
    }

    #[test]
    fn emit_matches_direct_writer_output_including_redaction() {
        let secret = "leak sk-abcdefghijklmnop1234 and [secret]x[/secret]";
        // Flat: port emit == direct writer emit (one boundary, no bypass).
        let port_home = tempdir().unwrap();
        let direct_home = tempdir().unwrap();
        let mut port = SessionJournal::Flat(Journal::new(port_home.path(), "port").unwrap());
        let mut direct = Journal::new(direct_home.path(), "port").unwrap();
        let ported = port.emit("user", json!({"text":secret})).unwrap();
        let written = direct.emit("user", json!({"text":secret})).unwrap();
        assert_eq!(ported.get("text"), written.get("text"));
        let text = ported.get("text").unwrap().as_str().unwrap();
        assert!(text.contains(crate::storage::redaction::PATTERN_MARKER));
        assert!(text.contains(crate::storage::redaction::SECRET_SPAN_MARKER));
        assert!(!text.contains("sk-abcdefghijklmnop1234"));
        // Native: port emit == direct append, and identical to flat's output.
        let (native_port_home, native_port) = native_home();
        let (native_direct_home, mut native_direct) = native_home();
        let mut port = SessionJournal::Native(native_port);
        let ported = port.emit("user", json!({"text":secret})).unwrap();
        let written = native_direct
            .append("user", Map::from_iter([("text".into(), json!(secret))]))
            .unwrap();
        assert_eq!(ported.get("text"), Some(&written.payload["text"]));
        // Cross-format: the native boundary redacts identically to flat.
        assert_eq!(ported.get("text").unwrap().as_str().unwrap(), text);
        let _ = (native_port_home, native_direct_home);
    }

    #[test]
    fn session_journal_and_event_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<SessionJournal>();
        assert_send::<SessionEvent>();
    }

    #[test]
    fn emit_preserves_strict_row_order_across_both_backends() {
        let flat_home = tempdir().unwrap();
        let mut flat = SessionJournal::Flat(Journal::new(flat_home.path(), "port").unwrap());
        let (_native_home, native) = native_home();
        let mut native = SessionJournal::Native(native);
        for (journal, has_meta) in [(&mut flat, false), (&mut native, true)] {
            for (index, (kind, text)) in ["user", "assistant", "tool_result", "turn_end"]
                .iter()
                .zip(["a", "b", "c", "d"])
                .enumerate()
            {
                let event = journal.emit(kind, json!({"text": text})).unwrap();
                assert_eq!(event.n(), Some(index as u64 + has_meta as u64), "{kind}");
            }
            let rows = journal.read_all().unwrap();
            let event_rows = if has_meta { &rows[1..] } else { &rows[..] };
            assert_eq!(event_rows.len(), 4);
            for (index, row) in event_rows.iter().enumerate() {
                assert_eq!(row.n(), Some(index as u64 + has_meta as u64), "row {index}");
            }
            assert_eq!(
                event_rows
                    .iter()
                    .map(|row| row.kind().unwrap_or(""))
                    .collect::<Vec<_>>(),
                vec!["user", "assistant", "tool_result", "turn_end"],
                "read order must match emit order"
            );
        }
    }

    #[test]
    fn emit_fails_closed_on_a_pending_restore_intent_for_both_backends() {
        // A storage-level refusal must surface as an Err and must never leave a
        // phantom row behind. The restore-intent marker is the deterministic
        // fail-closed refusal both storage writers share.
        let flat_home = tempdir().unwrap();
        let mut flat = SessionJournal::Flat(Journal::new(flat_home.path(), "port").unwrap());
        let (_native_home, native) = native_home();
        let mut native = SessionJournal::Native(native);
        let flat_intent = flat
            .events_path()
            .parent()
            .unwrap()
            .join(".restore-intent.json");
        let native_intent = native
            .events_path()
            .parent()
            .unwrap()
            .join(".restore-intent.json");
        for (journal, intent_path) in [(&mut flat, flat_intent), (&mut native, native_intent)] {
            let before = journal.event_count();
            std::fs::write(&intent_path, "{}").unwrap();
            let error = match journal.emit("user", json!({"text": "blocked"})) {
                Ok(_) => panic!("a pending restore intent must refuse the append"),
                Err(error) => error,
            };
            assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock, "{error}");
            assert_eq!(
                journal.event_count(),
                before,
                "a refused append must not advance the in-memory projection"
            );
            // Removing the intent clears the refusal and the same write lands.
            std::fs::remove_file(&intent_path).unwrap();
            let recovered = journal.emit("user", json!({"text": "recovered"})).unwrap();
            assert_eq!(
                recovered.n(),
                Some(before as u64),
                "the recovered row is next in order"
            );
            assert_eq!(journal.event_count(), before + 1);
        }
    }

    #[test]
    fn refresh_keeps_foreign_appends_in_order_with_monotonic_numbers() {
        // A foreign append must be absorbed without reordering: the local rows
        // keep their numbers and the foreign row takes the next one.
        let flat_home = tempdir().unwrap();
        let mut flat = SessionJournal::Flat(Journal::new(flat_home.path(), "port").unwrap());
        flat.emit("user", json!({"text": "local"})).unwrap();
        let mut foreign = Journal::open_existing(flat_home.path(), "port").unwrap();
        foreign
            .emit("assistant", json!({"text": "foreign"}))
            .unwrap();
        flat.refresh().unwrap();
        let rows = flat.read_all().unwrap();
        assert_eq!(
            rows.iter()
                .map(|row| (row.kind(), row.n()))
                .collect::<Vec<_>>(),
            vec![(Some("user"), Some(0)), (Some("assistant"), Some(1))]
        );
    }

    #[test]
    fn session_event_to_value_flat_and_native_envelope_wins() {
        // Flat arm: pure delegation to `JournalEvent::to_value` (the fields
        // clone — n/ts/kind included, exactly like the flat wire).
        let flat = SessionEvent::Flat(JournalEvent {
            fields: Map::from_iter([
                ("n".into(), json!(3)),
                ("ts".into(), json!(10.5)),
                ("kind".into(), json!("user")),
                ("text".into(), json!("hi")),
            ]),
        });
        assert_eq!(
            flat.to_value(),
            json!({"n": 3, "ts": 10.5, "kind": "user", "text": "hi"})
        );
        // Native arm: payload clone with the envelope n/ts/kind inserted
        // AFTER the payload, so payload collisions are always overwritten;
        // legacy provenance and unknown extra envelope keys never enter the
        // model view.
        let native = SessionEvent::Native(Box::new(NativeEvent {
            schema: SCHEMA.into(),
            seq: 7,
            event_id: "ev_test".into(),
            ts: 2.5,
            kind: "assistant".into(),
            payload: Map::from_iter([
                ("n".into(), json!(99)),
                ("ts".into(), json!(0)),
                ("kind".into(), json!("fake")),
                ("text".into(), json!("answer")),
            ]),
            legacy: Some(json!({"n": 123, "kind": "legacy"})),
            extra: Map::from_iter([("future".into(), json!(true))]),
        }));
        assert_eq!(
            native.to_value(),
            json!({"n": 7, "ts": 2.5, "kind": "assistant", "text": "answer"})
        );
    }

    #[test]
    fn session_event_to_native_event_flat_sequence() {
        // Flat arm: synthesized envelope — seq = n or fallback, event_id =
        // "flat:{n}", schema pinned to the native SCHEMA, and the pinned R4
        // lane decision: ts = fields["ts"] when present (numeric), else 0.0.
        let with_n = SessionEvent::Flat(JournalEvent {
            fields: Map::from_iter([
                ("n".into(), json!(3)),
                ("ts".into(), json!(10.5)),
                ("kind".into(), json!("user")),
                ("text".into(), json!("hi")),
            ]),
        });
        let synthesized = with_n.to_native_event(41);
        assert_eq!(synthesized.schema, SCHEMA);
        assert_eq!(synthesized.seq, 3);
        assert_eq!(synthesized.event_id, "flat:3");
        assert_eq!(synthesized.ts, 10.5, "fields ts wins when numeric (R4)");
        assert_eq!(synthesized.kind, "user");
        assert_eq!(synthesized.payload.get("text"), Some(&json!("hi")));
        assert_eq!(synthesized.legacy, None);
        assert!(synthesized.extra.is_empty());
        // Identity lives in the envelope: the converted payload never keeps
        // the flat n/ts/kind keys (the converter contract strikes them, so
        // the payload view matches imported rows exactly).
        assert_eq!(synthesized.payload.get("n"), None);
        assert_eq!(synthesized.payload.get("ts"), None);
        assert_eq!(synthesized.payload.get("kind"), None);
        // No n, no ts: fallback sequence and the 0.0 default.
        let bare = SessionEvent::Flat(JournalEvent {
            fields: Map::from_iter([
                ("kind".into(), json!("tool_result")),
                ("text".into(), json!("out")),
            ]),
        });
        let synthesized = bare.to_native_event(9);
        assert_eq!(synthesized.seq, 9);
        assert_eq!(synthesized.event_id, "flat:9");
        assert_eq!(synthesized.ts, 0.0, "absent fields ts falls to 0.0 (R4)");
        // Native arm: a faithful clone (envelope, payload, legacy and extra
        // all travel).
        let original = NativeEvent {
            schema: SCHEMA.into(),
            seq: 5,
            event_id: "ev_a".into(),
            ts: 1.0,
            kind: "user".into(),
            payload: Map::from_iter([("text".into(), json!("x"))]),
            legacy: Some(json!({"n": 4})),
            extra: Map::from_iter([("k".into(), json!(1))]),
        };
        let cloned = SessionEvent::Native(Box::new(original.clone())).to_native_event(0);
        assert_eq!(cloned, original);
    }

    #[test]
    fn scratch_names_remain_session_bound_across_both_journals() {
        let home = tempdir().unwrap();
        let flat = SessionJournal::Flat(Journal::new(home.path(), "port").unwrap());
        let (_native_home, native) = native_home();
        let native = SessionJournal::Native(native);
        let mut names = crate::storage::scratch::ScratchNames::default();
        for (i, journal) in [&flat, &native, &flat].into_iter().enumerate() {
            let body = "fresh contents";
            let alias = journal.offload("alpha", body).unwrap();
            let reused = journal
                .offload_with_names("beta", body, Some(&mut names))
                .unwrap();
            assert_eq!(names.scans, i + 1);
            assert_eq!(reused, alias);
            assert_eq!(reused.parent().unwrap(), journal.scratch_dir());
            assert_eq!(std::fs::read_to_string(&reused).unwrap(), body);
            std::fs::remove_file(&reused).unwrap();
            let new = journal
                .offload_with_names("gamma", body, Some(&mut names))
                .unwrap();
            assert_ne!(new, reused);
            assert_eq!(names.scans, i + 1);
            assert_eq!(std::fs::read_to_string(&new).unwrap(), body);
            std::fs::remove_file(&new).unwrap();
        }
    }

    #[test]
    fn session_journal_offload_flat_and_native_content_addressed() {
        let tag = "ev";
        let content = "hello content";
        // The content address both backends share: lowercase sha256 hex,
        // first 24 chars, "{tag}-{digest}.txt" under the session scratch dir.
        let digest: String = {
            use sha2::{Digest, Sha256};
            Sha256::digest(content.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect()
        };
        let expected_suffix = format!("-{}.txt", &digest[..24]);
        // Flat: delegates Journal::offload(&str).
        let flat_home = tempdir().unwrap();
        let flat = SessionJournal::Flat(Journal::new(flat_home.path(), "port").unwrap());
        let flat_path = flat.offload(tag, content).unwrap();
        assert!(
            flat_path.to_string_lossy().ends_with(&expected_suffix),
            "content-addressed flat name: {flat_path:?}"
        );
        assert_eq!(std::fs::read(&flat_path).unwrap(), content.as_bytes());
        assert_eq!(
            flat.offload(tag, content).unwrap(),
            flat_path,
            "dedupe by content"
        );
        // events_path delegates to the flat events file.
        assert!(
            flat.events_path()
                .to_string_lossy()
                .ends_with("events.jsonl"),
            "flat events_path: {:?}",
            flat.events_path()
        );
        // Native: delegates NativeJournal::offload(&[u8]) — same content, so
        // the SAME content address.
        let (_native_home, native) = native_home();
        let native = SessionJournal::Native(native);
        let native_path = native.offload(tag, content).unwrap();
        assert!(
            native_path.to_string_lossy().ends_with(&expected_suffix),
            "content-addressed native name: {native_path:?}"
        );
        assert_eq!(std::fs::read(&native_path).unwrap(), content.as_bytes());
        assert_eq!(
            native.offload(tag, content).unwrap(),
            native_path,
            "dedupe by content"
        );
        // Both arms keep their own invalid-tag vocabulary (the &str vs &[u8]
        // bridge must not blur the storage error strings).
        let err = flat.offload("bad tag!", "x").unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(err.to_string(), "invalid scratch tag");
        let err = native.offload("bad tag!", "x").unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(err.to_string(), "invalid native scratch tag");
    }
}

use super::{assert_episode_workstate, seed_episode_history, EPISODE_CLAIM, EPISODE_SID};
use crate::engine::{
    context_pipeline::{ContextPipeline, ContextSpineConfig, PreparedContext},
    journal_port::{SessionEvent, SessionJournal},
};
use crate::journal::Journal;
use crate::memory::context_assembly::{event_groups, fold_span};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    ops::Range,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

fn assemble(
    home: &Path,
    workspace: &Path,
    journal: &SessionJournal,
    window: u64,
    write: bool,
) -> PreparedContext {
    let spine = ContextPipeline::open(
        ContextSpineConfig { enabled: true },
        home,
        workspace,
        EPISODE_SID,
    )
    .unwrap();
    spine.configure_episode_rehearsal(window, write);
    spine
        .assemble(
            journal.read_context_snapshot().unwrap(),
            "episode-binding",
            &[],
            "",
            None,
            Some(journal),
            crate::engine::context_pipeline::RouteIdentity {
                model: "",
                protocol: None,
                route: None,
            },
        )
        .unwrap()
}

fn reopen(home: &Path, workspace: &Path, window: u64) -> PreparedContext {
    assemble(home, workspace, &open_journal(home), window, false)
}

fn open_journal(home: &Path) -> SessionJournal {
    SessionJournal::Flat(Journal::open_existing(home, EPISODE_SID).unwrap())
}

fn check_gap(view: &PreparedContext, row: &Value, reason: &str) {
    assert!(
        view.stats.gaps.contains(&format!(
            "episode provenance gap at row {}: {reason}",
            row["n"]
        )),
        "{:?}",
        view.stats.gaps
    );
}

fn historical_episode(view: &PreparedContext) -> Option<&str> {
    view.projection.messages.iter().find_map(|message| {
        message
            .content
            .starts_with("<historical-episodes")
            .then_some(message.content.as_str())
    })
}

fn inline_old_assistant(view: &PreparedContext) -> Option<&str> {
    view.projection.messages.iter().find_map(|message| {
        (message.role == "assistant" && message.content.starts_with(EPISODE_CLAIM))
            .then_some(message.content.as_str())
    })
}

fn workstate(view: &PreparedContext) -> &str {
    &view
        .projection
        .messages
        .iter()
        .find(|message| message.content.starts_with("<work-state>"))
        .expect("active WorkState")
        .content
}

fn jsonl_with_episode(prefix: &[u8], episode: &Value) -> Vec<u8> {
    let mut bytes = prefix.to_vec();
    serde_json::to_writer(&mut bytes, episode).unwrap();
    bytes.push(b'\n');
    bytes
}

struct Rehearsal {
    root: TempDir,
    home: PathBuf,
    workspace: PathBuf,
    events_path: PathBuf,
    spill_path: PathBuf,
    prefix: Vec<u8>,
    episode: Value,
    spill: Vec<u8>,
    old_reply: String,
}

impl Rehearsal {
    fn new(with_receipt: bool) -> Self {
        let root = TempDir::new().unwrap();
        let home = root.path().join("control-home");
        let workspace = root.path().join("cwd");
        fs::create_dir(&workspace).unwrap();
        let mut journal = Journal::new(&home, EPISODE_SID).unwrap();
        seed_episode_history(&mut journal, with_receipt);
        journal
            .emit("user", json!({"text": "What should the label say?"}))
            .unwrap();
        let prefix = fs::read(journal.events_path()).unwrap();
        let mut journal = SessionJournal::Flat(journal);
        assemble(&home, &workspace, &journal, 6144, true)
            .append_rehearsed_episode(&mut journal)
            .unwrap();
        let events_path = journal.events_path().to_owned();
        let rows = journal.read_all().unwrap();
        let episode = rows.last().unwrap().to_value();
        let end = if with_receipt { 6 } else { 4 };
        assert_eq!(episode["kind"], "episode");
        assert_eq!(episode["start"], 0);
        assert_eq!(episode["end"], end);
        assert_eq!(
            fs::read(&events_path).unwrap(),
            jsonl_with_episode(&prefix, &episode),
        );
        assert!(
            rows.iter()
                .all(|row| row.kind() != Some("provider_request")),
            "the fixture generates the real pressure episode without a provider"
        );
        let key = episode["source"].as_str().unwrap();
        let spill_path = journal.session_dir().join("scratch").join(key);
        let spill = fs::read(&spill_path).unwrap();
        assert_eq!(
            episode["source_sha256"],
            format!("{:x}", Sha256::digest(&spill))
        );
        let span = rows[..end]
            .iter()
            .map(SessionEvent::to_value)
            .collect::<Vec<_>>();
        assert_eq!(spill, serde_json::to_vec(&span).unwrap());
        let old_reply = span[3]["text"].as_str().unwrap().to_owned();
        Self {
            root,
            home,
            workspace,
            events_path,
            spill_path,
            prefix,
            episode,
            spill,
            old_reply,
        }
    }

    fn reopen(&self, window: u64) -> PreparedContext {
        reopen(&self.home, &self.workspace, window)
    }

    fn write_episode_image(&self, episode: &Value) -> Vec<u8> {
        let bytes = jsonl_with_episode(&self.prefix, episode);
        fs::write(&self.events_path, &bytes).unwrap();
        bytes
    }
}

#[test]
fn reopened_episode_rejects_foreign_spill_with_matching_digest() {
    let fixture = Rehearsal::new(false);
    let control = fixture.reopen(32768);
    assert!(control.stats.pressure.rungs.is_empty());
    let history = historical_episode(&control).expect("reopened control uses its real spill");
    let key = fixture.episode["source"].as_str().unwrap();
    assert!(history.contains("[0:4]"));
    assert!(history.contains(&format!("[source: {key}]")));
    assert!(inline_old_assistant(&control).is_none());
    assert_episode_workstate(workstate(&control));
    assert!(!control
        .stats
        .gaps
        .iter()
        .any(|gap| gap.contains("episode provenance gap")));

    // Same length, real content address, and correct full digest. The only
    // thing this otherwise intact spill cannot prove is THESE journal rows.
    let original = std::str::from_utf8(&fixture.spill).unwrap();
    assert_eq!(original.matches("Use Birch").count(), 1);
    let foreign = original.replacen("Use Birch", "Use Larch", 1);
    assert_eq!(foreign.len(), fixture.spill.len());
    let foreign_digest = format!("{:x}", Sha256::digest(foreign.as_bytes()));
    assert_ne!(foreign_digest, fixture.episode["source_sha256"]);
    let key = format!("episode-0-4-{}.txt", &foreign_digest[..24]);
    let negative_home = fixture.root.path().join("negative-home");
    let session = negative_home.join("sessions").join(EPISODE_SID);
    let scratch = session.join("scratch");
    fs::create_dir_all(&scratch).unwrap();
    let foreign_path = scratch.join(&key);
    fs::write(&foreign_path, foreign.as_bytes()).unwrap();
    let negative_path = session.join("events.jsonl");
    let mut episode = fixture.episode.clone();
    episode["source"] = json!(key);
    episode["source_sha256"] = json!(foreign_digest);
    let negative_bytes = jsonl_with_episode(&fixture.prefix, &episode);
    fs::write(&negative_path, &negative_bytes).unwrap();
    let actual_spill = fs::read(&foreign_path).unwrap();
    assert_eq!(
        episode["source_sha256"],
        format!("{:x}", Sha256::digest(&actual_spill))
    );

    let reopened = reopen(&negative_home, &fixture.workspace, 32768);
    assert!(
        historical_episode(&reopened).is_none(),
        "a digest-valid foreign spill must not become historical context"
    );
    assert_eq!(
        inline_old_assistant(&reopened),
        Some(fixture.old_reply.as_str())
    );
    assert_eq!(workstate(&reopened), workstate(&control));
    assert_episode_workstate(workstate(&reopened));
    assert!(reopened.stats.pressure.rungs.is_empty());
    check_gap(
        &reopened,
        &episode,
        "scratch source does not match the journal span",
    );
    assert_eq!(fs::read(&negative_path).unwrap(), negative_bytes);
    assert_eq!(fs::read(&foreign_path).unwrap(), actual_spill);
    assert_eq!(
        fs::read(&fixture.events_path).unwrap(),
        jsonl_with_episode(&fixture.prefix, &fixture.episode),
    );
    assert_eq!(fs::read(&fixture.spill_path).unwrap(), fixture.spill);
}

fn next_fold(home: &Path) -> Option<(u64, u64)> {
    let view = open_journal(home)
        .read_context_snapshot()
        .unwrap()
        .into_projection();
    let (cutoff, groups) = event_groups(&view.events);
    fold_span(&view.events, cutoff, &groups).map(|span| (span.start, span.end))
}

#[test]
fn reopened_episode_rejects_missing_and_tampered_sources_for_evidence_and_pressure() {
    let fixture = Rehearsal::new(true);
    let valid = fixture.reopen(32768);
    assert!(historical_episode(&valid).unwrap().contains("[0:6]"));
    assert_eq!(valid.stats.evidence.rendered_rows, 1);
    assert_eq!(valid.stats.evidence.elided_visible, 0);
    assert_eq!(next_fold(&fixture.home), None);

    fs::write(&fixture.events_path, &fixture.prefix).unwrap();
    let wide = fixture.reopen(32768);
    let narrow = fixture.reopen(6144);
    assert_eq!(wide.stats.evidence.resolved_rows, 1);
    assert!(!wide.stats.evidence.rendered);
    assert_eq!(wide.stats.evidence.elided_visible, 1);
    assert!(wide
        .projection
        .messages
        .iter()
        .any(|m| m.role == "tool" && m.content.contains("Label receipt.")));
    assert!(narrow.stats.pressure.before_tokens > narrow.stats.pressure.available);
    assert!(!narrow.stats.pressure.rungs.is_empty());
    assert_eq!(next_fold(&fixture.home), Some((0, 6)));
    assert_episode_workstate(workstate(&wide));

    let mut wrong_digest_row = fixture.episode.clone();
    let good_digest = fixture.episode["source_sha256"].as_str().unwrap();
    let mut wrong_digest = good_digest.to_owned();
    let last = if good_digest.ends_with('0') { "1" } else { "0" };
    wrong_digest.replace_range(63.., last);
    assert_eq!(&wrong_digest[..24], &good_digest[..24]);
    wrong_digest_row["source_sha256"] = json!(wrong_digest);
    let foreign =
        std::str::from_utf8(&fixture.spill)
            .unwrap()
            .replacen("Use Birch", "Use Larch", 1);
    assert_eq!(foreign.len(), fixture.spill.len());
    assert_ne!(foreign.as_bytes(), fixture.spill);
    for (row, bytes, reason) in [
        (
            &fixture.episode,
            None,
            "scratch source is unavailable or unsafe",
        ),
        (
            &fixture.episode,
            Some(foreign.as_bytes()),
            "scratch source digest mismatch",
        ),
        (
            &wrong_digest_row,
            Some(fixture.spill.as_slice()),
            "scratch source digest mismatch",
        ),
    ] {
        let journal_bytes = fixture.write_episode_image(row);
        if fixture.spill_path.exists() {
            fs::remove_file(&fixture.spill_path).unwrap();
        }
        if let Some(bytes) = bytes {
            fs::write(&fixture.spill_path, bytes).unwrap();
        }
        let rejected = fixture.reopen(32768);
        check_gap(&rejected, row, reason);
        assert_eq!(rejected.projection, wide.projection);
        assert_eq!(rejected.stats.evidence, wide.stats.evidence);
        assert_eq!(next_fold(&fixture.home), Some((0, 6)));
        let pressured = fixture.reopen(6144);
        if bytes.is_none() {
            // The spill is a cache of journal-derived bytes: a missing file
            // is re-derived byte-identically under pressure (restart
            // survival), so the fold proposal regenerates exactly as the
            // control produced it.
            assert_eq!(pressured.projection, narrow.projection);
            assert_eq!(pressured.stats.pressure, narrow.stats.pressure);
            assert!(pressured.stats.pressure.fold_proposal.is_some());
            assert_eq!(
                fs::read(&fixture.spill_path).ok().as_deref(),
                Some(fixture.spill.as_slice())
            );
        } else {
            // A present file is never overwritten: foreign bytes keep the
            // fold blocked and stay byte-identical as tamper evidence; a
            // correct file under a wrong-digest row still re-folds from the
            // journal events (fresh generation, not reuse of the row).
            assert_eq!(fs::read(&fixture.spill_path).ok().as_deref(), bytes);
            let wrong_digest_row = row["source_sha256"] != fixture.episode["source_sha256"];
            if wrong_digest_row {
                assert!(pressured.stats.pressure.fold_proposal.is_some());
            } else {
                assert!(pressured.stats.pressure.fold_proposal.is_none());
            }
        }
        assert_eq!(fs::read(&fixture.events_path).unwrap(), journal_bytes);
    }
}

#[test]
fn reopened_episode_rejects_escaping_links_and_nonregular_sources() {
    use std::os::unix::fs::symlink;

    let fixture = Rehearsal::new(false);
    let check = |row: &Value, reason: &str| {
        let view = fixture.reopen(32768);
        check_gap(&view, row, reason);
        assert!(historical_episode(&view).is_none());
        assert_eq!(
            inline_old_assistant(&view),
            Some(fixture.old_reply.as_str())
        );
    };
    let key = fixture.episode["source"].as_str().unwrap();
    let session = fixture.events_path.parent().unwrap();
    let scratch = fixture.spill_path.parent().unwrap();
    let outside = session.join("outside");
    fs::create_dir(&outside).unwrap();
    let other = outside.join(key);
    fs::write(&other, &fixture.spill).unwrap();
    for reference in [
        format!("../outside/{key}"),
        fixture.spill_path.to_str().unwrap().into(),
    ] {
        let mut row = fixture.episode.clone();
        row["source"] = json!(reference);
        fixture.write_episode_image(&row);
        check(&row, "invalid scratch address");
    }

    let original = fixture.write_episode_image(&fixture.episode);
    fs::remove_file(&fixture.spill_path).unwrap();
    symlink(&other, &fixture.spill_path).unwrap();
    let unsafe_source = "scratch source is unavailable or unsafe";
    check(&fixture.episode, unsafe_source);
    fs::remove_file(&fixture.spill_path).unwrap();
    fs::hard_link(&other, &fixture.spill_path).unwrap();
    check(&fixture.episode, unsafe_source);
    fs::remove_file(&fixture.spill_path).unwrap();
    fs::create_dir(&fixture.spill_path).unwrap();
    check(&fixture.episode, unsafe_source);
    fs::remove_dir(&fixture.spill_path).unwrap();

    fs::remove_dir(scratch).unwrap();
    symlink(&outside, scratch).unwrap();
    check(&fixture.episode, unsafe_source);
    fs::remove_file(scratch).unwrap();
    fs::create_dir(scratch).unwrap();
    fs::write(&fixture.spill_path, &fixture.spill).unwrap();
    let moved = fixture.root.path().join("other-session-directory");
    fs::rename(session, &moved).unwrap();
    symlink(&moved, session).unwrap();
    check(&fixture.episode, unsafe_source);
    assert_eq!(fs::read(&fixture.events_path).unwrap(), original);
    assert_eq!(fs::read(&other).unwrap(), fixture.spill);
}

fn append_exact_episode(journal: &mut SessionJournal, span: Range<usize>, text: &str) -> Value {
    let rows = journal.read_all().unwrap();
    let originals: Vec<_> = rows[span.clone()]
        .iter()
        .filter(|row| row.kind() != Some("episode"))
        .map(SessionEvent::to_value)
        .collect();
    let spill = serde_json::to_string(&originals).unwrap();
    let path = journal.offload("episode-test", &spill).unwrap();
    journal
        .emit(
            "episode",
            json!({
                "start": span.start,
                "end": span.end,
                "source": path.file_name().unwrap().to_str().unwrap(),
                "source_sha256": format!("{:x}", Sha256::digest(spill.as_bytes())),
                "deterministic": true,
                "text": text,
            }),
        )
        .unwrap()
        .to_value()
}

#[test]
fn reopened_episode_rejects_overlap_and_gaps_but_accepts_a_contiguous_extension() {
    let fixture = Rehearsal::new(false);
    let original = fixture.reopen(32768);
    let mut journal = open_journal(&fixture.home);
    let overlap = append_exact_episode(&mut journal, 2..6, "Overlapping episode.");
    let gap = append_exact_episode(&mut journal, 5..8, "Episode that skips row 4.");
    let rejected = fixture.reopen(32768);
    check_gap(
        &rejected,
        &overlap,
        "episode range overlaps verified coverage",
    );
    check_gap(
        &rejected,
        &gap,
        "episode range leaves a gap in verified coverage",
    );
    assert_eq!(rejected.projection, original.projection);
    assert!(rejected
        .projection
        .messages
        .iter()
        .any(|m| m.role == "assistant" && m.content == "Noted."));

    // Includes the prior episode rows by position, not by value: the spill
    // must omit those rows, including the two rejected ones.
    let end = journal.event_count();
    append_exact_episode(&mut journal, 4..end, "Contiguous extension.");
    journal
        .emit("user", json!({"text": "Keep this tail."}))
        .unwrap();
    let extended = fixture.reopen(32768);
    let history = historical_episode(&extended).unwrap();
    assert!(history.contains("episode-index (2 episodes)"));
    assert!(history.contains(&format!("[4:{end}]")));
    assert!(!extended
        .projection
        .messages
        .iter()
        .any(|m| m.role == "assistant" && m.content == "Noted."));
    assert!(extended
        .projection
        .messages
        .iter()
        .any(|m| m.content == "Keep this tail."));
    assert_episode_workstate(workstate(&extended));
}

#[test]
fn reopened_episode_checks_range_and_row_positions_against_the_accepted_snapshot() {
    let fixture = Rehearsal::new(false);
    let accepted = open_journal(&fixture.home);
    let original_view = fixture.reopen(32768);
    let mut invalid = fixture.episode.clone();
    for (key, value) in [
        ("n", json!(3)),
        ("end", json!(fixture.episode["n"].as_u64().unwrap() + 1)),
        ("end", json!(0)),
    ] {
        invalid[key] = value;
        let before = fixture.write_episode_image(&invalid);
        let view = fixture.reopen(32768);
        // The gap uses the accepted row position, never the row's claimed n.
        check_gap(&view, &fixture.episode, "invalid episode range");
        assert!(historical_episode(&view).is_none());
        assert_eq!(
            inline_old_assistant(&view),
            Some(fixture.old_reply.as_str())
        );
        assert_eq!(fs::read(&fixture.events_path).unwrap(), before);
        invalid = fixture.episode.clone();
    }

    // The malformed file is internally self-consistent: its spill is the
    // exact array of the covered positions, but a covered row claims the
    // wrong number. A previously opened handle still sees its accepted rows.
    let snapshot = accepted.read_context_snapshot().unwrap();
    let mut changed = snapshot.raw_events().to_vec();
    changed[1]["n"] = json!(2);
    let spill = serde_json::to_vec(&changed[..4]).unwrap();
    let digest = format!("{:x}", Sha256::digest(&spill));
    let key = format!("episode-0-4-{}.txt", &digest[..24]);
    fs::write(fixture.spill_path.parent().unwrap().join(&key), &spill).unwrap();
    let row = changed.last_mut().unwrap();
    row["source"] = json!(key);
    row["source_sha256"] = json!(digest);
    let mut replacement = Vec::new();
    for row in changed {
        serde_json::to_writer(&mut replacement, &row).unwrap();
        replacement.push(b'\n');
    }
    fs::write(&fixture.events_path, &replacement).unwrap();
    assert_eq!(
        assemble(&fixture.home, &fixture.workspace, &accepted, 32768, false).projection,
        original_view.projection,
    );
    let reopened = fixture.reopen(32768);
    check_gap(
        &reopened,
        &fixture.episode,
        "journal row positions are not dense",
    );
    assert!(historical_episode(&reopened).is_none());
    assert_eq!(
        inline_old_assistant(&reopened),
        Some(fixture.old_reply.as_str())
    );
    assert_eq!(fs::read(&fixture.events_path).unwrap(), replacement);
}

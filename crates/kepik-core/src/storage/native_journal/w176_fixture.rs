//! Deterministic handoff of the actual native locks on a fabricated session.
use super::*;
use std::cell::RefCell;
use tempfile::tempdir;

const TURN: &str = ".turn.lock";
const CHECKPOINT: &str = ".checkpoint.lock";
const JOURNAL: &str = ".native-journal.lock";
const INTENT: &str = ".restore-intent.json";
const STAMP: &[u8] = b"W176 original diagnostic\n";
const MARKER: &[u8] = b"W176 fixture pending\n";
const BODY: &[u8] = b"W176 checkpoint target\n";
const EVENT_ID: &str = "ev_w176_fixture";

#[derive(Clone, Copy)]
enum Claim {
    Checkpoint,
    Turn,
}

impl Claim {
    fn locks(self) -> &'static [&'static str] {
        match self {
            Self::Checkpoint => &[CHECKPOINT, JOURNAL],
            Self::Turn => &[TURN],
        }
    }
}

struct Handoff {
    claim: Claim,
    session: PathBuf,
    // Release journal, checkpoint, then turn.
    owner: Option<[File; 3]>,
    inherited: Option<[File; 2]>,
    publish: bool,
    no_early_writes: bool,
    observed_owned_read: bool,
}

impl Handoff {
    fn observe_outputs(&mut self) -> io::Result<()> {
        self.no_early_writes &= !self.session.join("ckpt").try_exists()?
            && fs::read(self.session.join(TURN))?.as_slice() == STAMP;
        Ok(())
    }
}

thread_local! {
    static HANDOFF: RefCell<Option<Handoff>> = const { RefCell::new(None) };
}

struct ClearHandoff;

impl Drop for ClearHandoff {
    fn drop(&mut self) {
        HANDOFF.with(|slot| drop(slot.take()));
    }
}

fn expect_busy(file: &File) -> io::Result<()> {
    match FileExt::try_lock_exclusive(file) {
        Err(error) if error.kind() == ErrorKind::WouldBlock => Ok(()),
        result => Err(io::Error::other(format!(
            "W176 expected contention on the fixture descriptor, got {result:?}"
        ))),
    }
}

pub(super) fn before_acquire(waiter: &File) -> io::Result<()> {
    HANDOFF.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(handoff) = slot.as_mut() else {
            return Ok(());
        };
        let owner = handoff
            .owner
            .take()
            .ok_or_else(|| io::Error::other("W176 handoff was reached twice"))?;
        let held = match handoff.claim {
            Claim::Checkpoint => &owner[1],
            Claim::Turn => &owner[2],
        };
        let held_identity = NativeFileSignature::from_file(held)?;
        if !NativeFileSignature::from_file(waiter)?.same_file(held_identity) {
            return Err(io::Error::other("W176 contender opened a different lock"));
        }
        expect_busy(waiter)?;
        handoff.observe_outputs()?;
        let intent = handoff.session.join(INTENT);
        if intent.try_exists()? {
            return Err(io::Error::other("W176 marker was present before handoff"));
        }
        if handoff.publish {
            atomic_bytes(&intent, MARKER)?;
        }
        // A parallel fork can keep either descriptor alive until exec. Model it
        // through the final lock probe, even when running this test alone.
        if matches!(handoff.claim, Claim::Turn) {
            handoff.inherited = Some([held.try_clone()?, waiter.try_clone()?]);
        }
        for file in &owner {
            FileExt::unlock(file)?;
        }
        Ok(())
    })
}

pub(super) fn observe_intent_read(intent: &Path) -> io::Result<()> {
    HANDOFF.with(|slot| {
        let mut slot = slot.borrow_mut();
        // Ignore preflight. After handoff, only the ordinary claim can own
        // these locks; the fake owner's descriptors have already closed.
        let Some(handoff) = slot.as_mut().filter(|handoff| handoff.owner.is_none()) else {
            return Ok(());
        };
        if intent != handoff.session.join(INTENT).as_path() {
            return Err(io::Error::other("W176 read a different intent path"));
        }
        for &name in handoff.claim.locks() {
            expect_busy(&File::open(handoff.session.join(name))?)?;
        }
        handoff.observe_outputs()?;
        handoff.observed_owned_read = true;
        Ok(())
    })
}

fn entries(path: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort_unstable();
    names
}

fn arm(session: &Path, claim: Claim, publish: bool) -> ClearHandoff {
    let [turn, checkpoint, journal] = [TURN, CHECKPOINT, JOURNAL].map(|name| {
        let file = open_native_lock(&session.join(name)).unwrap();
        // Same OS lock order as the staged publisher, no process registry.
        FileExt::try_lock_exclusive(&file).unwrap();
        file
    });
    let clear = ClearHandoff;
    let previous = HANDOFF.with(|slot| {
        slot.replace(Some(Handoff {
            claim,
            session: session.to_path_buf(),
            owner: Some([journal, checkpoint, turn]),
            inherited: None,
            publish,
            no_early_writes: true,
            observed_owned_read: false,
        }))
    });
    assert!(previous.is_none());
    clear
}

fn assert_pending<T: std::fmt::Debug>(result: io::Result<T>) {
    let error = result.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::WouldBlock);
    assert_eq!(
        error.to_string(),
        "native session has a pending restore intent; explicit recovery is required"
    );
}

fn exercise(claim: Claim, pending: bool) {
    let root = tempdir().unwrap();
    let session = root.path().join("native/sessions/s");
    let workspace = root.path().join("workspace");
    fs::create_dir_all(&session).unwrap();
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join("note.txt"), BODY).unwrap();
    let seed = format!(
        "{}\n",
        serde_json::json!({
            "schema": SCHEMA, "seq": 0, "event_id": EVENT_ID,
            "kind": "meta", "ts": 1.0, "payload": {},
        })
    );
    let path = session.join("events.jsonl");
    fs::write(&path, seed.as_bytes()).unwrap();
    let mut journal = NativeJournal::open(&path).unwrap();
    journal.refresh().unwrap();
    assert_eq!(entries(&session), ["events.jsonl"]);
    assert_eq!(fs::read(&path).unwrap(), seed.as_bytes());

    let turn_path = session.join(TURN);
    fs::write(&turn_path, STAMP).unwrap();
    let _clear = arm(&session, claim, pending);
    match claim {
        Claim::Checkpoint => {
            let result = journal.checkpoint(&["note.txt".into()], Some(&workspace));
            if pending {
                assert_pending(result);
            } else {
                assert_eq!(result.unwrap(), 0);
                let inspected = journal.inspect_checkpoint(0).unwrap();
                assert!(inspected.restorable);
                assert_eq!(inspected.manifest["event_n"], 1);
                assert_eq!(inspected.manifest["boundary_event_id"], EVENT_ID);
                let ckpt = session.join("ckpt");
                assert_eq!(entries(&ckpt), ["c0"]);
                let blob = ckpt.join("c0").join(sha256_hex(BODY));
                assert_eq!(fs::read(blob).unwrap(), BODY);
            }
        }
        Claim::Turn => {
            let result = journal.try_acquire_turn_lease();
            if pending {
                assert_pending(result);
            } else {
                let lease = result.unwrap();
                assert_eq!(lease.path(), turn_path.as_path());
                expect_busy(&File::open(&turn_path).unwrap()).unwrap();
                drop(lease);
            }
            let key = native_lock_key(&turn_path).unwrap();
            let reserved = native_turn_leases().lock().unwrap().contains(&key);
            assert!(!reserved);
        }
    }

    let handoff = HANDOFF.with(|slot| slot.take().unwrap());
    assert!(
        handoff.owner.is_none(),
        "contender did not reach the file lock"
    );
    if pending {
        assert!(handoff.observed_owned_read, "no intent read under the lock");
        assert!(handoff.no_early_writes, "wrote before lock-time admission");
    }
    for &name in claim.locks() {
        FileExt::try_lock_exclusive(&File::open(session.join(name)).unwrap()).unwrap();
    }

    let stamp = fs::read(turn_path).unwrap();
    if !pending && matches!(claim, Claim::Turn) {
        let stamp: Value = serde_json::from_slice(&stamp).unwrap();
        assert!(stamp["pid"].is_number() && stamp["acquired_at"].is_number());
    } else {
        assert_eq!(stamp, STAMP);
    }

    NativeJournal::open(&path).unwrap().refresh().unwrap();
    let mut expected = vec![TURN, CHECKPOINT, JOURNAL, "events.jsonl"];
    if pending {
        expected.push(INTENT);
        assert_eq!(fs::read(session.join(INTENT)).unwrap(), MARKER);
    } else if matches!(claim, Claim::Checkpoint) {
        expected.push("ckpt");
    }
    expected.sort_unstable();
    assert_eq!(entries(&session), expected);
    assert_eq!(fs::read(&path).unwrap(), seed.as_bytes());
    assert_eq!(fs::read(workspace.join("note.txt")).unwrap(), BODY);
    for name in [CHECKPOINT, JOURNAL] {
        assert!(fs::read(session.join(name)).unwrap().is_empty());
    }
}

#[test]
fn w176_checkpoint_waiter_refuses_pending_intent() {
    exercise(Claim::Checkpoint, true);
}

#[test]
fn w176_turn_claim_refuses_pending_intent() {
    exercise(Claim::Turn, true);
}

#[test]
fn w176_checkpoint_waiter_admits_clear_state() {
    exercise(Claim::Checkpoint, false);
}

#[test]
fn w176_turn_claim_admits_clear_state() {
    exercise(Claim::Turn, false);
}

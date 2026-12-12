//! The flat session journal and the staged Rust-native session journal.
//!
//! These re-exports do not select a storage backend or translate its
//! [`std::io::Error`] values. Staged inspection and import APIs remain in
//! [`native_journal`], and journal redaction helpers remain in [`redaction`].

pub mod journal;
pub mod native_journal;
pub(crate) mod persisted_episode;
pub mod redaction;

pub use journal::{
    CheckpointInspection, CheckpointManifest, Journal, JournalEvent, RestoreRecovery,
    RestoreReport, TurnLease, UndoReport,
};
pub use native_journal::{NativeEvent, NativeJournal, NativeSessionSnapshot, NativeTurnLease};

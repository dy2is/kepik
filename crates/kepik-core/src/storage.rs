//! The flat session journal and the staged Rust-native session journal.
//!
//! These re-exports do not select a storage backend or translate its
//! [`std::io::Error`] values. Staged inspection and import APIs remain in
//! [`native_journal`], and journal redaction helpers remain in [`redaction`].

pub mod journal;
pub mod native_journal;
pub(crate) mod persisted_episode;
pub mod redaction;
pub(crate) mod scratch;

pub use journal::{
    CheckpointInspection, CheckpointManifest, Journal, JournalEvent, RestoreRecovery,
    RestoreReport, TurnLease, UndoReport,
};
pub use native_journal::{NativeEvent, NativeJournal, NativeSessionSnapshot, NativeTurnLease};

/// These tools can change journal state but never publish a workspace effect.
/// A provider-supplied argument or read-only flag cannot qualify another tool.
fn session_tool_row(fields: &serde_json::Map<String, serde_json::Value>) -> bool {
    let tool = fields.get("tool");
    let name = fields.get("name");
    if tool.is_some() && name.is_some() && tool != name {
        return false;
    }
    matches!(
        tool.or(name).and_then(serde_json::Value::as_str),
        Some("load_skill" | "update_plan")
    )
}

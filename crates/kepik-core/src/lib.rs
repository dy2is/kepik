// Every unsafe block in this crate carries a `// SAFETY:` invariant; an
// `unsafe fn` body must still mark each unsafe operation it performs.
#![deny(unsafe_op_in_unsafe_fn)]

pub mod cancellation;
pub mod caps;
pub mod context_budget;
pub mod diagnostics;
pub mod engine;
// F6a3 re-homed the declaration under `engine::` (engine.rs module block);
// this re-export keeps the F6a2 `crate::context_pipeline` paths compiling.
pub use crate::engine::context_pipeline;
// (F6a2's `#[path]` root declaration of context_pipeline is superseded: F6a3
// re-homed the declaration under `engine::`, which is why the re-export above
// is the only root-path compatibility shim still needed.)
pub mod memory;
pub mod model_catalog;
pub mod probe;
pub mod provider;
pub mod quality;
pub mod skills;
pub mod steering;
pub mod steering_ledger;
pub mod steering_validation;
pub mod storage;
// B4(b2): the subagent supervisor is re-homed under `engine::` so its child
// runner (`engine::subagents::exec`) can use the engine's private construction
// context. The crate-root alias keeps the historical `crate::subagents::...`
// paths working.
pub(crate) use engine::subagents;
#[cfg(test)]
#[path = "engine/tests_subagents.rs"]
mod tests_subagents;
pub mod tools;
pub mod version;

// Module re-exports: the canonical flat journal and the staged native storage
// substrate keep their historical crate-root module paths (`kepik_core::journal::*`,
// `kepik_core::native_journal::*`) while living under `storage/`; the engine-
// adjacent modules live under `engine/` with their root paths preserved too.
pub use engine::{
    budget, engine_error, engine_event, operator_override, recovery, resilience, scripted_provider,
};
pub use storage::{journal, native_journal};

#[cfg(test)]
mod trace_contract;

pub use budget::TurnBudget;
pub use caps::{
    calibration_median, CapabilityProfile, CapabilityStore, CapsOptions, StoreError, View,
};
pub use engine::{settle_lost_subagents, Engine, TurnCancellation};
pub use engine_event::{EngineEvent, TurnPhase};
pub use journal::{
    CheckpointInspection, CheckpointManifest, Journal, RestoreRecovery, RestoreReport, TurnLease,
    UndoReport,
};
pub use memory::MemoryStore;
pub use native_journal::{
    dry_run_legacy_import, dry_run_legacy_stage, import_legacy, inspect_legacy,
    inspect_legacy_root, inspect_native_restore_intent, inspect_native_retention, migrate_root,
    stage_legacy_root, stage_legacy_session, verify_native_root, verify_native_session,
    InspectReport, MigrationDryRun, MigrationManifest, NativeCheckpointInspection,
    NativeCheckpointManifest, NativeEvent, NativeJournal, NativeReceiptUndoPlan,
    NativeReceiptUndoStep, NativeRestorePlan, NativeRestoreRecovery, NativeRestoreReport,
    NativeRestoreState, NativeRestoreStep, NativeRestoreTarget, NativeRetentionCandidate,
    NativeRetentionInspection, NativeRootVerification, NativeSessionSnapshot,
    NativeSessionVerification, NativeTurnLease, NativeWorkspaceIdentity, RootMigrationManifest,
    StageDisposition, StagedRoot, StagedSession,
};
pub use probe::{
    echo_tool_schema, probe_once, probe_once_with_config, protocol_name, ProbeConfig, ProbeFailure,
    ProbeFailureClass, ProbeOutcome, ProbeTransport, PROBE_FIRST_CONTENT_STALL, PROBE_MARKER,
    PROBE_MARKER_PROMPT, PROBE_MAX_OUTPUT_TOKENS, PROBE_TOTAL_DEADLINE,
};
pub use provider::{ChatMessage, ProviderClient};
pub use recovery::{
    recover_events, recover_journal, recover_native_events, recover_native_journal,
    recover_session, RecoveryDisposition, RecoverySummary, RECOVERY_ACKNOWLEDGED_KIND,
};
pub use resilience::{RetryBudget, RetryClass};
pub use scripted_provider::{ScriptedProvider, ScriptedRequest};
pub use skills::{LoadedSkill, SkillCatalog, SkillEntry, SkillSource};
pub use steering::{
    ClaimGrant, SeamClaimRequest, SharedSteeringPort, SteeringClaimPort, SteeringDelivery,
    SteeringItem, SteeringQueue, MAX_STEERING_ITEMS,
};
pub use steering_ledger::{
    SteeringIssue, SteeringLedger, SteeringLedgerItem, SteeringState as SteeringLedgerState,
};
pub use tools::FsTool;
pub use tools::{
    builtin_descriptors, builtin_descriptors_with, mcp_descriptors, Access, ApprovalBroker,
    ApprovalDecision, ApprovalRequest, CapabilitySource, IntoMcpHub, McpConfigFile, McpHttpHub,
    McpHub, McpReadOnlySnapshot, McpServerConfig, McpToolInfo, NetworkMode, PathCapability,
    PathPurpose, Postcondition, ProcessHandleSnapshot, ProcessLogs, ProcessOutcome, ProcessRun,
    ProcessSupervisor, QuestionBroker, QuestionOption, QuestionOutcome, QuestionRequest,
    QuestionResolution, QuestionResolved, RuntimeToolHost, SandboxConfig, SandboxPlan,
    SandboxStatus, StdioMcpHub, SymlinkMode, ToolCallEnvelope, ToolDescriptor, ToolEffect,
    ToolGates, ToolResult, ToolStatus, ValidatedStdioServer, WindowsExecutionMode,
};
pub use version::{
    version_manifest, MANIFEST_BUILD_TARGET, MANIFEST_GIT_COMMIT, MANIFEST_GIT_COMMIT_SOURCE,
    MANIFEST_VERSION, VERSION_MANIFEST_JSON,
};

//! Sub-Agents vNext versioned wire and domain types.
//!
//! These types are strictly additive and open-world: every envelope preserves
//! unknown JSON fields in `extra` (`BTreeMap<String, Value>`) so newer daemons
//! can introduce fields without breaking older clients or perturbing
//! round-trip byte stability.
//!
//! Hard invariants from the Judge specification are enforced by construction
//! and deserialization:
//! - [`SwarmBudget`]: `max_depth <= MAX_SWARM_DEPTH` (2) and
//!   `max_children <= MAX_SWARM_CHILDREN` (4).
//! - [`TerritoryLease`]: path prefix normalization and overlap/conflict helpers
//!   for capability-enforced territorial boundaries.
//! - [`EvidenceRef`]: structured provenance anchors (`file`, `receipt`, `test`,
//!   `web`) with optional line range, SHA-256 digest, and journal event ref.
//! - Telemetry envelopes: [`SubagentSpawnEvent`], [`SubagentProgressEvent`],
//!   [`SubagentSteerEvent`], and [`SubagentReportEnvelope`].

use std::collections::BTreeMap;
use std::fmt;

use serde::de::Error as DeError;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Schema version for Sub-Agents vNext wire envelopes.
pub const SUBAGENT_VNEXT_SCHEMA_VERSION: u16 = 1;

/// Hard ceiling on recursive sub-agent nesting depth (Judge ban list rule 1).
pub const MAX_SWARM_DEPTH: u8 = 2;

/// Hard ceiling on concurrent children per parent (Judge delegation guard).
pub const MAX_SWARM_CHILDREN: u8 = 4;

/// Default step cap for a sub-agent child.
pub const DEFAULT_SWARM_STEP_CAP: u32 = 50;

/// Default token cap for a sub-agent child.
pub const DEFAULT_SWARM_TOKEN_CAP: u64 = 100_000;

/// Canonical wire event names for Sub-Agents vNext telemetry frames.
pub const EVENT_SUBAGENT_SPAWN: &str = "subagent_spawn";
pub const EVENT_SUBAGENT_PROGRESS: &str = "subagent_progress";
pub const EVENT_SUBAGENT_STEER: &str = "subagent_steer";
pub const EVENT_SUBAGENT_REPORT: &str = "subagent_report";

fn default_subagent_vnext_schema_version() -> u16 {
    SUBAGENT_VNEXT_SCHEMA_VERSION
}

/// Access mode granted by a [`TerritoryLease`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerritoryAccessMode {
    ReadOnly,
    ReadWrite,
}

impl TerritoryAccessMode {
    pub const fn is_writable(self) -> bool {
        matches!(self, Self::ReadWrite)
    }
}

/// Capability-enforced territorial lease binding a sub-agent to one or more
/// workspace-relative path prefixes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerritoryLease {
    #[serde(default = "default_subagent_vnext_schema_version")]
    pub schema_version: u16,
    pub subagent_id: String,
    /// Primary leased prefix (workspace-relative; `""` or `"."` denotes root).
    pub prefix: String,
    /// Optional additional leased paths/prefixes for multi-prefix leases.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    pub access_mode: TerritoryAccessMode,
    pub issued_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_seq: Option<u64>,
    #[serde(default)]
    pub revoked: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl TerritoryLease {
    pub fn new(
        subagent_id: impl Into<String>,
        prefix: impl Into<String>,
        access_mode: TerritoryAccessMode,
        issued_seq: u64,
    ) -> Self {
        Self {
            schema_version: SUBAGENT_VNEXT_SCHEMA_VERSION,
            subagent_id: subagent_id.into(),
            prefix: prefix.into(),
            paths: Vec::new(),
            access_mode,
            issued_seq,
            expires_at: None,
            expires_seq: None,
            revoked: false,
            extra: BTreeMap::new(),
        }
    }

    /// Returns true if the lease is active at the given optional monotonic time
    /// and journal sequence number.
    ///
    /// A non-finite `expires_at` (NaN or infinity) can never be compared
    /// meaningfully: every comparison with NaN is false, so `now >= expires_at`
    /// would otherwise always pass and a corrupted expiry would silently grant
    /// the lease forever. Such a deadline is treated as already elapsed — the
    /// lease fails closed instead of failing open. This holds even when the
    /// caller supplies no clock sample (`now == None`); a missing clock only
    /// excuses comparison against a *finite* deadline.
    pub fn is_active(&self, now: Option<f64>, current_seq: Option<u64>) -> bool {
        if self.revoked {
            return false;
        }
        if let Some(expires_at) = self.expires_at {
            if !expires_at.is_finite() {
                return false;
            }
            if now.is_some_and(|now| now >= expires_at) {
                return false;
            }
        }
        if let (Some(expires_seq), Some(seq)) = (self.expires_seq, current_seq) {
            if seq >= expires_seq {
                return false;
            }
        }
        true
    }

    /// Iterates over every leased prefix (`self.prefix` plus `self.paths`).
    pub fn all_prefixes(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.prefix.as_str()).chain(self.paths.iter().map(String::as_str))
    }

    /// Returns true if `path` falls within any leased prefix of this lease
    /// (ignoring revoked state — callers checking enforcement should also check
    /// [`Self::is_active`]).
    pub fn covers_path(&self, path: &str) -> bool {
        self.all_prefixes()
            .any(|prefix| normalized_prefix_covers(prefix, path))
    }

    /// Returns true if two non-revoked leases have overlapping path scopes,
    /// regardless of access mode.
    pub fn overlaps(&self, other: &TerritoryLease) -> bool {
        if self.revoked || other.revoked {
            return false;
        }
        for left in self.all_prefixes() {
            for right in other.all_prefixes() {
                if normalized_prefixes_overlap(left, right) {
                    return true;
                }
            }
        }
        false
    }

    /// Returns true if two active leases conflict under write-exclusivity rules:
    /// two overlapping leases conflict when at least one is `ReadWrite` and
    /// they belong to distinct sub-agents (or any pair if both write).
    /// Concurrent `ReadOnly` leases over the same prefix do not conflict.
    pub fn conflicts_with(&self, other: &TerritoryLease) -> bool {
        if self.subagent_id == other.subagent_id {
            return false;
        }
        if !self.access_mode.is_writable() && !other.access_mode.is_writable() {
            return false;
        }
        self.overlaps(other)
    }
}

/// Normalizes a workspace-relative path/prefix into slash-separated segments
/// for deterministic overlap checks.
///
/// Leading `./` and `/` as well as trailing `/` and redundant `.` segments are
/// stripped. Returns `None` if the path attempts parent traversal (`..`), so
/// traversal paths never accidentally match a valid prefix.
pub fn normalize_lease_prefix(raw: &str) -> Option<String> {
    let normalized = raw.replace('\\', "/");
    let mut parts = Vec::new();
    for segment in normalized.split('/') {
        match segment {
            "" | "." => continue,
            ".." => return None,
            other => parts.push(other),
        }
    }
    Some(parts.join("/"))
}

/// Returns true if `prefix` covers `path` (at a clean path-segment boundary).
pub fn normalized_prefix_covers(prefix: &str, path: &str) -> bool {
    let (Some(norm_prefix), Some(norm_path)) =
        (normalize_lease_prefix(prefix), normalize_lease_prefix(path))
    else {
        return false;
    };
    if norm_prefix.is_empty() {
        return true;
    }
    norm_path == norm_prefix
        || norm_path
            .strip_prefix(&norm_prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Returns true if two path prefixes overlap at a clean segment boundary.
pub fn normalized_prefixes_overlap(a: &str, b: &str) -> bool {
    let (Some(na), Some(nb)) = (normalize_lease_prefix(a), normalize_lease_prefix(b)) else {
        return false;
    };
    if na.is_empty() || nb.is_empty() {
        return true;
    }
    na == nb
        || na
            .strip_prefix(&nb)
            .is_some_and(|rest| rest.starts_with('/'))
        || nb
            .strip_prefix(&na)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Finds all pairs `(i, j)` with `i < j` of leases in `leases` that conflict
/// under [`TerritoryLease::conflicts_with`].
pub fn find_lease_conflicts(leases: &[TerritoryLease]) -> Vec<(usize, usize)> {
    let mut conflicts = Vec::new();
    for i in 0..leases.len() {
        for j in (i + 1)..leases.len() {
            if leases[i].conflicts_with(&leases[j]) {
                conflicts.push((i, j));
            }
        }
    }
    conflicts
}

/// Provenance category of an [`EvidenceRef`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    File,
    Receipt,
    Test,
    Web,
}

/// Inclusive 1-based line range inside a file or log artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct LineRange {
    pub start: u32,
    pub end: u32,
}

impl LineRange {
    pub fn new(start: u32, end: u32) -> Result<Self, &'static str> {
        if start == 0 || end < start {
            return Err("line range must be 1-based with start <= end");
        }
        Ok(Self { start, end })
    }
}

impl<'de> Deserialize<'de> for LineRange {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct RawLineRange {
            start: u32,
            end: u32,
        }
        let raw = RawLineRange::deserialize(deserializer)?;
        LineRange::new(raw.start, raw.end).map_err(D::Error::custom)
    }
}

/// Cryptographically anchored provenance reference carried in sub-agent
/// reports and finish events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceRef {
    pub kind: EvidenceKind,
    pub path_or_uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_range: Option<LineRange>,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_event_ref: Option<String>,
    #[serde(default)]
    pub verified: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Validation errors for [`SwarmBudget`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwarmBudgetError {
    DepthExceedsLimit { requested: u8, max: u8 },
    ChildrenExceedLimit { requested: u8, max: u8 },
    ZeroTokenCap,
    ZeroStepCap,
}

impl fmt::Display for SwarmBudgetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DepthExceedsLimit { requested, max } => write!(
                f,
                "swarm max_depth {requested} exceeds hard limit {max} (anti-recursion ban)"
            ),
            Self::ChildrenExceedLimit { requested, max } => write!(
                f,
                "swarm max_children {requested} exceeds hard limit {max} (delegation guard)"
            ),
            Self::ZeroTokenCap => write!(f, "swarm token_cap must be greater than zero"),
            Self::ZeroStepCap => write!(f, "swarm step_cap must be greater than zero"),
        }
    }
}

impl std::error::Error for SwarmBudgetError {}

/// Resource and topology budget enforced on every sub-agent spawn.
///
/// The Judge's hard anti-recursion and delegation-guard ceilings
/// (`max_depth <= 2`, `max_children <= 4`) are enforced both on construction
/// via [`SwarmBudget::new`] and on JSON deserialization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SwarmBudget {
    max_depth: u8,
    max_children: u8,
    token_cap: u64,
    step_cap: u32,
}

impl Default for SwarmBudget {
    fn default() -> Self {
        Self {
            max_depth: MAX_SWARM_DEPTH,
            max_children: MAX_SWARM_CHILDREN,
            token_cap: DEFAULT_SWARM_TOKEN_CAP,
            step_cap: DEFAULT_SWARM_STEP_CAP,
        }
    }
}

impl SwarmBudget {
    /// Constructs a validated `SwarmBudget`, rejecting any depth > 2,
    /// children > 4, or zero token/step cap.
    pub fn new(
        max_depth: u8,
        max_children: u8,
        token_cap: u64,
        step_cap: u32,
    ) -> Result<Self, SwarmBudgetError> {
        let budget = Self {
            max_depth,
            max_children,
            token_cap,
            step_cap,
        };
        budget.validate()?;
        Ok(budget)
    }

    pub const fn max_depth(&self) -> u8 {
        self.max_depth
    }

    pub const fn max_children(&self) -> u8 {
        self.max_children
    }

    pub const fn token_cap(&self) -> u64 {
        self.token_cap
    }

    pub const fn step_cap(&self) -> u32 {
        self.step_cap
    }

    pub fn validate(&self) -> Result<(), SwarmBudgetError> {
        if self.max_depth > MAX_SWARM_DEPTH {
            return Err(SwarmBudgetError::DepthExceedsLimit {
                requested: self.max_depth,
                max: MAX_SWARM_DEPTH,
            });
        }
        if self.max_children > MAX_SWARM_CHILDREN {
            return Err(SwarmBudgetError::ChildrenExceedLimit {
                requested: self.max_children,
                max: MAX_SWARM_CHILDREN,
            });
        }
        if self.token_cap == 0 {
            return Err(SwarmBudgetError::ZeroTokenCap);
        }
        if self.step_cap == 0 {
            return Err(SwarmBudgetError::ZeroStepCap);
        }
        Ok(())
    }
}

impl<'de> Deserialize<'de> for SwarmBudget {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct RawSwarmBudget {
            max_depth: u8,
            max_children: u8,
            token_cap: u64,
            step_cap: u32,
        }
        let raw = RawSwarmBudget::deserialize(deserializer)?;
        SwarmBudget::new(raw.max_depth, raw.max_children, raw.token_cap, raw.step_cap)
            .map_err(D::Error::custom)
    }
}

/// Steering seam at which a live steer command is claimed and injected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SteeringSeam {
    /// Before a provider request is dispatched.
    SeamA,
    /// After a completed assistant message / tool batch.
    SeamC,
}

/// Steering action routed through the daemon bus to a running sub-agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentSteerAction {
    Queue,
    QueueEdit,
    QueueCancel,
    Interrupt,
}

/// Telemetry event emitted when a sub-agent child is spawned.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubagentSpawnEvent {
    #[serde(default = "default_subagent_vnext_schema_version")]
    pub schema_version: u16,
    pub session_id: String,
    pub handle: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_handle: Option<String>,
    pub task: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objective: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliverable: Option<String>,
    pub model: String,
    pub depth: u8,
    pub lease: TerritoryLease,
    pub budget: SwarmBudget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl SubagentSpawnEvent {
    /// Validates the event's depth against both the hard ceiling and its own
    /// budget.
    pub fn validate(&self) -> Result<(), SwarmBudgetError> {
        self.budget.validate()?;
        if self.depth > self.budget.max_depth() {
            return Err(SwarmBudgetError::DepthExceedsLimit {
                requested: self.depth,
                max: self.budget.max_depth(),
            });
        }
        Ok(())
    }
}

/// Telemetry event emitted as a running sub-agent advances steps or tool calls.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubagentProgressEvent {
    #[serde(default = "default_subagent_vnext_schema_version")]
    pub schema_version: u16,
    pub session_id: String,
    pub handle: String,
    pub step_n: u32,
    pub tokens_used: u64,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blackboard_hits: Option<u64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Telemetry event emitted when a live steering command targets a sub-agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubagentSteerEvent {
    #[serde(default = "default_subagent_vnext_schema_version")]
    pub schema_version: u16,
    pub session_id: String,
    pub handle: String,
    pub steering_id: String,
    pub action: SubagentSteerAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seam: Option<SteeringSeam>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_seq: Option<u64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Confidence level reported in a [`SubagentReportEnvelope`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportConfidence {
    Low,
    Medium,
    High,
}

/// Structured sections of a sub-agent's h128/vNext mission report
/// (`## Answer`, `## Evidence`, `## Artifacts`, `## Confidence`,
/// `## Open questions`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentReportSections {
    pub answer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<String>,
    pub confidence: ReportConfidence,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence_note: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_questions: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Structured, evidence-carrying mission report envelope emitted when a
/// sub-agent completes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubagentReportEnvelope {
    #[serde(default = "default_subagent_vnext_schema_version")]
    pub schema_version: u16,
    pub session_id: String,
    pub handle: String,
    pub sections: SubagentReportSections,
    #[serde(default)]
    pub evidence_refs: Vec<EvidenceRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_path: Option<String>,
    #[serde(default)]
    pub verified_count: u32,
    #[serde(default)]
    pub unverified_count: u32,
    pub report_ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl SubagentReportEnvelope {
    /// Counts `(verified, unverified)` references directly from `evidence_refs`.
    pub fn evidence_tally(&self) -> (u32, u32) {
        let mut verified = 0u32;
        let mut unverified = 0u32;
        for reference in &self.evidence_refs {
            if reference.verified {
                verified = verified.saturating_add(1);
            } else {
                unverified = unverified.saturating_add(1);
            }
        }
        (verified, unverified)
    }

    /// Returns true if all attached evidence refs are verified and the
    /// envelope has no unverified evidence claims.
    pub fn all_evidence_verified(&self) -> bool {
        let (_, unverified) = self.evidence_tally();
        unverified == 0 && self.unverified_count == 0
    }
}

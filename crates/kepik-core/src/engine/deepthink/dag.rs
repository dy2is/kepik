//! Cryptographic Epistemic Dependency DAG (CED-DAG) for DeepThink vNext.
//!
//! Tracks premises, hypotheses, evidence receipts (`[E:sha256:...#line]`), and
//! derived epistemic claims as a deterministic Merkle DAG. Directed dependency
//! edges flow from supporting premises/evidence to derived claims; cycle
//! detection rejects cyclic reasoning graphs and enforces a bounded fan-in cap
//! (`MAX_DIRECT_PARENTS`). Falsifying or invalidating an upstream premise
//! deterministically cascades `STALE` / `INVALIDATED` tombstones to all
//! transitive descendants without erasing history. Supports epistemic half-life
//! decay on verified lemmas when source files change or age without
//! re-verification.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use thiserror::Error;

/// Maximum number of direct parent dependencies a single derived node may declare.
pub const MAX_DIRECT_PARENTS: usize = 5;

/// Epistemic node status in the CED-DAG.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EpistemicNodeStatus {
    Assumed,
    Verified,
    Stale,
    Refuted,
    Invalidated,
}

impl EpistemicNodeStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Assumed => "assumed",
            Self::Verified => "verified",
            Self::Stale => "stale",
            Self::Refuted => "refuted",
            Self::Invalidated => "invalidated",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "assumed" => Some(Self::Assumed),
            "verified" => Some(Self::Verified),
            "stale" => Some(Self::Stale),
            "refuted" => Some(Self::Refuted),
            "invalidated" => Some(Self::Invalidated),
            _ => None,
        }
    }
}

/// Category of epistemic node in the CED-DAG.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EpistemicNodeType {
    Premise,
    Hypothesis,
    EvidenceReceipt,
    DerivedClaim,
}

impl EpistemicNodeType {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "premise" => Some(Self::Premise),
            "hypothesis" => Some(Self::Hypothesis),
            "evidence_receipt" | "evidence" | "receipt" => Some(Self::EvidenceReceipt),
            "derived_claim" | "derived" | "lemma" | "claim" => Some(Self::DerivedClaim),
            _ => None,
        }
    }
}

/// Parsed `[E:sha256:<hex>#<line>]` or `[E:sha256:<hex>]` evidence receipt tag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceReceiptRef {
    pub sha256: String,
    pub line: Option<u32>,
}

/// Parse a canonical `[E:sha256:<hex>]` or `[E:sha256:<hex>#<line>]` provenance receipt.
pub fn parse_evidence_receipt(tag: &str) -> Option<EvidenceReceiptRef> {
    let inner = tag.trim().strip_prefix("[E:sha256:")?.strip_suffix(']')?;
    let (digest, line) = match inner.split_once('#') {
        Some((hex, line_str)) => {
            let parsed_line: u32 = line_str.parse().ok()?;
            if parsed_line == 0 {
                return None;
            }
            (hex, Some(parsed_line))
        }
        None => (inner, None),
    };
    if digest.len() < 8 || digest.len() > 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(EvidenceReceiptRef {
        sha256: digest.to_ascii_lowercase(),
        line,
    })
}

/// Format a canonical `[E:sha256:<hex>]` or `[E:sha256:<hex>#<line>]` receipt tag.
pub fn format_evidence_receipt(sha256: &str, line: Option<u32>) -> String {
    let hex = sha256.trim().to_ascii_lowercase();
    match line {
        Some(n) => format!("[E:sha256:{hex}#{n}]"),
        None => format!("[E:sha256:{hex}]"),
    }
}

/// Compute a deterministic SHA-256 hex digest over arbitrary UTF-8 content.
pub fn content_sha256(content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    let bytes = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// A single node in the Cryptographic Epistemic Dependency DAG.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EpistemicNode {
    pub node_id: String,
    pub node_type: EpistemicNodeType,
    pub status: EpistemicNodeStatus,
    pub content: String,
    /// Content digest or SHA-256 evidence receipt (`[E:sha256:...#line]`).
    pub content_digest: String,
    /// Merkle basis digest binding `content_digest` + sorted parent basis digests.
    pub basis_digest: String,
    /// Optional source file path tracked for file-change staleness invalidation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    /// Optional content digest of `source_path` at verification time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_digest: Option<String>,
    /// Direct supporting parent node IDs (premise/evidence -> this node).
    pub dependencies: BTreeSet<String>,
    /// Direct child node IDs depending on this node.
    pub dependents: BTreeSet<String>,
    pub created_at_ev: u64,
    pub last_verified_at_ts: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epistemic_half_life_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalidation_reason: Option<String>,
}

/// Specification for inserting a node into [`EpistemicDag`].
#[derive(Debug, Clone)]
pub struct NewEpistemicNode {
    pub node_id: String,
    pub node_type: EpistemicNodeType,
    pub status: EpistemicNodeStatus,
    pub content: String,
    pub content_digest: String,
    pub dependencies: BTreeSet<String>,
    pub created_at_ev: u64,
    pub last_verified_at_ts: f64,
    pub epistemic_half_life_s: Option<f64>,
    pub source_path: Option<String>,
    pub source_digest: Option<String>,
}

/// One tombstone record emitted when an upstream falsification/decay cascades.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CascadeTombstone {
    pub node_id: String,
    pub previous_status: EpistemicNodeStatus,
    pub new_status: EpistemicNodeStatus,
    pub root_cause: String,
    pub reason: String,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DagError {
    #[error("node id must be non-empty")]
    EmptyNodeId,
    #[error("node '{0}' already exists in CED-DAG")]
    NodeAlreadyExists(String),
    #[error("node '{0}' not found in CED-DAG")]
    NodeNotFound(String),
    #[error("audited claim does not match CED-DAG node '{0}'")]
    ClaimMismatch(String),
    #[error("dependency cycle detected introducing edge {parent} -> {child}")]
    CycleDetected { parent: String, child: String },
    #[error("node '{node_id}' declares {count} direct parents, exceeding cap {max}")]
    FanInExceeded {
        node_id: String,
        count: usize,
        max: usize,
    },
    #[error("invalid evidence receipt format '{0}'")]
    InvalidEvidenceReceipt(String),
    #[error("parent node '{0}' is invalid or refuted; cannot depend on it")]
    InvalidDependency(String),
    #[error("invalid cascade target status '{0}'")]
    InvalidCascadeStatus(String),
}

/// Cryptographic Epistemic Dependency DAG.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct EpistemicDag {
    nodes: BTreeMap<String, EpistemicNode>,
    tombstones: Vec<CascadeTombstone>,
}

impl EpistemicDag {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn get(&self, node_id: &str) -> Option<&EpistemicNode> {
        self.nodes.get(node_id)
    }

    pub fn nodes(&self) -> &BTreeMap<String, EpistemicNode> {
        &self.nodes
    }

    /// Chronological tombstone history preserved across cascades (history is never erased).
    pub fn tombstones(&self) -> &[CascadeTombstone] {
        &self.tombstones
    }

    /// Add a new node to the DAG, validating dependencies, fan-in cap, receipt
    /// format, Merkle basis digest, and cycle absence.
    pub fn insert_node(&mut self, spec: NewEpistemicNode) -> Result<&EpistemicNode, DagError> {
        let node_id = spec.node_id.trim().to_owned();
        if node_id.is_empty() {
            return Err(DagError::EmptyNodeId);
        }
        if self.nodes.contains_key(&node_id) {
            return Err(DagError::NodeAlreadyExists(node_id));
        }
        if spec.dependencies.len() > MAX_DIRECT_PARENTS {
            return Err(DagError::FanInExceeded {
                node_id,
                count: spec.dependencies.len(),
                max: MAX_DIRECT_PARENTS,
            });
        }
        if spec.dependencies.contains(&node_id) {
            return Err(DagError::CycleDetected {
                parent: node_id.clone(),
                child: node_id,
            });
        }

        if spec.node_type == EpistemicNodeType::EvidenceReceipt
            && spec.content_digest.starts_with("[E:")
            && parse_evidence_receipt(&spec.content_digest).is_none()
        {
            return Err(DagError::InvalidEvidenceReceipt(spec.content_digest));
        }

        // Verify all declared dependencies exist and are not already refuted/invalidated.
        let mut parent_basis_digests = Vec::with_capacity(spec.dependencies.len());
        for dep in &spec.dependencies {
            let parent = self
                .nodes
                .get(dep)
                .ok_or_else(|| DagError::NodeNotFound(dep.clone()))?;
            if matches!(
                parent.status,
                EpistemicNodeStatus::Invalidated | EpistemicNodeStatus::Refuted
            ) {
                return Err(DagError::InvalidDependency(dep.clone()));
            }
            parent_basis_digests.push((dep.as_str(), parent.basis_digest.as_str()));
        }

        // Orphan derived claims (no supporting parents) fail-closed to `Assumed`.
        let effective_status =
            if spec.node_type == EpistemicNodeType::DerivedClaim && spec.dependencies.is_empty() {
                EpistemicNodeStatus::Assumed
            } else {
                spec.status
            };

        let content_digest = if spec.content_digest.trim().is_empty() {
            content_sha256(&spec.content)
        } else {
            spec.content_digest.trim().to_owned()
        };
        let basis_digest = compute_basis_digest(&content_digest, &parent_basis_digests);

        // Commit reverse edges on parents.
        for dep in &spec.dependencies {
            if let Some(parent) = self.nodes.get_mut(dep) {
                parent.dependents.insert(node_id.clone());
            }
        }

        let node = EpistemicNode {
            node_id: node_id.clone(),
            node_type: spec.node_type,
            status: effective_status,
            content: spec.content,
            content_digest,
            basis_digest,
            source_path: spec.source_path,
            source_digest: spec.source_digest,
            dependencies: spec.dependencies,
            dependents: BTreeSet::new(),
            created_at_ev: spec.created_at_ev,
            last_verified_at_ts: spec.last_verified_at_ts,
            epistemic_half_life_s: spec.epistemic_half_life_s,
            invalidation_reason: None,
        };
        self.nodes.insert(node_id.clone(), node);
        Ok(self
            .nodes
            .get(&node_id)
            .expect("node was just inserted into CED-DAG"))
    }

    /// Add a directed dependency edge `parent -> child` between two existing nodes,
    /// rejecting missing endpoints, fan-in overflows, refuted/invalidated parents,
    /// and any edge that would introduce a cycle.
    pub fn add_dependency(&mut self, parent_id: &str, child_id: &str) -> Result<(), DagError> {
        if !self.nodes.contains_key(parent_id) {
            return Err(DagError::NodeNotFound(parent_id.to_owned()));
        }
        if !self.nodes.contains_key(child_id) {
            return Err(DagError::NodeNotFound(child_id.to_owned()));
        }
        if parent_id == child_id {
            return Err(DagError::CycleDetected {
                parent: parent_id.to_owned(),
                child: child_id.to_owned(),
            });
        }
        let parent_status = self.nodes[parent_id].status;
        if matches!(
            parent_status,
            EpistemicNodeStatus::Invalidated | EpistemicNodeStatus::Refuted
        ) {
            return Err(DagError::InvalidDependency(parent_id.to_owned()));
        }
        if self.nodes[child_id].dependencies.contains(parent_id) {
            return Ok(());
        }
        if self.nodes[child_id].dependencies.len() >= MAX_DIRECT_PARENTS {
            return Err(DagError::FanInExceeded {
                node_id: child_id.to_owned(),
                count: self.nodes[child_id].dependencies.len() + 1,
                max: MAX_DIRECT_PARENTS,
            });
        }

        // Cycle check: adding `parent -> child` creates a cycle iff `parent` is
        // already reachable from `child` following `dependents` edges.
        if self.is_reachable_via_dependents(child_id, parent_id) {
            return Err(DagError::CycleDetected {
                parent: parent_id.to_owned(),
                child: child_id.to_owned(),
            });
        }

        self.nodes
            .get_mut(parent_id)
            .expect("parent verified present")
            .dependents
            .insert(child_id.to_owned());
        self.nodes
            .get_mut(child_id)
            .expect("child verified present")
            .dependencies
            .insert(parent_id.to_owned());
        self.recompute_basis_subtree(child_id);
        Ok(())
    }

    /// Falsify or invalidate an upstream node, deterministically cascading
    /// `STALE` tombstones to all transitive descendants without erasing history.
    ///
    /// The root node transitions to `root_status` (`Refuted`, `Invalidated`, or
    /// `Stale`). Every transitive descendant transitions to `Stale` (unless it
    /// was already `Refuted`) and a [`CascadeTombstone`] is appended for each
    /// affected node in deterministic BFS order.
    pub fn invalidate_node(
        &mut self,
        node_id: &str,
        root_status: EpistemicNodeStatus,
        reason: impl Into<String>,
    ) -> Result<Vec<String>, DagError> {
        if !self.nodes.contains_key(node_id) {
            return Err(DagError::NodeNotFound(node_id.to_owned()));
        }
        if !matches!(
            root_status,
            EpistemicNodeStatus::Refuted
                | EpistemicNodeStatus::Invalidated
                | EpistemicNodeStatus::Stale
        ) {
            return Err(DagError::InvalidCascadeStatus(
                root_status.as_str().to_owned(),
            ));
        }

        let reason = reason.into();
        let mut affected = Vec::new();
        let mut queue = VecDeque::new();
        let mut visited = BTreeSet::new();

        {
            let root = self
                .nodes
                .get_mut(node_id)
                .expect("root node existence verified");
            let prev = root.status;
            root.status = root_status;
            root.invalidation_reason = Some(reason.clone());
            self.tombstones.push(CascadeTombstone {
                node_id: node_id.to_owned(),
                previous_status: prev,
                new_status: root_status,
                root_cause: node_id.to_owned(),
                reason: reason.clone(),
            });
            affected.push(node_id.to_owned());
            visited.insert(node_id.to_owned());
            for child in &root.dependents {
                queue.push_back(child.clone());
            }
        }

        while let Some(current_id) = queue.pop_front() {
            if !visited.insert(current_id.clone()) {
                continue;
            }
            if let Some(node) = self.nodes.get_mut(&current_id) {
                let prev = node.status;
                // Preserve an explicit `Refuted` verdict on a descendant while
                // still cascading `Stale` to all other descendants.
                let next_status = if prev == EpistemicNodeStatus::Refuted {
                    EpistemicNodeStatus::Refuted
                } else {
                    EpistemicNodeStatus::Stale
                };
                node.status = next_status;
                let cascade_reason =
                    format!("upstream {node_id} {}: {reason}", root_status.as_str());
                node.invalidation_reason = Some(cascade_reason.clone());
                self.tombstones.push(CascadeTombstone {
                    node_id: current_id.clone(),
                    previous_status: prev,
                    new_status: next_status,
                    root_cause: node_id.to_owned(),
                    reason: cascade_reason,
                });
                affected.push(current_id.clone());
                for next_child in &node.dependents {
                    queue.push_back(next_child.clone());
                }
            }
        }

        Ok(affected)
    }

    /// Apply epistemic half-life decay at wall-clock timestamp `now`.
    ///
    /// Any `Verified` node whose age (`now - last_verified_at_ts`) is at least
    /// its `epistemic_half_life_s` is transitioned to `Stale`, and its
    /// transitive dependents also cascade to `Stale`.
    pub fn apply_half_life_decay(&mut self, now: f64) -> Vec<String> {
        let expired: Vec<String> = self
            .nodes
            .iter()
            .filter_map(|(id, node)| {
                let half_life = node.epistemic_half_life_s?;
                if half_life > 0.0
                    && node.status == EpistemicNodeStatus::Verified
                    && (now - node.last_verified_at_ts) >= half_life
                {
                    Some(id.clone())
                } else {
                    None
                }
            })
            .collect();

        let mut affected = Vec::new();
        let mut seen = BTreeSet::new();
        for id in expired {
            if let Ok(cascaded) = self.invalidate_node(
                &id,
                EpistemicNodeStatus::Stale,
                format!("epistemic half-life expired at ts={now}"),
            ) {
                for node_id in cascaded {
                    if seen.insert(node_id.clone()) {
                        affected.push(node_id);
                    }
                }
            }
        }
        affected
    }

    /// Decay nodes bound to `source_path` whenever the file's digest changes
    /// from the digest recorded at verification time, cascading `Stale` to all
    /// transitive descendants.
    pub fn notify_source_changed(&mut self, source_path: &str, new_digest: &str) -> Vec<String> {
        let changed: Vec<String> = self
            .nodes
            .iter()
            .filter_map(|(id, node)| {
                if node.source_path.as_deref() != Some(source_path) {
                    return None;
                }
                let matches_existing = node
                    .source_digest
                    .as_deref()
                    .is_some_and(|existing| existing == new_digest);
                if !matches_existing
                    && matches!(
                        node.status,
                        EpistemicNodeStatus::Verified | EpistemicNodeStatus::Assumed
                    )
                {
                    Some(id.clone())
                } else {
                    None
                }
            })
            .collect();

        let mut affected = Vec::new();
        let mut seen = BTreeSet::new();
        for id in changed {
            if let Ok(cascaded) = self.invalidate_node(
                &id,
                EpistemicNodeStatus::Stale,
                format!("source changed: {source_path} -> {new_digest}"),
            ) {
                for node_id in cascaded {
                    if seen.insert(node_id.clone()) {
                        affected.push(node_id);
                    }
                }
            }
        }
        affected
    }

    /// Re-verify a previously stale/assumed node at timestamp `ts`, updating its
    /// optional `source_digest`. Does not resurrect `Refuted` nodes.
    pub fn reverify_node(
        &mut self,
        node_id: &str,
        ts: f64,
        new_source_digest: Option<String>,
    ) -> Result<(), DagError> {
        let node = self
            .nodes
            .get_mut(node_id)
            .ok_or_else(|| DagError::NodeNotFound(node_id.to_owned()))?;
        if node.status == EpistemicNodeStatus::Refuted {
            return Err(DagError::InvalidDependency(node_id.to_owned()));
        }
        node.status = EpistemicNodeStatus::Verified;
        node.last_verified_at_ts = ts;
        node.invalidation_reason = None;
        if let Some(digest) = new_source_digest {
            node.source_digest = Some(digest);
        }
        Ok(())
    }

    /// Compute the effective confidence score in `[0.0, 1.0]` for a node under
    /// exponential half-life decay: `base_confidence * 0.5^(age / half_life)`.
    /// Refuted/invalidated nodes return `0.0`.
    pub fn effective_confidence(
        &self,
        node_id: &str,
        base_confidence: f64,
        now: f64,
    ) -> Option<f64> {
        let node = self.nodes.get(node_id)?;
        let clamped_base = base_confidence.clamp(0.0, 1.0);
        if matches!(
            node.status,
            EpistemicNodeStatus::Refuted | EpistemicNodeStatus::Invalidated
        ) {
            return Some(0.0);
        }
        let Some(half_life) = node.epistemic_half_life_s else {
            return Some(clamped_base);
        };
        if half_life <= 0.0 {
            return Some(clamped_base);
        }
        let age = (now - node.last_verified_at_ts).max(0.0);
        Some(clamped_base * (0.5_f64).powf(age / half_life))
    }

    /// Return all node IDs currently marked `Stale`, `Invalidated`, or `Refuted`
    /// in deterministic lexicographical order.
    pub fn invalidated_frontier(&self) -> Vec<String> {
        self.nodes
            .iter()
            .filter_map(|(id, node)| {
                if matches!(
                    node.status,
                    EpistemicNodeStatus::Stale
                        | EpistemicNodeStatus::Invalidated
                        | EpistemicNodeStatus::Refuted
                ) {
                    Some(id.clone())
                } else {
                    None
                }
            })
            .collect()
    }

    /// Deterministic topological order of all nodes (premises before dependents).
    pub fn topological_order(&self) -> Result<Vec<String>, DagError> {
        let mut in_degree: BTreeMap<String, usize> = BTreeMap::new();
        for (id, node) in &self.nodes {
            in_degree.insert(id.clone(), node.dependencies.len());
        }
        let mut ready: BTreeSet<String> = in_degree
            .iter()
            .filter(|&(_, &deg)| deg == 0)
            .map(|(id, _)| id.clone())
            .collect();
        let mut order = Vec::with_capacity(self.nodes.len());

        while let Some(id) = ready.pop_first() {
            order.push(id.clone());
            if let Some(node) = self.nodes.get(&id) {
                for child in &node.dependents {
                    if let Some(deg) = in_degree.get_mut(child) {
                        *deg = deg.saturating_sub(1);
                        if *deg == 0 {
                            ready.insert(child.clone());
                        }
                    }
                }
            }
        }

        if order.len() != self.nodes.len() {
            let remaining = self
                .nodes
                .keys()
                .find(|id| !order.contains(id))
                .cloned()
                .unwrap_or_default();
            return Err(DagError::CycleDetected {
                parent: remaining.clone(),
                child: remaining,
            });
        }
        Ok(order)
    }

    fn is_reachable_via_dependents(&self, start: &str, target: &str) -> bool {
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::new();
        queue.push_back(start.to_owned());
        visited.insert(start.to_owned());

        while let Some(curr) = queue.pop_front() {
            if curr == target {
                return true;
            }
            if let Some(node) = self.nodes.get(&curr) {
                for child in &node.dependents {
                    if visited.insert(child.clone()) {
                        queue.push_back(child.clone());
                    }
                }
            }
        }
        false
    }

    fn recompute_basis_subtree(&mut self, start_id: &str) {
        let mut queue = VecDeque::new();
        let mut visited = BTreeSet::new();
        queue.push_back(start_id.to_owned());
        visited.insert(start_id.to_owned());

        while let Some(curr_id) = queue.pop_front() {
            let (content_digest, dep_ids, child_ids) = match self.nodes.get(&curr_id) {
                Some(node) => (
                    node.content_digest.clone(),
                    node.dependencies.iter().cloned().collect::<Vec<_>>(),
                    node.dependents.iter().cloned().collect::<Vec<_>>(),
                ),
                None => continue,
            };
            let parent_digests: Vec<(String, String)> = dep_ids
                .iter()
                .filter_map(|dep| {
                    self.nodes
                        .get(dep)
                        .map(|p| (dep.clone(), p.basis_digest.clone()))
                })
                .collect();
            let borrowed: Vec<(&str, &str)> = parent_digests
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let new_basis = compute_basis_digest(&content_digest, &borrowed);
            if let Some(node) = self.nodes.get_mut(&curr_id) {
                node.basis_digest = new_basis;
            }
            for child in child_ids {
                if visited.insert(child.clone()) {
                    queue.push_back(child);
                }
            }
        }
    }
}

fn compute_basis_digest(content_digest: &str, sorted_parents: &[(&str, &str)]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"ced-dag/v1\n");
    hasher.update(content_digest.as_bytes());
    hasher.update(b"\n");
    for (parent_id, parent_basis) in sorted_parents {
        hasher.update(parent_id.as_bytes());
        hasher.update(b"=");
        hasher.update(parent_basis.as_bytes());
        hasher.update(b"\n");
    }
    let bytes = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evidence_receipt_parser_validates_canonical_tags() {
        let parsed = parse_evidence_receipt("[E:sha256:0123456789abcdef#42]").unwrap();
        assert_eq!(parsed.sha256, "0123456789abcdef");
        assert_eq!(parsed.line, Some(42));
        assert_eq!(
            format_evidence_receipt(&parsed.sha256, parsed.line),
            "[E:sha256:0123456789abcdef#42]"
        );

        let no_line = parse_evidence_receipt("[E:sha256:ABCDEF0123456789]").unwrap();
        assert_eq!(no_line.sha256, "abcdef0123456789");
        assert_eq!(no_line.line, None);

        assert!(parse_evidence_receipt("[E:sha256:deadbeef#0]").is_none());
        assert!(parse_evidence_receipt("[E:sha256:short]").is_none());
        assert!(parse_evidence_receipt("[E:sha256:zzzzzzzz]").is_none());
        assert!(parse_evidence_receipt("not-a-receipt").is_none());
    }

    #[test]
    fn orphan_derived_claim_defaults_to_assumed() {
        let mut dag = EpistemicDag::new();
        let node = dag
            .insert_node(NewEpistemicNode {
                node_id: "c1".to_owned(),
                node_type: EpistemicNodeType::DerivedClaim,
                status: EpistemicNodeStatus::Verified,
                content: "unbacked conclusion".to_owned(),
                content_digest: String::new(),
                dependencies: BTreeSet::new(),
                created_at_ev: 1,
                last_verified_at_ts: 10.0,
                epistemic_half_life_s: None,
                source_path: None,
                source_digest: None,
            })
            .unwrap();
        assert_eq!(node.status, EpistemicNodeStatus::Assumed);
        assert_eq!(node.content_digest.len(), 64);
    }
}

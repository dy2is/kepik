//! Computer-use boundary: explicit support/refusal descriptor, approval policy,
//! provenance records and a platform backend trait that refuses platforms it
//! cannot qualify.
//!
//! This lane implements **no real input injection and no real screen capture**.
//! The only product backend is [`RefusingBackend`], the descriptor is always
//! advertised unavailable, and no constructor enables injection. The trait
//! exists so a later, security-qualified lane can implement a backend behind
//! the same approval and provenance rules; until then a session refuses every
//! action.
//!
//! Boundaries this module holds:
//!
//! - A tool descriptor in the canonical registry shape that is explicitly
//!   unavailable, declares the `Interaction` effect, and requires approval.
//! - An approval grant bound to a fingerprint of the exact action (or capture
//!   request): an approval for one action cannot authorize another.
//! - Provenance records: screenshot records carry size, dimensions, digest and
//!   an untrusted marker; input records carry the action fingerprint and the
//!   approval reference.
//! - A platform backend trait whose support probe must answer explicitly; an
//!   unsupported platform is refused with a reason rather than attempted.

use super::registry::{ToolDescriptor, ToolEffect};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::env;
use thiserror::Error;

pub const COMPUTER_USE_TOOL: &str = "computer";
pub const M6_GATE_REASON: &str = "M6 tool security gate is not complete";
pub const MAX_POINTER_COORDINATE: i64 = 32_767;
pub const MAX_TEXT_BYTES: usize = 4_096;
pub const MAX_KEY_BYTES: usize = 64;
pub const MAX_SCREENSHOT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_ACTIONS_PER_SESSION: usize = 64;

/// Whether this lane exposes real input injection. It does not, and no
/// constructor below can change that; the field that controls the decision is
/// private and always false.
const INPUT_INJECTION_AVAILABLE: bool = false;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputerPlatform {
    LinuxX11,
    LinuxWayland,
    MacOs,
    Windows,
    /// Headless, unknown or otherwise unqualified desktop environment.
    Other,
}

impl ComputerPlatform {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LinuxX11 => "linux_x11",
            Self::LinuxWayland => "linux_wayland",
            Self::MacOs => "macos",
            Self::Windows => "windows",
            Self::Other => "other",
        }
    }

    /// Environment-based probe. It names the session type only; it grants no
    /// capability and implies no backend support.
    pub fn detect() -> Self {
        if env::var_os("WAYLAND_DISPLAY").is_some() {
            return Self::LinuxWayland;
        }
        if env::var_os("DISPLAY").is_some() {
            return Self::LinuxX11;
        }
        Self::Other
    }
}

/// Explicit support answer from a backend. There is no implicit "supported".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ComputerSupport {
    Supported { backend: String },
    Unsupported { reason: String },
}

impl ComputerSupport {
    pub fn is_supported(&self) -> bool {
        matches!(self, Self::Supported { .. })
    }

    pub fn refusal_reason(&self) -> Option<&str> {
        match self {
            Self::Supported { .. } => None,
            Self::Unsupported { reason } => Some(reason),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ComputerRefusal {
    #[error("computer-use is unavailable: {0}")]
    Unavailable(String),
    #[error("computer-use backend for platform {platform} is not supported: {reason}")]
    UnsupportedPlatform { platform: String, reason: String },
    #[error("computer-use input injection is not implemented in this lane")]
    InputInjectionUnavailable,
    #[error("computer-use capture is not permitted by this policy")]
    CaptureNotPermitted,
    #[error("computer-use requires explicit user approval before any action")]
    ApprovalRequired,
    #[error("computer-use approval reference must be non-empty")]
    MissingApprovalReference,
    #[error("computer-use approval is bound to a different action")]
    ApprovalMismatch,
    #[error("computer-use action is invalid: {0}")]
    InvalidAction(String),
    #[error("computer-use action budget is exhausted: {limit} actions per session")]
    BudgetExhausted { limit: usize },
    #[error("computer-use backend failed: {0}")]
    Backend(String),
    #[error("computer-use capture exceeds the maximum size of {limit} bytes")]
    CaptureTooLarge { limit: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerButton {
    Left,
    Middle,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InputAction {
    PointerMove {
        x: i64,
        y: i64,
    },
    Click {
        x: i64,
        y: i64,
        button: PointerButton,
    },
    KeyPress {
        key: String,
    },
    Text {
        text: String,
    },
}

impl InputAction {
    /// Validate bounds and shape. This is structural validation, not approval.
    pub fn validate(&self) -> Result<(), ComputerRefusal> {
        match self {
            Self::PointerMove { x, y } | Self::Click { x, y, .. } => {
                if !(-MAX_POINTER_COORDINATE..=MAX_POINTER_COORDINATE).contains(x)
                    || !(-MAX_POINTER_COORDINATE..=MAX_POINTER_COORDINATE).contains(y)
                {
                    return Err(ComputerRefusal::InvalidAction(format!(
                        "pointer coordinate outside ±{MAX_POINTER_COORDINATE}"
                    )));
                }
            }
            Self::KeyPress { key } => {
                if key.is_empty() || key.len() > MAX_KEY_BYTES || key.chars().any(char::is_control)
                {
                    return Err(ComputerRefusal::InvalidAction(
                        "key must be 1..=64 printable bytes".into(),
                    ));
                }
            }
            Self::Text { text } => {
                if text.len() > MAX_TEXT_BYTES {
                    return Err(ComputerRefusal::InvalidAction(format!(
                        "text exceeds {MAX_TEXT_BYTES} bytes"
                    )));
                }
            }
        }
        Ok(())
    }

    /// Stable identity of this exact action, used to bind approvals.
    pub fn fingerprint(&self) -> String {
        let encoded = serde_json::to_vec(self).unwrap_or_default();
        sha256_hex(&encoded)
    }
}

/// An explicit approval for one exact action or capture request, identified by
/// an operator-supplied reference and the target fingerprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalGrant {
    pub reference: String,
    pub fingerprint: String,
}

impl ApprovalGrant {
    pub fn for_action(
        reference: impl Into<String>,
        action: &InputAction,
    ) -> Result<Self, ComputerRefusal> {
        let reference = reference.into();
        if reference.trim().is_empty() {
            return Err(ComputerRefusal::MissingApprovalReference);
        }
        action.validate()?;
        Ok(Self {
            reference,
            fingerprint: action.fingerprint(),
        })
    }

    pub fn for_capture(
        reference: impl Into<String>,
        platform: ComputerPlatform,
    ) -> Result<Self, ComputerRefusal> {
        let reference = reference.into();
        if reference.trim().is_empty() {
            return Err(ComputerRefusal::MissingApprovalReference);
        }
        Ok(Self {
            reference,
            fingerprint: capture_fingerprint(platform),
        })
    }

    fn matches(&self, fingerprint: &str) -> bool {
        !self.reference.trim().is_empty() && self.fingerprint == fingerprint
    }
}

fn capture_fingerprint(platform: ComputerPlatform) -> String {
    sha256_hex(format!("capture:{}", platform.as_str()).as_bytes())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Provenance record for a screenshot. Construction enforces the size bound and
/// computes the digest; the record is always untrusted data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenshotRecord {
    pub platform: String,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    pub digest: String,
    pub untrusted: bool,
}

impl ScreenshotRecord {
    pub fn from_capture(
        platform: ComputerPlatform,
        width: u32,
        height: u32,
        bytes: &[u8],
    ) -> Result<Self, ComputerRefusal> {
        if width == 0 || height == 0 {
            return Err(ComputerRefusal::InvalidAction(
                "screenshot dimensions must be non-zero".into(),
            ));
        }
        if bytes.len() > MAX_SCREENSHOT_BYTES {
            return Err(ComputerRefusal::CaptureTooLarge {
                limit: MAX_SCREENSHOT_BYTES,
            });
        }
        Ok(Self {
            platform: platform.as_str().to_owned(),
            width,
            height,
            bytes: bytes.len(),
            digest: sha256_hex(bytes),
            untrusted: true,
        })
    }
}

/// Provenance record for one input action. It records what happened, including
/// whether injection actually occurred; it never asserts success on its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputRecord {
    pub sequence: u64,
    pub platform: String,
    pub action: InputAction,
    pub fingerprint: String,
    pub approval_reference: String,
    pub injected: bool,
}

impl InputRecord {
    pub fn new(
        sequence: u64,
        platform: ComputerPlatform,
        action: InputAction,
        approval_reference: impl Into<String>,
        injected: bool,
    ) -> Result<Self, ComputerRefusal> {
        let approval_reference = approval_reference.into();
        if approval_reference.trim().is_empty() {
            return Err(ComputerRefusal::MissingApprovalReference);
        }
        action.validate()?;
        Ok(Self {
            sequence,
            platform: platform.as_str().to_owned(),
            fingerprint: action.fingerprint(),
            action,
            approval_reference,
            injected,
        })
    }
}

/// Approval policy for one computer-use session. The policy requires approval,
/// bounds the session, and keeps input injection off in this lane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputerApprovalPolicy {
    require_approval: bool,
    max_actions_per_session: usize,
    allow_capture: bool,
    input_injection: bool,
}

impl Default for ComputerApprovalPolicy {
    fn default() -> Self {
        Self {
            require_approval: true,
            max_actions_per_session: MAX_ACTIONS_PER_SESSION,
            allow_capture: false,
            input_injection: INPUT_INJECTION_AVAILABLE,
        }
    }
}

impl ComputerApprovalPolicy {
    /// The only product policy: approval required, bounded actions, capture
    /// off, injection off.
    pub fn requiring_approval() -> Self {
        Self::default()
    }

    /// Explicitly allow capture. Approval is still required per capture.
    pub fn with_capture_allowed(mut self) -> Self {
        self.allow_capture = true;
        self
    }

    pub fn with_action_budget(mut self, limit: usize) -> Self {
        self.max_actions_per_session = limit;
        self
    }

    pub fn require_approval(&self) -> bool {
        self.require_approval
    }

    pub fn max_actions_per_session(&self) -> usize {
        self.max_actions_per_session
    }

    pub fn capture_allowed(&self) -> bool {
        self.allow_capture
    }

    /// Always false in this lane, whatever the policy value; kept private.
    pub fn input_injection_available(&self) -> bool {
        self.input_injection
    }
}

/// A platform backend. Implementations must answer support explicitly and must
/// refuse capture or injection they cannot perform; silence is not support.
pub trait PlatformBackend {
    fn platform(&self) -> ComputerPlatform;

    fn support(&self) -> ComputerSupport;

    fn capture(&mut self) -> Result<ScreenshotRecord, ComputerRefusal>;

    fn apply(&mut self, action: &InputAction) -> Result<InputRecord, ComputerRefusal>;
}

/// The only product backend: refuses every operation with the supplied reason.
#[derive(Debug, Clone)]
pub struct RefusingBackend {
    platform: ComputerPlatform,
    reason: String,
}

impl RefusingBackend {
    pub fn for_platform(platform: ComputerPlatform) -> Self {
        Self {
            platform,
            reason: format!(
                "no qualified computer-use backend for platform {} in this lane",
                platform.as_str()
            ),
        }
    }

    pub fn new(platform: ComputerPlatform, reason: impl Into<String>) -> Self {
        Self {
            platform,
            reason: reason.into(),
        }
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }

    fn refuse(&self) -> ComputerRefusal {
        ComputerRefusal::UnsupportedPlatform {
            platform: self.platform.as_str().to_owned(),
            reason: self.reason.clone(),
        }
    }
}

impl PlatformBackend for RefusingBackend {
    fn platform(&self) -> ComputerPlatform {
        self.platform
    }

    fn support(&self) -> ComputerSupport {
        ComputerSupport::Unsupported {
            reason: self.reason.clone(),
        }
    }

    fn capture(&mut self) -> Result<ScreenshotRecord, ComputerRefusal> {
        Err(self.refuse())
    }

    fn apply(&mut self, _action: &InputAction) -> Result<InputRecord, ComputerRefusal> {
        Err(self.refuse())
    }
}

/// A backend that passed its explicit support probe.
pub struct QualifiedBackend<'a> {
    backend: &'a mut dyn PlatformBackend,
    platform: ComputerPlatform,
    name: String,
}

impl<'a> QualifiedBackend<'a> {
    pub fn platform(&self) -> ComputerPlatform {
        self.platform
    }

    pub fn backend_name(&self) -> &str {
        &self.name
    }

    pub fn capture(&mut self) -> Result<ScreenshotRecord, ComputerRefusal> {
        self.backend.capture()
    }

    pub fn apply(&mut self, action: &InputAction) -> Result<InputRecord, ComputerRefusal> {
        self.backend.apply(action)
    }
}

/// Probe a backend and refuse it unless it explicitly reports support.
pub fn qualify_backend<'a>(
    backend: &'a mut dyn PlatformBackend,
) -> Result<QualifiedBackend<'a>, ComputerRefusal> {
    let platform = backend.platform();
    match backend.support() {
        ComputerSupport::Supported { backend: name } => Ok(QualifiedBackend {
            backend,
            platform,
            name,
        }),
        ComputerSupport::Unsupported { reason } => Err(ComputerRefusal::UnsupportedPlatform {
            platform: platform.as_str().to_owned(),
            reason,
        }),
    }
}

/// The explicit support/refusal descriptor for computer-use.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComputerUseBoundary {
    pub descriptor: ToolDescriptor,
    pub approval: ComputerApprovalPolicy,
    pub support: ComputerSupport,
    pub reason: String,
}

/// Build the descriptor in the canonical registry shape. It is always
/// unavailable and always approval-required; the support answer is explicit.
pub fn computer_use_boundary(platform: ComputerPlatform) -> ComputerUseBoundary {
    let support = ComputerSupport::Unsupported {
        reason: format!(
            "no qualified computer-use backend for platform {} in this lane",
            platform.as_str()
        ),
    };
    let support_reason = support
        .refusal_reason()
        .unwrap_or("no qualified backend")
        .to_owned();
    ComputerUseBoundary {
        descriptor: ToolDescriptor {
            name: COMPUTER_USE_TOOL.into(),
            description:
                "Observe and interact with the desktop. Unavailable until a qualified backend exists."
                    .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["pointer_move", "click", "key_press", "text", "capture"]
                    },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "button": { "type": "string", "enum": ["left", "middle", "right"] },
                    "key": { "type": "string" },
                    "text": { "type": "string" }
                },
                "required": ["action"]
            }),
            output_schema: json!({
                "type": "object",
                "properties": {
                    "untrusted": { "type": "boolean" },
                    "digest": { "type": "string" }
                }
            }),
            effect: ToolEffect::Interaction,
            available: false,
            approval_required: true,
            reason: Some(format!("{M6_GATE_REASON}: {support_reason}")),
        },
        approval: ComputerApprovalPolicy::requiring_approval(),
        support,
        reason: M6_GATE_REASON.into(),
    }
}

/// One refused computer-use request, shaped for a tool result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComputerUseRefusal {
    pub name: String,
    pub approval_required: bool,
    pub effect: ToolEffect,
    pub reason: String,
}

impl ComputerUseRefusal {
    pub fn from_refusal(platform: ComputerPlatform, refusal: &ComputerRefusal) -> Self {
        Self {
            name: COMPUTER_USE_TOOL.into(),
            approval_required: true,
            effect: ToolEffect::Interaction,
            reason: format!(
                "{M6_GATE_REASON}; platform {}; {refusal}",
                platform.as_str()
            ),
        }
    }
}

/// One desktop session. It owns the policy and the qualified backend; it emits
/// provenance records and refuses everything this lane cannot truthfully do.
pub struct ComputerSession<'a> {
    policy: ComputerApprovalPolicy,
    backend: QualifiedBackend<'a>,
    sequence: u64,
    actions: usize,
}

impl<'a> ComputerSession<'a> {
    /// Open a session only for a backend that explicitly reports support.
    pub fn open(
        policy: ComputerApprovalPolicy,
        backend: &'a mut dyn PlatformBackend,
    ) -> Result<Self, ComputerRefusal> {
        let backend = qualify_backend(backend)?;
        Ok(Self {
            policy,
            backend,
            sequence: 0,
            actions: 0,
        })
    }

    pub fn platform(&self) -> ComputerPlatform {
        self.backend.platform()
    }

    pub fn backend_name(&self) -> &str {
        self.backend.backend_name()
    }

    pub fn actions(&self) -> usize {
        self.actions
    }

    /// Authorize and (only if this lane allowed it) apply one input action.
    ///
    /// Order of refusals is deliberate: invalid input, then budget, then
    /// approval, then the lane's injection refusal. A backend is never called
    /// in this lane, so no real input can be injected.
    pub fn authorize(
        &mut self,
        action: &InputAction,
        approval: Option<&ApprovalGrant>,
    ) -> Result<InputRecord, ComputerRefusal> {
        action.validate()?;
        if self.actions >= self.policy.max_actions_per_session {
            return Err(ComputerRefusal::BudgetExhausted {
                limit: self.policy.max_actions_per_session,
            });
        }
        if self.policy.require_approval {
            let grant = approval.ok_or(ComputerRefusal::ApprovalRequired)?;
            if !grant.matches(&action.fingerprint()) {
                return Err(ComputerRefusal::ApprovalMismatch);
            }
        } else if let Some(grant) = approval {
            if !grant.matches(&action.fingerprint()) {
                return Err(ComputerRefusal::ApprovalMismatch);
            }
        }
        if !self.policy.input_injection {
            return Err(ComputerRefusal::InputInjectionUnavailable);
        }
        self.sequence += 1;
        let record = self.backend.apply(action)?;
        self.actions += 1;
        Ok(InputRecord {
            sequence: self.sequence,
            platform: self.platform().as_str().to_owned(),
            action: action.clone(),
            fingerprint: action.fingerprint(),
            approval_reference: approval.map_or_else(String::new, |grant| grant.reference.clone()),
            injected: record.injected,
        })
    }

    /// Capture one screenshot with approval, returning its provenance record.
    pub fn capture(
        &mut self,
        approval: Option<&ApprovalGrant>,
    ) -> Result<ScreenshotRecord, ComputerRefusal> {
        if !self.policy.allow_capture {
            return Err(ComputerRefusal::CaptureNotPermitted);
        }
        let expected = capture_fingerprint(self.platform());
        if self.policy.require_approval {
            let grant = approval.ok_or(ComputerRefusal::ApprovalRequired)?;
            if !grant.matches(&expected) {
                return Err(ComputerRefusal::ApprovalMismatch);
            }
        }
        self.backend.capture()
    }
}

/// Metadata for a refusal result, in one place so callers cannot forget the
/// approval and interaction annotations.
pub fn refusal_meta(refusal: &ComputerUseRefusal) -> Value {
    json!({
        "untrusted": true,
        "computer_use": {
            "approval_required": refusal.approval_required,
            "effect": "interaction",
            "reason": refusal.reason,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_is_unavailable_and_declares_interaction() {
        let boundary = computer_use_boundary(ComputerPlatform::LinuxX11);
        assert!(!boundary.descriptor.available);
        assert!(boundary.descriptor.approval_required);
        assert_eq!(boundary.descriptor.effect, ToolEffect::Interaction);
        assert!(boundary
            .descriptor
            .reason
            .as_deref()
            .unwrap_or("")
            .contains(M6_GATE_REASON));
        assert!(!boundary.support.is_supported());
        assert!(!boundary.approval.input_injection_available());
        assert!(!boundary.approval.capture_allowed());
        assert!(boundary
            .descriptor
            .validate_arguments(&json!({"action": "click"}))
            .is_ok());
        assert!(boundary.descriptor.validate_arguments(&json!({})).is_err());
    }

    #[test]
    fn fingerprints_are_stable_and_approval_bound() {
        let first = InputAction::Click {
            x: 10,
            y: 20,
            button: PointerButton::Left,
        };
        let second = InputAction::Click {
            x: 10,
            y: 21,
            button: PointerButton::Left,
        };
        assert_eq!(first.fingerprint(), first.fingerprint());
        assert_ne!(first.fingerprint(), second.fingerprint());
        let grant = ApprovalGrant::for_action("session-1", &first).expect("grant builds");
        assert!(grant.matches(&first.fingerprint()));
        assert!(!grant.matches(&second.fingerprint()));
        assert!(matches!(
            ApprovalGrant::for_action("  ", &first),
            Err(ComputerRefusal::MissingApprovalReference)
        ));
    }

    #[test]
    fn screenshot_provenance_is_bounded_and_digested() {
        let record =
            ScreenshotRecord::from_capture(ComputerPlatform::LinuxWayland, 800, 600, b"png")
                .expect("record builds");
        assert_eq!(record.bytes, 3);
        assert!(record.untrusted);
        assert_eq!(record.digest.len(), 64);
        assert_eq!(
            record.digest,
            ScreenshotRecord::from_capture(ComputerPlatform::LinuxWayland, 800, 600, b"png")
                .unwrap()
                .digest
        );
        assert_ne!(
            record.digest,
            ScreenshotRecord::from_capture(ComputerPlatform::LinuxWayland, 800, 600, b"other")
                .unwrap()
                .digest
        );
        assert!(matches!(
            ScreenshotRecord::from_capture(ComputerPlatform::LinuxWayland, 0, 600, b"png"),
            Err(ComputerRefusal::InvalidAction(_))
        ));
        let oversized = vec![0u8; MAX_SCREENSHOT_BYTES + 1];
        assert!(matches!(
            ScreenshotRecord::from_capture(ComputerPlatform::LinuxWayland, 1, 1, &oversized),
            Err(ComputerRefusal::CaptureTooLarge { .. })
        ));
    }

    #[test]
    fn refusal_backend_refuses_capture_and_input() {
        let mut backend = RefusingBackend::for_platform(ComputerPlatform::LinuxX11);
        assert!(!backend.support().is_supported());
        let action = InputAction::PointerMove { x: 1, y: 2 };
        assert!(matches!(
            backend.capture(),
            Err(ComputerRefusal::UnsupportedPlatform { .. })
        ));
        assert!(matches!(
            backend.apply(&action),
            Err(ComputerRefusal::UnsupportedPlatform { .. })
        ));
    }
}

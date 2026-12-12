//! Computer-use boundary tests: explicit support/refusal descriptor, approval
//! binding, provenance records, unsupported-platform refusal and the guarantee
//! that this lane never reaches a backend's input path.

use kepik_core::tools::computer::{
    computer_use_boundary, refusal_meta, ApprovalGrant, ComputerApprovalPolicy, ComputerPlatform,
    ComputerRefusal, ComputerSession, ComputerSupport, ComputerUseRefusal, InputAction,
    InputRecord, PlatformBackend, PointerButton, RefusingBackend, ScreenshotRecord,
    COMPUTER_USE_TOOL, M6_GATE_REASON, MAX_KEY_BYTES, MAX_POINTER_COORDINATE, MAX_TEXT_BYTES,
};
use kepik_core::tools::ToolEffect;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

struct FakeBackend {
    platform: ComputerPlatform,
    applied: Arc<AtomicUsize>,
}

impl FakeBackend {
    fn supported(platform: ComputerPlatform) -> (Self, Arc<AtomicUsize>) {
        let applied = Arc::new(AtomicUsize::new(0));
        (
            Self {
                platform,
                applied: Arc::clone(&applied),
            },
            applied,
        )
    }
}

impl PlatformBackend for FakeBackend {
    fn platform(&self) -> ComputerPlatform {
        self.platform
    }

    fn support(&self) -> ComputerSupport {
        ComputerSupport::Supported {
            backend: "fake-qualified".into(),
        }
    }

    fn capture(&mut self) -> Result<ScreenshotRecord, ComputerRefusal> {
        ScreenshotRecord::from_capture(self.platform, 640, 480, b"fake-png")
    }

    fn apply(&mut self, action: &InputAction) -> Result<InputRecord, ComputerRefusal> {
        self.applied.fetch_add(1, Ordering::SeqCst);
        InputRecord::new(1, self.platform, action.clone(), "fake-approval", true)
    }
}

fn click(x: i64, y: i64) -> InputAction {
    InputAction::Click {
        x,
        y,
        button: PointerButton::Left,
    }
}

#[test]
fn descriptor_is_explicitly_unavailable_and_approval_required() {
    let boundary = computer_use_boundary(ComputerPlatform::LinuxWayland);
    assert_eq!(boundary.descriptor.name, COMPUTER_USE_TOOL);
    assert!(!boundary.descriptor.available);
    assert!(boundary.descriptor.approval_required);
    assert_eq!(boundary.descriptor.effect, ToolEffect::Interaction);
    assert!(boundary
        .descriptor
        .reason
        .as_deref()
        .unwrap_or("")
        .contains(M6_GATE_REASON));
    assert!(matches!(
        boundary.support,
        ComputerSupport::Unsupported { .. }
    ));
    assert!(boundary.approval.require_approval());
    assert!(!boundary.approval.capture_allowed());
    assert!(!boundary.approval.input_injection_available());
    assert!(boundary
        .descriptor
        .validate_arguments(&serde_json::json!({"action": "click"}))
        .is_ok());
    assert!(boundary
        .descriptor
        .validate_arguments(&serde_json::json!({"action": "escape"}))
        .is_err());
}

#[test]
fn unsupported_backend_is_refused_before_a_session_opens() {
    for platform in [
        ComputerPlatform::LinuxX11,
        ComputerPlatform::LinuxWayland,
        ComputerPlatform::MacOs,
        ComputerPlatform::Windows,
        ComputerPlatform::Other,
    ] {
        let mut backend = RefusingBackend::for_platform(platform);
        let error =
            ComputerSession::open(ComputerApprovalPolicy::requiring_approval(), &mut backend)
                .err()
                .expect("unsupported backend is refused");
        assert!(
            matches!(error, ComputerRefusal::UnsupportedPlatform { .. }),
            "platform {platform:?} must be refused, got {error}"
        );
        assert!(!computer_use_boundary(platform).support.is_supported());
    }
}

#[test]
fn approval_is_required_and_bound_to_the_exact_action() {
    let (mut backend, applied) = FakeBackend::supported(ComputerPlatform::LinuxX11);
    let mut session =
        ComputerSession::open(ComputerApprovalPolicy::requiring_approval(), &mut backend)
            .expect("supported backend opens");

    let target = click(5, 6);
    assert_eq!(
        session.authorize(&target, None).unwrap_err(),
        ComputerRefusal::ApprovalRequired
    );

    let other_action = ApprovalGrant::for_action("ref-1", &click(5, 7)).expect("grant builds");
    assert_eq!(
        session.authorize(&target, Some(&other_action)).unwrap_err(),
        ComputerRefusal::ApprovalMismatch
    );

    let exact = ApprovalGrant::for_action("ref-1", &target).expect("grant builds");
    assert_eq!(
        session.authorize(&target, Some(&exact)).unwrap_err(),
        ComputerRefusal::InputInjectionUnavailable
    );

    assert_eq!(
        applied.load(Ordering::SeqCst),
        0,
        "this lane never reaches a backend input path"
    );
    assert_eq!(session.actions(), 0);
}

#[test]
fn budget_is_checked_before_approval() {
    let (mut backend, _applied) = FakeBackend::supported(ComputerPlatform::LinuxX11);
    let mut session = ComputerSession::open(
        ComputerApprovalPolicy::requiring_approval().with_action_budget(0),
        &mut backend,
    )
    .expect("supported backend opens");
    assert_eq!(
        session.authorize(&click(1, 2), None).unwrap_err(),
        ComputerRefusal::BudgetExhausted { limit: 0 }
    );
}

#[test]
fn invalid_actions_are_refused_before_approval_or_backend_work() {
    let (mut backend, applied) = FakeBackend::supported(ComputerPlatform::LinuxX11);
    let mut session =
        ComputerSession::open(ComputerApprovalPolicy::requiring_approval(), &mut backend)
            .expect("supported backend opens");

    let out_of_bounds = InputAction::PointerMove {
        x: MAX_POINTER_COORDINATE + 1,
        y: 0,
    };
    assert!(matches!(
        session.authorize(&out_of_bounds, None).unwrap_err(),
        ComputerRefusal::InvalidAction(_)
    ));

    let control_key = InputAction::KeyPress { key: "\n".into() };
    assert!(matches!(
        session.authorize(&control_key, None).unwrap_err(),
        ComputerRefusal::InvalidAction(_)
    ));

    let oversized_key = InputAction::KeyPress {
        key: "k".repeat(MAX_KEY_BYTES + 1),
    };
    assert!(matches!(
        session.authorize(&oversized_key, None).unwrap_err(),
        ComputerRefusal::InvalidAction(_)
    ));

    let oversized_text = InputAction::Text {
        text: "x".repeat(MAX_TEXT_BYTES + 1),
    };
    assert!(matches!(
        session.authorize(&oversized_text, None).unwrap_err(),
        ComputerRefusal::InvalidAction(_)
    ));
    assert_eq!(applied.load(Ordering::SeqCst), 0);
}

#[test]
fn capture_requires_policy_and_matching_approval_then_keeps_provenance() {
    let (mut backend, _applied) = FakeBackend::supported(ComputerPlatform::LinuxX11);

    {
        let mut session =
            ComputerSession::open(ComputerApprovalPolicy::requiring_approval(), &mut backend)
                .expect("supported backend opens");
        assert_eq!(
            session.capture(None).unwrap_err(),
            ComputerRefusal::CaptureNotPermitted
        );
    }

    let mut session = ComputerSession::open(
        ComputerApprovalPolicy::requiring_approval().with_capture_allowed(),
        &mut backend,
    )
    .expect("supported backend opens");
    assert_eq!(
        session.capture(None).unwrap_err(),
        ComputerRefusal::ApprovalRequired
    );

    let wrong_scope = ApprovalGrant::for_action("cap-1", &click(0, 0)).expect("grant builds");
    assert_eq!(
        session.capture(Some(&wrong_scope)).unwrap_err(),
        ComputerRefusal::ApprovalMismatch
    );

    let grant = ApprovalGrant::for_capture("cap-1", ComputerPlatform::LinuxX11).expect("grant");
    let record = session.capture(Some(&grant)).expect("capture record");
    assert!(record.untrusted);
    assert_eq!(record.platform, "linux_x11");
    assert_eq!(record.width, 640);
    assert_eq!(record.height, 480);
    assert_eq!(record.bytes, "fake-png".len());
    assert_eq!(record.digest.len(), 64);
}

#[test]
fn refusal_metadata_names_the_gate_and_the_effect() {
    let refusal = ComputerUseRefusal::from_refusal(
        ComputerPlatform::LinuxX11,
        &ComputerRefusal::InputInjectionUnavailable,
    );
    let meta = refusal_meta(&refusal);
    assert_eq!(meta["untrusted"], true);
    assert_eq!(meta["computer_use"]["effect"], "interaction");
    assert_eq!(meta["computer_use"]["approval_required"], true);
    assert!(meta["computer_use"]["reason"]
        .as_str()
        .unwrap_or("")
        .contains(M6_GATE_REASON));
}

#[test]
fn platform_probe_never_grants_support() {
    let platform = ComputerPlatform::detect();
    assert!(!computer_use_boundary(platform).support.is_supported());
    let mut backend = RefusingBackend::for_platform(platform);
    assert!(
        ComputerSession::open(ComputerApprovalPolicy::requiring_approval(), &mut backend).is_err()
    );
}

use kepik_core::context_budget::{
    estimate_tokens, fold_thresholds, ToolRetentionBudget, TOOL_RETENTION_TOKEN_FLOOR,
};

#[test]
fn token_estimates_are_total_at_zero_and_u64_limits() {
    assert_eq!(estimate_tokens(0, None).unwrap(), 0);
    assert_eq!(estimate_tokens(u64::MAX, None).unwrap(), u64::MAX / 3);
    assert_eq!(
        estimate_tokens(u64::MAX, Some(f64::MIN_POSITIVE)).unwrap(),
        u64::MAX
    );
    assert_eq!(estimate_tokens(u64::MAX, Some(f64::MAX)).unwrap(), 0);

    for ratio in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(
            estimate_tokens(u64::MAX, Some(ratio)).is_err(),
            "ratio={ratio}"
        );
    }
}

#[test]
fn fold_thresholds_remain_finite_and_bounded_at_extremes() {
    let thresholds = fold_thresholds(u64::MAX, 0.65, 0.5).unwrap();
    assert_eq!(
        thresholds.effective_available,
        ((u64::MAX as f64) * 0.65) as u64
    );
    assert_eq!(thresholds.micro_compact, thresholds.effective_available / 2);

    let zero = fold_thresholds(0, 0.65, f64::MAX).unwrap();
    assert_eq!(zero.effective_available, 0);
    assert_eq!(zero.micro_compact, 0);
    assert_eq!(zero.fold, 0);

    for (factor, micro_fraction) in [(f64::NAN, 0.5), (0.5, f64::INFINITY)] {
        assert!(fold_thresholds(u64::MAX, factor, micro_fraction).is_err());
    }
}

#[test]
fn tool_retention_three_quarter_cap_does_not_underflow_at_u64_scale() {
    let budget =
        ToolRetentionBudget::derive(u64::MAX, 8192, "claude-sonnet", Some(3.0), 0, None).unwrap();
    let expected_share_cap = (u128::from(budget.effective_available) * 3 / 4) as u64;

    assert!(budget.effective_available > u64::MAX / 3);
    assert_eq!(budget.tool_tokens, expected_share_cap);
    assert!(budget.tool_tokens >= TOOL_RETENTION_TOKEN_FLOOR);
}

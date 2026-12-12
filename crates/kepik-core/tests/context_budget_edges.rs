use kepik_core::context_budget::{
    anchor_budget, chars_for_tokens, estimate_context, estimate_tokens, fold_thresholds,
    input_allowance, recall_budget, state_budget, FoldThresholds,
};
use serde_json::json;
use std::io::ErrorKind;

#[test]
fn default_token_estimate_is_exact_ceiling_division() {
    for bytes in [0_u64, 1, 2, 3, 4, 5, u64::MAX - 2, u64::MAX - 1, u64::MAX] {
        assert_eq!(estimate_tokens(bytes, None).unwrap(), bytes.div_ceil(3));
    }
}

#[test]
fn invalid_ratios_and_non_finite_pressure_inputs_are_rejected() {
    for ratio in [0.0, -0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            estimate_tokens(1, Some(ratio)).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }
    for ratio in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            anchor_budget(1000, ratio).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            state_budget(1000, ratio).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }
    for factor in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            fold_thresholds(23552, factor, 0.8).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            fold_thresholds(23552, 0.65, factor).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }
}

#[test]
fn signed_available_budgets_keep_their_documented_floors() {
    for available in [i64::MIN, -1024, -1, 0] {
        assert_eq!(recall_budget(available), 150);
        assert_eq!(anchor_budget(available, 3.0).unwrap(), 600);
        assert_eq!(state_budget(available, 3.0).unwrap(), 1200);
    }
    assert_eq!(anchor_budget(1000, 0.0).unwrap(), 600);
    assert_eq!(state_budget(1000, 0.0).unwrap(), 1200);
    for available in [0, 1, 2047] {
        assert_eq!(
            input_allowance(available, 0).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }
}

#[test]
fn estimates_saturate_instead_of_wrapping_when_calibration_or_images_overflow() {
    assert_eq!(estimate_tokens(0, Some(f64::MIN_POSITIVE)).unwrap(), 0);
    assert_eq!(
        estimate_tokens(100, Some(f64::MIN_POSITIVE)).unwrap(),
        u64::MAX
    );
    let image = json!({"type": "image_url", "image_url": {"url": "fixture"}});
    let one = estimate_context(&json!([image]), "", &json!([]), u64::MAX, None).unwrap();
    let two = estimate_context(&json!([image, image]), "", &json!([]), u64::MAX, None).unwrap();
    assert_eq!((one.images, one.tokens), (1, u64::MAX));
    assert_eq!((two.images, two.tokens), (2, u64::MAX));
    assert!(two.bytes > one.bytes);
}

#[test]
fn standard_compaction_thresholds_keep_the_existing_policy() {
    for available in [1024_u64, 2048, 4096, 16000, 23552, 65536, 1_048_576] {
        for factor in [0.3, 0.5, 0.65, 1.0] {
            for micro_fraction in [-1.0, 0.0, 0.0001, 0.8, 1.0] {
                let effective = ((available as f64 * factor) as u64).max(1024);
                let expected = FoldThresholds {
                    effective_available: effective,
                    micro_compact: if micro_fraction <= 0.0 {
                        0
                    } else {
                        (effective as f64 * micro_fraction) as u64
                    },
                    fold: available
                        .saturating_sub(2048)
                        .max(1024)
                        .min((effective * 85 / 100).max(16000)),
                };
                assert_eq!(
                    fold_thresholds(available, factor, micro_fraction).unwrap(),
                    expected
                );
            }
        }
    }
}

#[test]
fn fold_percentage_uses_the_exact_product_even_for_large_allowances() {
    let available = u64::MAX;
    let result = fold_thresholds(available, 1.0, 0.8).unwrap();
    assert_eq!(result.effective_available, available);
    assert_eq!(result.fold, ((u128::from(available) * 85) / 100) as u64);
}

#[test]
fn output_reserve_never_allows_input_past_the_context_window() {
    for window in [2048_u64, 2049, 4096, 8192, 32768, u64::MAX] {
        for max_output in [0_u64, 1, 256, 1024, window / 3, window, u64::MAX] {
            let (_, available) = input_allowance(window, max_output).unwrap();
            assert!(
                available <= window,
                "available {available} exceeded window {window} for output {max_output}"
            );
        }
    }
}

#[test]
fn token_estimates_are_monotone_even_near_u64_limits() {
    for ratio in [None, Some(0.5), Some(1.0), Some(3.0), Some(16.0)] {
        let mut previous = 0;
        for bytes in [
            0_u64,
            1,
            2,
            3,
            4,
            5,
            1024,
            1_u64 << 53,
            (1_u64 << 63) - 1,
            u64::MAX - 1,
            u64::MAX,
        ] {
            let current = estimate_tokens(bytes, ratio).unwrap();
            assert!(
                current >= previous,
                "estimate fell from {previous} to {current} at {bytes} bytes with ratio {ratio:?}"
            );
            previous = current;
        }
    }
}

#[test]
fn token_to_char_conversion_is_monotone_and_total() {
    for ratio in [0.5, 1.0, 3.0, 16.0] {
        let mut previous = 0;
        for tokens in [0_u64, 1, 2, 1024, 1_u64 << 53, (1_u64 << 63) - 1, u64::MAX] {
            let current = chars_for_tokens(tokens, ratio);
            assert!(
                current >= previous,
                "character budget fell from {previous} to {current} at {tokens} tokens with ratio {ratio}"
            );
            previous = current;
        }
    }
}

#[test]
fn compaction_thresholds_are_clamped_to_the_input_allowance() {
    for available in [0_u64, 1, 1023, 1024, 2048, 16000, 23552, u64::MAX] {
        for factor in [-1.0, 0.0, 0.3, 0.65, 1.0, 2.0, f64::MAX] {
            for micro_fraction in [-1.0, 0.0, 0.8, 1.0, 2.0, f64::MAX] {
                let FoldThresholds {
                    effective_available,
                    micro_compact,
                    fold,
                } = fold_thresholds(available, factor, micro_fraction).unwrap();
                assert!(
                    effective_available <= available,
                    "effective allowance {effective_available} exceeded {available}"
                );
                assert!(
                    micro_compact <= available,
                    "micro threshold {micro_compact} exceeded {available}"
                );
                assert!(
                    fold <= available,
                    "fold threshold {fold} exceeded {available}"
                );
            }
        }
    }
}

#[test]
fn compaction_thresholds_are_monotone_in_available_input() {
    for (factor, micro_fraction) in [(0.3, 0.8), (0.65, 0.8), (1.0, 1.0), (2.0, 2.0)] {
        let mut previous = FoldThresholds {
            effective_available: 0,
            micro_compact: 0,
            fold: 0,
        };
        for available in [
            0_u64,
            1,
            1023,
            1024,
            2048,
            4096,
            16000,
            23552,
            65536,
            1_u64 << 53,
            u64::MAX,
        ] {
            let current = fold_thresholds(available, factor, micro_fraction).unwrap();
            assert!(
                current.effective_available >= previous.effective_available,
                "effective allowance was not monotone at {available}: {previous:?} -> {current:?}"
            );
            assert!(
                current.micro_compact >= previous.micro_compact,
                "micro threshold was not monotone at {available}: {previous:?} -> {current:?}"
            );
            assert!(
                current.fold >= previous.fold,
                "fold threshold was not monotone at {available}: {previous:?} -> {current:?}"
            );
            previous = current;
        }
    }
}

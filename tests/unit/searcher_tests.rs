use super::{adjusted_soft_target, should_start_next_depth, SearchControl};
use std::time::Duration;

#[test]
fn repeated_best_move_discount_caps_at_forty_percent() {
    let base_target = Duration::from_millis(1_000);
    for (repeats, expected_ms) in [(0, 1000), (1, 900), (4, 600), (5, 600)] {
        let target = adjusted_soft_target(base_target, repeats, 0.0, 0);
        assert_eq!(target, Duration::from_millis(expected_ms));
    }
}

#[test]
fn next_depth_uses_soft_target_and_projected_runtime() {
    let ms = Duration::from_millis;
    let (soft, hard) = (ms(100), ms(150));
    assert!(should_start_next_depth(ms(74), ms(30), soft, hard));
    assert!(!should_start_next_depth(ms(75), ms(30), soft, hard));
    assert!(should_start_next_depth(ms(75), ms(25), soft, hard));
    assert!(!should_start_next_depth(ms(100), ms(5), soft, hard));
}

#[test]
fn timed_search_polls_hard_limit_every_256_nodes() {
    let control = SearchControl::new(Some(0), Some(0), None);
    assert!(control.time_expired());
    assert!(!control.should_stop(255));
    assert!(control.should_stop(256));
}

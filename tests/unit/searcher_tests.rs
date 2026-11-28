use super::{
    adjusted_soft_target, should_start_next_depth, SearchControl, Searcher, ASPIRATION_DELTA,
    ASPIRATION_MIN_DEPTH, STOP_CHECK_INTERVAL,
};
use crate::{
    repr::{move_gen::MoveGen, position::Position},
    search::{search_config::SearchMode, tt::TTEntryType},
    utils::zobrist::Zobrist,
};
use std::{
    sync::{atomic::AtomicBool, Arc},
    time::Duration,
};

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

#[test]
fn aspiration_retries_scores_on_either_bound_after_interruption() {
    let move_gen = MoveGen::init();
    let zobrist = Zobrist::default();
    // The only legal move captures into an insufficient material draw.
    let fen = "5b2/8/8/8/8/1k6/8/Kr6 w - - 0 1";
    let pos = Position::from(fen, &move_gen, &zobrist).unwrap();
    for (previous_score, bound) in [
        (ASPIRATION_DELTA, TTEntryType::UpperBound),
        (-ASPIRATION_DELTA, TTEntryType::LowerBound),
    ] {
        let mut searcher = Searcher::from(&pos, false);
        searcher.search_config.log_uci_diagnostics = false;
        searcher.search_config.search_mode = SearchMode::StaticDepth(ASPIRATION_MIN_DEPTH - 1);
        searcher.start_search(&move_gen, &zobrist, None);
        let best_move = searcher.collect_best_move();

        let data = &mut searcher.search_data[0];
        data.completed_score = Some(previous_score);
        // Poll at the start of the retry, after the root and its only child.
        data.positions_searched = STOP_CHECK_INTERVAL - 2;
        searcher.search_config.search_mode = SearchMode::StaticDepth(ASPIRATION_MIN_DEPTH);
        searcher.start_search(&move_gen, &zobrist, Some(Arc::new(AtomicBool::new(true))));

        let data = &searcher.search_data[0];
        assert_eq!(data.completed_depth, ASPIRATION_MIN_DEPTH - 1);
        assert_eq!(data.completed_score, Some(previous_score));
        assert_eq!(searcher.collect_best_move(), best_move);
        assert!(searcher.tt.probe(pos.zhash).unwrap().bound_type() == bound);

        searcher.start_search(&move_gen, &zobrist, None);

        let data = &searcher.search_data[0];
        assert_eq!(data.completed_depth, ASPIRATION_MIN_DEPTH);
        assert_eq!(data.completed_score, Some(0));
        assert!(searcher.tt.probe(pos.zhash).unwrap().bound_type() == TTEntryType::Exact);
    }
}

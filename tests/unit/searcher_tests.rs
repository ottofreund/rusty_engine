use super::{
    adjusted_soft_target, should_start_next_depth, SearchControl, Searcher, ASPIRATION_DELTA,
    ASPIRATION_MIN_DEPTH, STOP_CHECK_INTERVAL,
};
use crate::{
    nnue::nnue::Nnue,
    repr::{_move, move_gen::MoveGen, position::Position},
    search::{
        search_config::SearchMode,
        tt::{TTEntry, TTEntryType},
    },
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
fn timed_search_polls_hard_limit_at_poll_interval() {
    let control = SearchControl::new(Some(0), Some(0), None);
    assert!(control.time_expired());
    assert!(!control.should_stop(STOP_CHECK_INTERVAL - 1));
    assert!(control.should_stop(STOP_CHECK_INTERVAL));
}

#[test]
fn abort_before_first_root_move_restores_prior_pv() {
    let move_gen = MoveGen::init();
    let zobrist = Zobrist::default();
    let mut pos = Position::default(&move_gen, &zobrist);
    let mut searcher = Searcher::from(&pos, false);
    searcher.search_config.log_uci_diagnostics = false;
    searcher.search_config.quiescence = false;
    searcher.search_config.search_mode = SearchMode::StaticDepth(3);
    searcher.start_search(&move_gen, &zobrist, None);
    let prior_pv = searcher.search_data[0].pv[..searcher.count_pv_moves(0)].to_vec();
    let best_move = searcher.collect_best_move();
    let ponder_move = searcher.collect_ponder_move();

    // Put the next polling boundary at the first child, before a root move can
    // finish. This exercises fallback without relying on machine speed.
    searcher.search_data[0].positions_searched = STOP_CHECK_INTERVAL - 1;
    searcher.search_config.search_mode = SearchMode::StaticDepth(4);
    searcher.start_search(&move_gen, &zobrist, Some(Arc::new(AtomicBool::new(true))));

    assert_eq!(searcher.search_data[0].completed_depth, 3);
    assert_eq!(searcher.search_data[0].pv_ply_indices[1], 4);
    assert_eq!(
        searcher.search_data[0].pv[..searcher.count_pv_moves(0)],
        prior_pv
    );
    assert_eq!(searcher.collect_best_move(), best_move);
    assert_eq!(searcher.collect_ponder_move(), ponder_move);

    pos.make_move(prior_pv[0], true, false, false, &move_gen, &zobrist);
    searcher.sync_new_move(&pos, Some(prior_pv[0]));
    assert_eq!(
        searcher.search_data[0].pv[..searcher.count_pv_moves(0)],
        prior_pv[1..]
    );
    assert_eq!(searcher.search_data[0].completed_depth, 2);
}

#[test]
fn depth_one_scores_match_nnue_rebuilt_from_child_boards() {
    let move_gen = MoveGen::init();
    let zobrist = Zobrist::default();
    let start = Position::default(&move_gen, &zobrist);
    let endgame = Position::from("4k3/pp6/8/8/8/8/6PP/4K3 b - - 0 1", &move_gen, &zobrist).unwrap();
    let mut searcher = Searcher::from(&start, false);
    searcher.search_config.log_uci_diagnostics = false;
    searcher.search_config.search_mode = SearchMode::StaticDepth(1);
    for pos in [&start, &endgame] {
        let expected = pos
            .legal_moves()
            .iter()
            .map(|&mov| {
                let mut child = pos.clone();
                child.make_move(mov, false, false, true, &move_gen, &zobrist);
                assert!(child.legal_search_moves().is_empty());
                -Nnue::embedded(&child.board).get_output(child.board.turn) as i16
            })
            .max()
            .unwrap();

        for quiescence in [false, true] {
            searcher.import_position(pos, None);
            searcher.search_config.quiescence = quiescence;
            searcher.start_search(&move_gen, &zobrist, None);
            assert_eq!(searcher.search_data[0].completed_score(), Some(expected));
        }
    }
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

#[test]
fn interrupted_aspiration_retry_keeps_fail_high_move() {
    let move_gen = MoveGen::init();
    let zobrist = Zobrist::default();
    let pos = Position::from("7k/8/5KQ1/8/8/8/8/8 w - - 0 1", &move_gen, &zobrist).unwrap();
    let find_move = |name| {
        pos.legal_moves()
            .iter()
            .copied()
            .find(|&mov| _move::to_string(mov, true) == name)
            .unwrap()
    };
    let mate = find_move("g6g7");
    let mut searcher = Searcher::from(&pos, false);
    searcher.search_config.search_mode = SearchMode::StaticDepth(ASPIRATION_MIN_DEPTH);
    let data = &mut searcher.search_data[0];
    data.completed_depth = ASPIRATION_MIN_DEPTH - 1;
    data.completed_score = Some(0);
    data.pv[0] = find_move("f6e5");
    // Search the mating move first and hit the stop check at the start of the retry.
    data.positions_searched = STOP_CHECK_INTERVAL - 2;
    searcher.tt.store(TTEntry::new_packed(
        pos.zhash,
        mate,
        ASPIRATION_MIN_DEPTH as u8,
        TTEntryType::LowerBound,
        0,
        searcher.tt.generation,
    ));

    searcher.start_search(&move_gen, &zobrist, Some(Arc::new(AtomicBool::new(true))));

    let entry = searcher.tt.probe(pos.zhash).unwrap();
    assert_eq!(entry.depth(), ASPIRATION_MIN_DEPTH as u8);
    assert!(entry.bound_type() == TTEntryType::LowerBound);
    assert_eq!(entry.score, super::MATE_EVAL - 1);
    assert_eq!(searcher.collect_best_move(), Some(mate));
    assert_eq!(searcher.collect_ponder_move(), None);
    assert_eq!(
        searcher.search_data[0].completed_depth,
        ASPIRATION_MIN_DEPTH - 1
    );
    assert_eq!(searcher.search_data[0].completed_score(), Some(0));
}

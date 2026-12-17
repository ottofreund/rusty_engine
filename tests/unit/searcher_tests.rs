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
fn timed_search_polls_hard_limit_every_256_nodes() {
    let control = SearchControl::new(Some(0), Some(0), None);
    assert!(control.time_expired());
    assert!(!control.should_stop(255));
    assert!(control.should_stop(256));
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

#[test]
fn quiescence_distinguishes_stalemate_from_a_quiet_pawn_push() {
    let move_gen = MoveGen::init();
    let zobrist = Zobrist::default();
    let control = SearchControl::new(None, None, None);
    for (fen, stalemate) in [
        ("7k/5K2/6Q1/8/8/8/8/8 b - - 0 1", true),
        ("7k/p4K2/6Q1/8/8/8/8/8 b - - 0 1", false),
    ] {
        let mut pos = Position::from(fen, &move_gen, &zobrist).unwrap();
        assert_eq!(pos.in_stalemate(), stalemate);
        assert!(pos
            .legal_search_moves()
            .iter()
            .all(|&mov| !_move::is_eating(mov)));
        // At the horizon the generator omits the pawn push.
        pos.move_arr_idx[1] = 0;
        let mut nnue = Nnue::embedded(&pos.board);
        let stand_pat = nnue.get_output(pos.board.turn) as i16;
        assert!(stand_pat < 0);
        let mut data = crate::search::search_data::SearchData::new(&pos);
        let score = Searcher::quiescence(
            1,
            super::ALPHA_INIT,
            super::BETA_INIT,
            true,
            None,
            &mut pos,
            &mut nnue,
            &mut data,
            &move_gen,
            &zobrist,
            &control,
            &mut Default::default(),
        );
        assert_eq!(score, if stalemate { 0 } else { stand_pat });
    }
}

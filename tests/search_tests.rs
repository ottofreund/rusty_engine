mod common;

use crate::common::MULTITHREADED;
use common::TestEngine;
use rusty_engine::{
    repr::_move::{self, NULL_MOVE},
    repr::position::Position,
    search::{
        search_config::SearchMode,
        search_data::{get_triang_pv_ply_idx_table, TRIANG_PV_TABLE_SIZE},
        searcher::{Searcher, MAX_SEARCH_DEPTH},
        tt::{TTEntry, TTEntryType, TranspositionTable},
        MATE_EVAL,
    },
    utils::{fen_tool::DEFAULT_FEN, zobrist::Zobrist},
};
use std::sync::{
    atomic::{AtomicBool, Ordering::Relaxed},
    Arc,
};

const MATE_IN_ONE_FEN: &str = "7k/8/5KQ1/8/8/8/8/8 w - - 0 1";
const QUIET_MATERIAL_DISADVANTAGE_FEN: &str = "6qk/8/8/8/8/8/8/K7 w - - 0 1";
const FORCED_INSUFFICIENT_MATERIAL_CAPTURE_FEN: &str = "5b2/8/8/8/8/1k6/8/Kr6 w - - 0 1";
// At the stop check, the interrupted iteration has a longer PV than the last completed one.
const CANCEL_TEST_FEN: &str = "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1";
const NNUE_STOP_CHECK_INTERVAL_NODES: u64 = 256;
const CANCEL_TEST_DEPTH: usize = 9;

fn search_static_depth(engine: &TestEngine, fen: &str, depth: usize, quiescence: bool) -> Searcher {
    let pos = engine.position(fen);
    let mut searcher = Searcher::from(&pos, MULTITHREADED);
    searcher.search_config.search_mode = SearchMode::StaticDepth(depth);
    searcher.search_config.quiescence = quiescence;
    searcher.start_search(&engine.move_gen, &engine.zobrist, None);
    searcher
}

fn root_pv(searcher: &Searcher) -> Vec<u32> {
    let search_data = &searcher.search_data[0];
    let root_end = search_data.pv_ply_indices[1];

    search_data.pv[..root_end]
        .iter()
        .copied()
        .take_while(|mov| *mov != NULL_MOVE)
        .collect()
}

fn assert_legal_pv(engine: &TestEngine, start: &Position, pv: &[u32]) {
    let mut replay = start.clone();

    for mov in pv {
        assert!(
            replay
                .legal_search_moves()
                .iter()
                .any(|&legal_move| _move::move_eq(legal_move, *mov)),
            "illegal PV move {}",
            _move::to_string(*mov, true)
        );
        engine.make_search_move(&mut replay, *mov);
    }
}

#[test]
fn reverse_futility_prunes_before_the_fifty_move_safeguard() {
    let engine = TestEngine::new();
    for (clock, searched) in [(88, false), (89, true)] {
        let fen = format!("4k3/8/8/8/8/8/q7/R3K3 w - - {clock} 1");
        let searcher = search_static_depth(&engine, &fen, 2, true);
        // Rxa2 sets alpha, then Kf1 gives Black a static score well above beta.
        let child = engine.position(&format!("4k3/8/8/8/8/8/q7/R4K2 b - - {} 1", clock + 1));
        let key = Zobrist::zkey50_adjusted(child.zhash, child.board.half_move_clock);
        assert_eq!(
            searcher.tt.probe(key).is_some_and(|entry| entry.depth() == 1),
            searched,
            "half-move clock {}",
            child.board.half_move_clock
        );
    }
}

#[test]
fn razor_probe_searches_captures_and_skips_quiet_moves() {
    let engine = TestEngine::new();
    // The high half-move clock lets the search reach the razor probe.
    let start = engine.position("4k3/8/8/8/8/8/q7/R3K3 w - - 89 1");
    let find_move = |pos: &Position, name| {
        pos.legal_search_moves()
            .iter()
            .copied()
            .find(|&mov| _move::to_string(mov, true) == name)
            .unwrap()
    };
    let first_move = find_move(&start, "a1a2");
    let second_move = find_move(&start, "e1f1");
    let mut child = start.clone();
    engine.make_search_move(&mut child, second_move);
    let key = |pos: &Position| Zobrist::zkey50_adjusted(pos.zhash, pos.board.half_move_clock);

    for (reply, capture) in [("a2b2", None), ("a2a6", Some("a1a6"))] {
        let mut searcher = Searcher::from(&start, MULTITHREADED);
        searcher.search_config.search_mode = SearchMode::StaticDepth(3);
        // Search Rxa2 first to set alpha, then force the queen reply after Kf1.
        searcher.search_data[0].completed_depth = 2;
        searcher.search_data[0].pv[0] = first_move;
        let reply = find_move(&child, reply);
        for (pos, mov) in [(&start, second_move), (&child, reply)] {
            searcher.tt.store(TTEntry::new_packed(
                key(pos),
                mov,
                0,
                TTEntryType::UpperBound,
                0,
                searcher.tt.generation,
            ));
        }
        let mut grandchild = child.clone();
        engine.make_search_move(&mut grandchild, reply);

        searcher.start_search(&engine.move_gen, &engine.zobrist, None);

        assert_eq!(
            searcher.positions[0].search_move_bounds(),
            start.search_move_bounds()
        );
        let entry = searcher.tt.probe(key(&grandchild));
        if let Some(capture) = capture {
            let entry = entry.expect("the tactical reply should reach the full search");
            assert_eq!(entry.depth(), 1);
            assert!(_move::move_eq(
                entry.best_move,
                find_move(&grandchild, capture)
            ));
        } else {
            assert!(entry.is_none(), "the quiet position should prune without searching moves");
            assert!(_move::move_eq(
                searcher.tt.probe(key(&child)).unwrap().best_move,
                reply
            ));
        }
    }
}

#[test]
fn depth_one_futility_searches_late_quiet_mate() {
    let engine = TestEngine::new();
    let start = engine.position("4r2k/p7/5KQ1/8/8/8/8/8 b - - 0 1");
    let find_move = |pos: &Position, name| {
        pos.legal_search_moves()
            .iter()
            .copied()
            .find(|&mov| _move::to_string(mov, true) == name)
            .unwrap()
    };
    let first_root_move = find_move(&start, "e8e7");
    let second_root_move = find_move(&start, "e8b8");
    let mut child = start.clone();
    engine.make_search_move(&mut child, second_root_move);
    let key = Zobrist::zkey50_adjusted(child.zhash, child.board.half_move_clock);
    let first_reply = find_move(&child, "g6f7");
    let quiet_sibling = find_move(&child, "g6f5");
    let mate = find_move(&child, "g6g7");

    for quiescence in [false, true] {
        let mut searcher = Searcher::from(&start, MULTITHREADED);
        searcher.search_config.search_mode = SearchMode::StaticDepth(2);
        searcher.search_config.quiescence = quiescence;
        let data = &mut searcher.search_data[0];
        data.completed_depth = 1;
        data.pv[0] = first_root_move;
        // Rook on e7 can be captured, setting alpha for the e8b8 null-window search.
        for (side, mov, bonus) in [
            (start.board.turn, second_root_move, 200),
            (child.board.turn, quiet_sibling, 200),
            (child.board.turn, mate, 100),
        ] {
            data.update_history_entry(
                side,
                _move::get_init(mov),
                _move::get_target(mov),
                bonus,
            );
        }
        searcher.tt.store(TTEntry::new_packed(
            key,
            first_reply,
            0,
            TTEntryType::UpperBound,
            0,
            searcher.tt.generation,
        ));

        searcher.start_search(&engine.move_gen, &engine.zobrist, None);

        let entry = searcher.tt.probe(key).expect("missing non-PV child TT entry");
        assert_eq!(entry.best_move, mate, "quiescence={quiescence}");
        assert!(entry.bound_type() == TTEntryType::LowerBound);
        assert_eq!(
            TranspositionTable::score_from_tt(entry.score, 1),
            MATE_EVAL - 2
        );
    }
}

#[test]
fn depth_one_pv_futility_preserves_alpha_improvement() {
    let engine = TestEngine::new();
    let fen = "r3k2r/Pppp1ppp/1b3nbN/nP6/BBP1P3/q4N2/Pp1P2PP/R2Q1RK1 w kq - 0 1";
    let searcher = search_static_depth(&engine, fen, 4, true);

    // After g1h1 a3b4 a1b1, g7h6 raises alpha despite later quiet moves being pruned.
    let child = engine.position("r3k2r/Pppp1ppp/1b3nbN/nP6/BqP1P3/5N2/Pp1P2PP/1R1Q1R1K b kq - 1 1");
    let key = Zobrist::zkey50_adjusted(child.zhash, child.board.half_move_clock);
    let entry = searcher.tt.probe(key).expect("missing PV child TT entry");
    assert!(entry.bound_type() == TTEntryType::Exact);
    assert_eq!(_move::to_string(entry.best_move, true), "g7h6");
    assert_eq!(TranspositionTable::score_from_tt(entry.score, 3), 605);
}

#[test]
fn static_depth_quiescence_rejects_poisoned_capture() {
    let engine = TestEngine::new();
    let fen = "4k3/8/5p2/4p3/3Q4/8/8/4K3 w - - 0 1";

    let without_quiescence = search_static_depth(&engine, fen, 1, false);
    let with_quiescence = search_static_depth(&engine, fen, 1, true);
    let poisoned_capture = "d4e5";

    assert_eq!(
        _move::to_string(without_quiescence.collect_best_move().unwrap(), true),
        poisoned_capture
    );
    assert_ne!(
        _move::to_string(with_quiescence.collect_best_move().unwrap(), true),
        poisoned_capture
    );
    assert!(
        with_quiescence.search_data[0].cumul_positions_searched
            > without_quiescence.search_data[0].cumul_positions_searched
    );
}

#[test]
fn static_depth_scores_quiet_horizon_with_and_without_quiescence() {
    let engine = TestEngine::new();

    for quiescence in [false, true] {
        let searcher = search_static_depth(&engine, QUIET_MATERIAL_DISADVANTAGE_FEN, 1, quiescence);
        let root_hash = searcher.positions[0].zhash;
        let root_score = searcher
            .tt
            .probe(root_hash)
            .expect("completed root search should be stored in the TT")
            .score;

        assert!(
            root_score < 0,
            "quiet losing horizon scored {root_score} with quiescence={quiescence}"
        );
    }
}

#[test]
fn static_depth_scores_fifty_move_draw_at_quiet_horizon() {
    let engine = TestEngine::new();
    let fen = "7k/8/8/8/8/8/8/KR6 w - - 99 1";

    for quiescence in [false, true] {
        let searcher = search_static_depth(&engine, fen, 1, quiescence);
        let root = &searcher.positions[0];
        let key = Zobrist::zkey50_adjusted(root.zhash, root.board.half_move_clock);
        let entry = searcher.tt.probe(key).expect("missing root TT entry");
        assert_eq!(entry.score, 0, "quiescence={quiescence}");
    }
}

#[test]
fn forced_capture_ends_search_on_insufficient_material() {
    let engine = TestEngine::new();
    let fen = FORCED_INSUFFICIENT_MATERIAL_CAPTURE_FEN;
    let pos = engine.position(fen);
    let [capture] = pos.legal_search_moves() else {
        panic!("expected one legal move");
    };
    assert!(_move::is_eating(*capture));

    for depth in [1, 2] {
        for quiescence in [false, true] {
            let searcher = search_static_depth(&engine, fen, depth, quiescence);
            let entry = searcher.tt.probe(pos.zhash).expect("missing root TT entry");
            let context = format!("depth={depth}, quiescence={quiescence}");
            assert_eq!(entry.score, 0, "{context}");
            let pv = root_pv(&searcher);
            assert_eq!(pv.len(), 1, "{context}");
            assert!(_move::move_eq(pv[0], *capture), "{context}");
            if depth == 1 {
                assert_ne!(pv[0], *capture, "SEE result was cleared: {context}");
            }
            assert_eq!(
                searcher.search_data[0].cumul_positions_searched,
                2 * depth as u64,
                "{context}"
            );
        }
    }
}

#[test]
fn insufficient_material_root_selects_a_legal_move_after_sync() {
    let engine = TestEngine::new();
    let fen = FORCED_INSUFFICIENT_MATERIAL_CAPTURE_FEN;
    let mut pos = engine.position(fen);
    let mut searcher = search_static_depth(&engine, fen, 3, true);
    let capture = searcher.collect_best_move().expect("forced capture");
    engine.make_search_move(&mut pos, capture);
    searcher.sync_new_move(&pos, Some(capture));

    searcher.search_config.search_mode = SearchMode::StaticDepth(2);
    searcher.start_search(&engine.move_gen, &engine.zobrist, None);

    let best_move = searcher.collect_best_move().expect("drawn root has moves");
    let pv = root_pv(&searcher);
    assert_eq!(pv, [best_move]);
    assert_legal_pv(&engine, &pos, &pv);
    assert_eq!(searcher.tt.probe(pos.zhash).unwrap().score, 0);
}

#[test]
fn static_depth_quiescence_preserves_nominal_pv_length() {
    let engine = TestEngine::new();

    for depth in [1, 2, 3] {
        let searcher = search_static_depth(&engine, DEFAULT_FEN, depth, true);
        let pv = root_pv(&searcher);

        assert_eq!(pv.len(), depth);
        assert_eq!(searcher.search_data[0].pv_ply_indices[1], depth);
    }
}

#[test]
fn static_depth_pv_is_legal_with_and_without_quiescence() {
    let engine = TestEngine::new();

    for depth in [1, 2, 3] {
        for quiescence in [false, true] {
            let start = engine.position(DEFAULT_FEN);
            let searcher = search_static_depth(&engine, DEFAULT_FEN, depth, quiescence);
            let pv = root_pv(&searcher);

            assert_eq!(pv.len(), depth);
            assert_legal_pv(&engine, &start, &pv);
        }
    }
}

#[test]
fn static_depth_updates_quiet_history() {
    let engine = TestEngine::new();
    let searcher = search_static_depth(&engine, DEFAULT_FEN, 3, false);

    assert!(
        searcher.search_data[0]
            .history_table
            .iter()
            .any(|entry| *entry != 0),
        "expected static-depth beta cutoffs to update quiet-move history"
    );
}

#[test]
fn root_search_ages_history_once_toward_zero() {
    let engine = TestEngine::new();
    let pos = engine.position(DEFAULT_FEN);
    let mut searcher = Searcher::from(&pos, MULTITHREADED);

    searcher.search_data[0].history_table[0] = 100;
    searcher.search_data[0].history_table[1] = -100;
    searcher.search_data[0].history_table[2] = 1;
    searcher.search_data[0].history_table[3] = -1;
    searcher.search_config.search_mode = SearchMode::StaticDepth(0);

    searcher.start_search(&engine.move_gen, &engine.zobrist, None);

    assert_eq!(searcher.search_data[0].history_table[0], 75);
    assert_eq!(searcher.search_data[0].history_table[1], -75);
    assert_eq!(searcher.search_data[0].history_table[2], 0);
    assert_eq!(searcher.search_data[0].history_table[3], 0);

    searcher.start_search(&engine.move_gen, &engine.zobrist, None);

    assert_eq!(searcher.search_data[0].history_table[0], 56);
    assert_eq!(searcher.search_data[0].history_table[1], -56);
}

#[test]
fn timed_root_search_ages_history() {
    let engine = TestEngine::new();
    let pos = engine.position(DEFAULT_FEN);
    let mut searcher = Searcher::from(&pos, MULTITHREADED);
    let impossible_move_entry = 63 * 64 + 63;

    searcher.search_data[0].history_table[impossible_move_entry] = 100;
    searcher.search_config.search_mode = SearchMode::StaticTime(0);

    searcher.start_search(&engine.move_gen, &engine.zobrist, None);

    assert_eq!(
        searcher.search_data[0].history_table[impossible_move_entry],
        75
    );
}

#[test]
fn mate_in_one_terminates_static_root_pv() {
    let engine = TestEngine::new();
    let start = engine.position(MATE_IN_ONE_FEN);
    let move_source = start.clone();
    let seeded_non_mate = move_source
        .legal_search_moves()
        .iter()
        .copied()
        .find(|mov| {
            let mut child = start.clone();
            child.make_move(*mov, false, false, false, &engine.move_gen, &engine.zobrist);
            !child.legal_search_moves().is_empty()
        })
        .expect("position has a non-mating move");

    let mut searcher = Searcher::from(&start, MULTITHREADED);
    searcher.search_config.search_mode = SearchMode::StaticDepth(2);
    searcher.search_config.quiescence = false;
    searcher.search_data[0].pv[0] = seeded_non_mate;
    searcher.start_search(&engine.move_gen, &engine.zobrist, None);
    let pv = root_pv(&searcher);

    assert_eq!(pv.len(), 1);
    assert_ne!(pv[0], seeded_non_mate);
    assert_eq!(searcher.search_data[0].pv[1], NULL_MOVE);
    assert_eq!(searcher.search_data[0].completed_depth, 2);
    assert_legal_pv(&engine, &start, &pv);

    let nodes = searcher.search_data[0].cumul_positions_searched;
    for depth in [2, 1] {
        searcher.search_config.search_mode = SearchMode::StaticDepth(depth);
        searcher.start_search(&engine.move_gen, &engine.zobrist, None);
        assert_eq!(searcher.search_data[0].cumul_positions_searched, nodes);
        assert_eq!(searcher.search_data[0].completed_depth, 2);
        assert_eq!(root_pv(&searcher), pv);
    }

    let mut result = start;
    result.make_move(
        pv[0],
        false,
        false,
        false,
        &engine.move_gen,
        &engine.zobrist,
    );
    assert!(
        result.in_checkmate(),
        "expected mate-in-one, got {}",
        _move::to_string(pv[0], true)
    );
}

#[test]
fn consecutive_static_search_syncs_exact_pv_tail() {
    let engine = TestEngine::new();
    let mut pos = engine.position(DEFAULT_FEN);
    let mut searcher = Searcher::from(&pos, MULTITHREADED);
    searcher.search_config.search_mode = SearchMode::StaticDepth(3);
    searcher.search_config.quiescence = false;

    for _ in 0..2 {
        searcher.start_search(&engine.move_gen, &engine.zobrist, None);
        let before = root_pv(&searcher);

        assert_eq!(before.len(), 3);
        assert_legal_pv(&engine, &pos, &before);

        let best_move = before[0];
        pos.make_move(
            best_move,
            false,
            false,
            false,
            &engine.move_gen,
            &engine.zobrist,
        );
        searcher.sync_new_move(&pos, Some(best_move));

        assert_eq!(root_pv(&searcher), before[1..]);
        assert_eq!(searcher.collect_best_move(), before.get(1).copied());
        assert_eq!(searcher.search_data[0].completed_depth, 2);
    }
}

#[test]
fn timed_search_gracefully_handles_abort_and_uses_incomplete_search_when_possible() {
    let engine = TestEngine::new();
    let start = engine.position(DEFAULT_FEN);
    let mut searcher = Searcher::from(&start, MULTITHREADED);
    searcher.search_config.quiescence = false;
    searcher.search_config.search_mode = SearchMode::StaticDepth(3);
    searcher.start_search(&engine.move_gen, &engine.zobrist, None);

    let completed = root_pv(&searcher);
    assert_eq!(completed.len(), 3);
    assert_legal_pv(&engine, &start, &completed);

    searcher.search_config.search_mode = SearchMode::StaticTime(0);
    searcher.start_search(&engine.move_gen, &engine.zobrist, None);

    assert_legal_pv(&engine, &start, &root_pv(&searcher));
    assert_legal_pv(&engine, &start, &completed);
}

#[test]
fn interrupted_timed_depth_keeps_completed_pv() {
    let engine = TestEngine::new();
    let mut searcher = search_static_depth(&engine, DEFAULT_FEN, 3, false);
    let completed = root_pv(&searcher);
    let nodes = searcher.search_data[0].cumul_positions_searched;

    searcher.search_config.search_mode = SearchMode::StaticTime(60_000);
    searcher.start_search(
        &engine.move_gen,
        &engine.zobrist,
        Some(Arc::new(AtomicBool::new(true))),
    );

    assert_eq!(searcher.search_data[0].completed_depth, 3);
    assert_eq!(searcher.search_data[0].cumul_positions_searched - nodes, 256);
    assert_eq!(root_pv(&searcher), completed);
}

#[test]
fn soft_nodes_returns_the_iteration_that_reaches_the_budget() {
    let engine = TestEngine::new();
    let start = engine.position(DEFAULT_FEN);
    let search = |mode| {
        let mut searcher = Searcher::from(&start, MULTITHREADED);
        searcher.search_config.search_mode = mode;
        searcher.start_search(&engine.move_gen, &engine.zobrist, None);
        let data = &searcher.search_data[0];
        (
            data.completed_depth,
            data.cumul_positions_searched,
            searcher.collect_best_move().unwrap(),
            data.completed_score().unwrap(),
        )
    };
    let one = search(SearchMode::StaticDepth(1));
    let two = search(SearchMode::StaticDepth(2));
    let depth_one_nodes = one.1;
    assert!(two.1 > depth_one_nodes);
    for (budget, expected) in [(1, one), (depth_one_nodes, one), (depth_one_nodes + 1, two)] {
        assert_eq!(search(SearchMode::SoftNodes(budget)), expected);
    }
}

#[test]
fn soft_nodes_restarts_at_depth_one_after_playing_the_best_move() {
    let engine = TestEngine::new();
    let mut searcher = search_static_depth(&engine, DEFAULT_FEN, 4, true);
    let mut pos = engine.position(DEFAULT_FEN);
    let mov = searcher.collect_best_move().unwrap();
    engine.make_search_move(&mut pos, mov);
    searcher.sync_new_move(&pos, Some(mov));
    assert!(searcher.search_data[0].completed_depth > 0);

    searcher.search_config.search_mode = SearchMode::SoftNodes(1);
    searcher.start_search(&engine.move_gen, &engine.zobrist, None);

    assert_eq!(searcher.search_data[0].completed_depth, 1);
    assert_legal_pv(&engine, &pos, &[searcher.collect_best_move().unwrap()]);
    assert!(searcher.search_data[0].completed_score().is_some());
}

#[test]
fn soft_nodes_gives_each_self_play_move_a_fresh_budget() {
    let engine = TestEngine::new();
    let reply_nodes = |mode| {
        let mut searcher = search_static_depth(&engine, DEFAULT_FEN, 1, true);
        let mut pos = engine.position(DEFAULT_FEN);
        let mov = searcher.collect_best_move().unwrap();
        engine.make_search_move(&mut pos, mov);
        searcher.sync_new_move(&pos, Some(mov));
        let before = searcher.search_data[0].cumul_positions_searched;
        searcher.search_config.search_mode = mode;
        searcher.start_search(&engine.move_gen, &engine.zobrist, None);
        searcher.search_data[0].cumul_positions_searched - before
    };
    let budget = reply_nodes(SearchMode::StaticDepth(1)) + 1;
    assert!(reply_nodes(SearchMode::SoftNodes(budget)) >= budget);
}

#[test]
fn clock_search_respects_zero_soft_and_hard_budgets() {
    let engine = TestEngine::new();
    let start = engine.position(DEFAULT_FEN);
    for (hard_ms, expected_depth) in [(0, 0), (60_000, 1)] {
        let mut searcher = Searcher::from(&start, MULTITHREADED);
        searcher.search_config.search_mode = SearchMode::Clock { soft_ms: 0, hard_ms };
        searcher.start_search(&engine.move_gen, &engine.zobrist, None);

        assert_eq!(searcher.search_data[0].completed_depth, expected_depth);
        let pv = root_pv(&searcher);
        assert_eq!(pv.len(), 1);
        assert_legal_pv(&engine, &start, &pv);
    }
}

#[test]
fn static_depth_observes_preset_kill_switch_at_poll_interval() {
    let engine = TestEngine::new();
    let start = engine.position(CANCEL_TEST_FEN);
    let mut killed = Searcher::from(&start, MULTITHREADED);
    killed.search_config.search_mode = SearchMode::StaticDepth(CANCEL_TEST_DEPTH);
    killed.search_config.log_diagnostics = false;
    killed.search_config.log_uci_diagnostics = true;
    let kill_switch = Arc::new(AtomicBool::new(true));

    killed.start_search(&engine.move_gen, &engine.zobrist, Some(kill_switch.clone()));

    let interrupted_depth = killed.search_data[0].pv_ply_indices[1];
    assert!((1..=CANCEL_TEST_DEPTH).contains(&interrupted_depth));
    assert_eq!(killed.search_data[0].completed_depth, interrupted_depth - 1);

    if interrupted_depth == CANCEL_TEST_DEPTH {
        panic!("Search is too fast to test kill switch; need to increase CANCEL_TEST_DEPTH");
    }

    let mut completed = Searcher::from(&start, MULTITHREADED);
    completed.search_config.search_mode = SearchMode::StaticDepth(interrupted_depth - 1);
    completed.search_config.log_diagnostics = false;
    completed.search_config.log_uci_diagnostics = false;
    completed.start_search(&engine.move_gen, &engine.zobrist, None);

    let killed_data = &killed.search_data[0];
    let completed_nodes = completed.search_data[0].cumul_positions_searched;
    assert_eq!(
        killed_data
            .cumul_positions_searched
            .checked_sub(completed_nodes),
        Some(NNUE_STOP_CHECK_INTERVAL_NODES)
    );
    assert!(kill_switch.load(Relaxed));
    assert_eq!(killed_data.positions_searched, 0);
    assert_eq!(killed_data.ab_cutoffs, 0);
    assert_eq!(killed_data.stand_pat_cutoffs, 0);
    assert_eq!(killed_data.sel_depth, 0);
    assert_eq!(killed_data.board_hash_history, vec![start.zhash]);
    assert!(killed.positions[0].board.eq(&start.board, &engine.move_gen));

    let pv = root_pv(&killed);
    assert!(!pv.is_empty());
    assert!(pv.len() > killed.search_data[0].completed_depth);
    assert_legal_pv(&engine, &start, &pv);

    // Repeated cancellations may complete more work using the TT, but the
    // interrupted iteration must always be retried before it counts as complete.
    for _ in 0..2 {
        let interrupted_depth = killed.search_data[0].pv_ply_indices[1];
        let nodes = killed.search_data[0].cumul_positions_searched;
        kill_switch.store(false, Relaxed);
        killed.search_config.search_mode = SearchMode::StaticDepth(interrupted_depth);
        killed.start_search(&engine.move_gen, &engine.zobrist, Some(kill_switch.clone()));
        assert!(killed.search_data[0].cumul_positions_searched > nodes);
        assert_eq!(killed.search_data[0].completed_depth, interrupted_depth);
        assert_legal_pv(&engine, &start, &root_pv(&killed));

        kill_switch.store(true, Relaxed);
        killed.search_config.search_mode = SearchMode::StaticDepth(CANCEL_TEST_DEPTH);
        killed.start_search(&engine.move_gen, &engine.zobrist, Some(kill_switch.clone()));
        assert!(killed.search_data[0].completed_depth < CANCEL_TEST_DEPTH);
        assert_eq!(
            killed.search_data[0].completed_depth + 1,
            killed.search_data[0].pv_ply_indices[1]
        );
        assert_legal_pv(&engine, &start, &root_pv(&killed));
    }
}

#[test]
fn abort_before_first_root_move_restores_prior_pv() {
    let engine = TestEngine::new();
    let mut searcher = search_static_depth(&engine, DEFAULT_FEN, 3, false);
    let prior_pv = root_pv(&searcher);
    let best_move = searcher.collect_best_move();
    let ponder_move = searcher.collect_ponder_move();

    // Put the next polling boundary at the first child, before a root move can
    // finish. This exercises fallback without relying on machine speed.
    searcher.search_data[0].positions_searched = NNUE_STOP_CHECK_INTERVAL_NODES - 1;
    searcher.search_config.search_mode = SearchMode::StaticDepth(4);
    searcher.start_search(
        &engine.move_gen,
        &engine.zobrist,
        Some(Arc::new(AtomicBool::new(true))),
    );

    assert_eq!(searcher.search_data[0].completed_depth, 3);
    assert_eq!(searcher.search_data[0].pv_ply_indices[1], 4);
    assert_eq!(root_pv(&searcher), prior_pv);
    assert_eq!(searcher.collect_best_move(), best_move);
    assert_eq!(searcher.collect_ponder_move(), ponder_move);

    let mut pos = engine.position(DEFAULT_FEN);
    engine.make_search_move(&mut pos, prior_pv[0]);
    searcher.sync_new_move(&pos, Some(prior_pv[0]));
    assert_eq!(root_pv(&searcher), prior_pv[1..]);
    assert_eq!(searcher.search_data[0].completed_depth, 2);
}

#[test]
fn sync_after_interruption_preserves_completed_work_and_retries_unfinished_depth() {
    let engine = TestEngine::new();
    let mut pos = engine.position(CANCEL_TEST_FEN);
    let mut searcher = Searcher::from(&pos, MULTITHREADED);
    searcher.search_config.search_mode = SearchMode::StaticDepth(CANCEL_TEST_DEPTH);
    searcher.start_search(
        &engine.move_gen,
        &engine.zobrist,
        Some(Arc::new(AtomicBool::new(true))),
    );
    let pv = root_pv(&searcher);
    let interrupted_depth = searcher.search_data[0].pv_ply_indices[1];
    assert!(pv.len() > 2);
    assert_eq!(
        searcher.search_data[0].completed_depth,
        interrupted_depth - 1
    );

    for synced_moves in 1..=2 {
        let mov = pv[synced_moves - 1];
        engine.make_search_move(&mut pos, mov);
        searcher.sync_new_move(&pos, Some(mov));
        assert_eq!(
            searcher.search_data[0].completed_depth,
            interrupted_depth - 1 - synced_moves
        );
        assert_eq!(root_pv(&searcher), pv[synced_moves..]);
        assert_legal_pv(&engine, &pos, &root_pv(&searcher));
    }

    // Completed work remains reusable even though a deeper iteration was aborted.
    let completed_depth = searcher.search_data[0].completed_depth;
    let nodes = searcher.search_data[0].cumul_positions_searched;
    searcher.search_config.search_mode = SearchMode::StaticDepth(completed_depth);
    searcher.start_search(&engine.move_gen, &engine.zobrist, None);
    assert_eq!(searcher.search_data[0].cumul_positions_searched, nodes);
    assert_eq!(searcher.search_data[0].completed_depth, completed_depth);

    // The longer retained PV must not certify the unfinished depth after sync.
    let target_depth = interrupted_depth - 2;
    assert_eq!(root_pv(&searcher).len(), target_depth);
    searcher.search_config.search_mode = SearchMode::StaticDepth(target_depth);
    searcher.start_search(&engine.move_gen, &engine.zobrist, None);
    assert!(searcher.search_data[0].cumul_positions_searched > nodes);
    assert_eq!(searcher.search_data[0].completed_depth, target_depth);
    assert_legal_pv(&engine, &pos, &root_pv(&searcher));

    // Synchronization also preserves completion after a successful retry.
    let best_move = searcher.collect_best_move().unwrap();
    engine.make_search_move(&mut pos, best_move);
    searcher.sync_new_move(&pos, Some(best_move));
    assert_eq!(searcher.search_data[0].completed_depth, target_depth - 1);
}

#[test]
fn divergent_sync_clears_completed_depth_and_pv() {
    let engine = TestEngine::new();
    let mut pos = engine.position(DEFAULT_FEN);
    let mut searcher = search_static_depth(&engine, DEFAULT_FEN, 3, false);
    let other_move = pos
        .legal_search_moves()
        .iter()
        .copied()
        .find(|mov| Some(*mov) != searcher.collect_best_move())
        .unwrap();
    engine.make_search_move(&mut pos, other_move);
    searcher.sync_new_move(&pos, Some(other_move));

    assert_eq!(searcher.search_data[0].completed_depth, 0);
    assert!(root_pv(&searcher).is_empty());
}

#[test]
fn import_and_reset_clear_completion_state() {
    let engine = TestEngine::new();
    let pos = engine.position(DEFAULT_FEN);
    let mut searcher = Searcher::from(&pos, MULTITHREADED);
    assert_eq!(searcher.search_data[0].completed_depth, 0);

    for interrupted in [false, true] {
        for import in [false, true] {
            searcher.search_config.quiescence = false;
            searcher.search_config.search_mode =
                SearchMode::StaticDepth(if interrupted { CANCEL_TEST_DEPTH } else { 3 });
            searcher.start_search(
                &engine.move_gen,
                &engine.zobrist,
                Some(Arc::new(AtomicBool::new(interrupted))),
            );
            assert!(searcher.search_data[0].completed_depth > 0);
            if import {
                searcher.import_position(&pos, Some(vec![pos.zhash]));
            } else {
                searcher.reset();
            }
            assert_eq!(searcher.search_data[0].completed_depth, 0);
            assert!(root_pv(&searcher).is_empty());

            // A fresh search establishes reusable completed work.
            searcher.search_config.search_mode = SearchMode::StaticDepth(3);
            searcher.start_search(&engine.move_gen, &engine.zobrist, None);
            let best_move = searcher.collect_best_move().unwrap();
            let mut next = pos.clone();
            engine.make_search_move(&mut next, best_move);
            searcher.sync_new_move(&next, Some(best_move));
            assert_eq!(searcher.search_data[0].completed_depth, 2);
            searcher.import_position(&pos, None);
        }
    }
}

#[test]
fn static_depth_inactive_kill_switch_matches_no_switch() {
    let engine = TestEngine::new();
    let start = engine.position(DEFAULT_FEN);
    let mut without_switch = Searcher::from(&start, MULTITHREADED);
    without_switch.search_config.search_mode = SearchMode::StaticDepth(5);
    without_switch.search_config.quiescence = false;
    without_switch.search_config.log_uci_diagnostics = false;

    let mut with_switch = Searcher::from(&start, MULTITHREADED);
    with_switch.search_config.search_mode = SearchMode::StaticDepth(5);
    with_switch.search_config.quiescence = false;
    with_switch.search_config.log_uci_diagnostics = false;
    let kill_switch = Arc::new(AtomicBool::new(false));

    without_switch.start_search(&engine.move_gen, &engine.zobrist, None);
    with_switch.start_search(&engine.move_gen, &engine.zobrist, Some(kill_switch.clone()));

    let without_data = &without_switch.search_data[0];
    let with_data = &with_switch.search_data[0];
    assert!(!kill_switch.load(Relaxed));
    assert_eq!(root_pv(&with_switch), root_pv(&without_switch));
    assert_eq!(
        with_switch.collect_best_move(),
        without_switch.collect_best_move()
    );
    assert_eq!(
        with_switch.collect_ponder_move(),
        without_switch.collect_ponder_move()
    );
    assert_eq!(
        with_data.cumul_positions_searched,
        without_data.cumul_positions_searched
    );
    assert_eq!(with_data.pv, without_data.pv);
    assert_eq!(with_data.pv_ply_indices, without_data.pv_ply_indices);
    assert_eq!(with_data.history_table, without_data.history_table);
    assert_eq!(
        with_data.board_hash_history,
        without_data.board_hash_history
    );
    assert_eq!(with_data.positions_searched, 0);
    assert_eq!(without_data.positions_searched, 0);
}

#[test]
fn shallower_static_depth_reuses_deeper_completed_pv() {
    let engine = TestEngine::new();
    let start = engine.position(DEFAULT_FEN);
    let mut searcher = Searcher::from(&start, MULTITHREADED);
    searcher.search_config.quiescence = false;
    searcher.search_config.search_mode = SearchMode::StaticDepth(3);
    searcher.start_search(&engine.move_gen, &engine.zobrist, None);
    let deeper = root_pv(&searcher);
    let nodes = searcher.search_data[0].cumul_positions_searched;

    for depth in [3, 2] {
        searcher.search_config.search_mode = SearchMode::StaticDepth(depth);
        searcher.start_search(&engine.move_gen, &engine.zobrist, None);
        assert_eq!(root_pv(&searcher), deeper);
        assert_eq!(searcher.search_data[0].completed_depth, 3);
        assert_eq!(searcher.search_data[0].cumul_positions_searched, nodes);
    }
}

#[test]
fn triangular_pv_boundaries_cover_max_depth() {
    assert_eq!(get_triang_pv_ply_idx_table(1), vec![0, 1]);
    assert_eq!(get_triang_pv_ply_idx_table(2), vec![0, 2, 3]);

    let max_depth_indices = get_triang_pv_ply_idx_table(MAX_SEARCH_DEPTH);
    assert_eq!(max_depth_indices.len(), MAX_SEARCH_DEPTH + 1);
    assert_eq!(max_depth_indices[MAX_SEARCH_DEPTH], TRIANG_PV_TABLE_SIZE);
    assert_eq!(
        max_depth_indices[MAX_SEARCH_DEPTH - 1],
        TRIANG_PV_TABLE_SIZE - 1
    );
}

#[test]
#[should_panic(expected = "exceeds MAX_SEARCH_DEPTH")]
fn static_depth_rejects_depth_above_table_capacity() {
    let engine = TestEngine::new();
    let _ = search_static_depth(&engine, DEFAULT_FEN, MAX_SEARCH_DEPTH + 1, false);
}

#[test]
fn static_depth_zero_preserves_existing_pv() {
    let engine = TestEngine::new();
    let start = engine.position(DEFAULT_FEN);
    let mut searcher = Searcher::from(&start, MULTITHREADED);
    searcher.search_config.quiescence = false;
    searcher.search_config.search_mode = SearchMode::StaticDepth(2);
    searcher.start_search(&engine.move_gen, &engine.zobrist, None);
    let completed = root_pv(&searcher);

    searcher.search_config.search_mode = SearchMode::StaticDepth(0);
    searcher.start_search(&engine.move_gen, &engine.zobrist, None);

    assert_eq!(root_pv(&searcher), completed);
}

#[test]
fn quiet_king_moves_find_mate_in_two_against_a_lone_king() {
    let engine = TestEngine::new();
    for fen in [
        "7k/8/8/5K2/6Q1/8/8/8 w - - 0 1",
        "7k/8/5K2/8/8/8/8/4R3 w - - 0 1",
    ] {
        let searcher = search_static_depth(&engine, fen, 4, true);
        let pv = root_pv(&searcher);
        assert_eq!(searcher.search_data[0].completed_score(), Some(MATE_EVAL - 3));
        assert_eq!(pv.len(), 3);
        assert_legal_pv(&engine, &engine.position(fen), &pv);
    }
}

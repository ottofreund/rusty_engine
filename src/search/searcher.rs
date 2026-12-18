use std::{cmp::{max, min}, sync::{Arc, atomic::{AtomicBool, Ordering::Relaxed}}, time::{Duration, Instant}};

use crate::{
    nnue::nnue::Nnue,
    repr::{
        _move::{self, *}, board::Board, move_gen::MoveGen, position::Position,
    }, search::{
        search_config::*,
        search_data::{SearchData, get_triang_pv_ply_idx_table},
        see::PIECE_MATERIAL_VALUE,
        tt::{TTEntry, TTEntryType, TranspositionTable},
        MATE_BOUND, MATE_EVAL,
    }, utils::zobrist::Zobrist,
};

pub const MAX_SEARCH_DEPTH: usize = 50;
const THREAD_COUNT: usize = 4;
const STOP_CHECK_INTERVAL: u64 = 256;
const ALPHA_INIT: i16 = -i16::MAX;
const BETA_INIT: i16 = i16::MAX;
const EVAL_INIT: i16 = -i16::MAX;
const EVAL_QUIT: i16 = 31111;
const ASPIRATION_MIN_DEPTH: usize = 5;
const ASPIRATION_DELTA: i16 = 32;
const REVERSE_FUTILITY_MARGIN_PER_DEPTH: i16 = 80;

const PROMOTION_SCORE: i32 = 1_000;
const EATING_MULTIPLIER: i32 = 7;
const NON_CAPTURE_BONUS: i32 = 10_000;
const GOOD_CAPTURE_BONUS: i32 = 100_000;

struct SearchControl<'a> {
    soft_target: Option<Duration>,
    hard_limit: Option<(Instant, Duration)>,
    kill_switch: Option<&'a AtomicBool>,
}

impl<'a> SearchControl<'a> {
    fn new(
        soft_ms: Option<u64>,
        hard_ms: Option<u64>,
        kill_switch: Option<&'a AtomicBool>,
    ) -> Self {
        Self {
            soft_target: soft_ms.map(Duration::from_millis),
            hard_limit: hard_ms.map(|ms| (Instant::now(), Duration::from_millis(ms))),
            kill_switch,
        }
    }

    fn time_expired(&self) -> bool {
        self.hard_limit.is_some_and(|(start, limit)| start.elapsed() >= limit)
    }

    fn stop_requested(&self) -> bool {
        self.kill_switch.is_some_and(|kill_switch| kill_switch.load(Relaxed))
    }

    #[inline]
    fn should_stop(&self, positions_searched: u64) -> bool {
        positions_searched & (STOP_CHECK_INTERVAL - 1) == 0
            && positions_searched != 0
            && (self.time_expired() || self.stop_requested())
    }
}

/// After each iterative deepening depth, the soft target is adjusted based on stability
/// Basic idea: if score is not dropping and best move is repeating and/or found quickly (high node share), we spend less time, if chaotic, we spend more time
fn adjusted_soft_target(
    base_target: Duration,
    best_move_repeats: u32,
    best_move_node_share: f64,
    score_drop_cp: i32,
) -> Duration {
    const DISCOUNT_PER_REPEAT: f64 = 0.10;
    const MAX_STABILITY_DISCOUNT: f64 = 0.40;
    const MAX_NODE_SHARE_DISCOUNT: f64 = 0.50;
    const SCORE_DROP_FOR_DOUBLE_TIME_CP: i32 = 100;

    let stability_discount = (f64::from(best_move_repeats) * DISCOUNT_PER_REPEAT)
        .min(MAX_STABILITY_DISCOUNT);
    let node_share_discount = best_move_node_share * MAX_NODE_SHARE_DISCOUNT;
    let score_drop = score_drop_cp.clamp(0, SCORE_DROP_FOR_DOUBLE_TIME_CP);
    let score_multiplier = 1.0 + f64::from(score_drop) / f64::from(SCORE_DROP_FOR_DOUBLE_TIME_CP);

    let multiplier = (1.0 - stability_discount) * (1.0 - node_share_discount) * score_multiplier;
    base_target.mul_f64(multiplier)
}

fn should_start_next_depth(
    elapsed: Duration,
    previous_depth_time: Duration,
    soft_target: Duration,
    hard_limit: Duration,
) -> bool {
    if elapsed >= soft_target {
        return false;
    }
    if elapsed < soft_target.mul_f64(0.75) {
        return true;
    }

    let estimated_next_depth_time = previous_depth_time * 3;
    estimated_next_depth_time <= hard_limit.saturating_sub(elapsed)
}

pub struct Searcher {
    pub positions: Vec<Position>,
    pub search_data: Vec<SearchData>,
    pub multithreaded: bool,
    pub search_config: SearchConfig,
    pub tt: TranspositionTable,
    last_sync_deviates_from_pv: bool,
}

fn nnue_score(nnue: &mut Nnue, side_to_move: u32) -> i16 {
    let max_eval = i32::from(MATE_BOUND - 1);
    nnue.get_output(side_to_move).clamp(-max_eval, max_eval) as i16
}

//minimax with alpha beta pruning, ran by iterative deepening
//search heuristics in ordering of moves
impl Searcher {

    /// Between games reset
    pub fn reset(&mut self) {
        self.tt.clear();
        if self.multithreaded {
            for i in 0..THREAD_COUNT {
                self.search_data[i].reset();
            }
        } else {
            self.search_data[0].reset();
        }
        self.last_sync_deviates_from_pv = true;
    }

    pub fn import_position(&mut self, pos: &Position, board_hash_history: Option<Vec<u64>>) {
        if self.multithreaded {
            for i in 0..THREAD_COUNT {
                self.positions[i] = (*pos).clone();
                self.search_data[i] = if let Some(bhh) = &board_hash_history {
                    SearchData::with_board_hash_history(pos, bhh.clone())
                } else {
                    SearchData::new(pos)
                };
            }
        } else {
            self.positions[0] = (*pos).clone();
            if let Some(bhh) = &board_hash_history {
                self.search_data[0] = SearchData::with_board_hash_history(pos, bhh.clone());
            } else {
                self.search_data[0] = SearchData::new(pos);
            }
        }
        
        self.last_sync_deviates_from_pv = true;
    }

    ///Both engine moves and user moves are synced
    /// In UCI mov is not always defined, may be just position
    pub fn sync_new_move(&mut self, new_pos: &Position, mov: Option<u32>) {
        self.last_sync_deviates_from_pv = match self.collect_best_move() {
            Some(bm) if mov.is_some() => !move_eq(bm, mov.unwrap()),
            _ => true,
        };
        if self.search_config.log_diagnostics {
            println!(
                "last sync deviates from pv: {}",
                self.last_sync_deviates_from_pv
            );
        }
        let e: usize = if self.multithreaded { THREAD_COUNT } else { 1 };
        for i in 0..e {
            self.positions[i] = (*new_pos).clone();
            self.search_data[i].completed_score = None;
            if mov.is_some() && _move::is_unrepeatable(mov.unwrap()) {
                self.search_data[i].board_hash_history.clear();
            }
            self.search_data[i]
                .board_hash_history
                .push(new_pos.zhash);

            if self.last_sync_deviates_from_pv || self.search_data[i].pv_ply_indices.len() < 2 {
                self.search_data[i].pv.fill(NULL_MOVE);
                self.search_data[i].completed_depth = 0;
            } else {
                self.drop_pv_head(i);
                let search_data = &mut self.search_data[i];
                // A truncated PV can leave the new root without a move.
                search_data.completed_depth = if search_data.pv[0] == NULL_MOVE {
                    0
                } else {
                    search_data.completed_depth.saturating_sub(1)
                };
            }
        }
    }

    pub fn from(pos: &Position, multithreaded: bool) -> Searcher {
        let positions: Vec<Position>;
        let search_data: Vec<SearchData>;
        if multithreaded {
            positions = (0..THREAD_COUNT).map(|_| (*pos).clone()).collect();
            search_data = (0..THREAD_COUNT).map(|_| SearchData::new(pos)).collect();
        } else {
            positions = vec![(*pos).clone()];
            search_data = vec![SearchData::new(pos)];
        }
        let search_config = SearchConfig::default();
        return Self {
            positions,
            search_data,
            multithreaded: multithreaded,
            search_config,
            tt: TranspositionTable::default(),
            last_sync_deviates_from_pv: true,
        };
    }

    /// Returns the root score from the last iteration completed by this search.
    pub fn start_search(&mut self, move_gen: &MoveGen, zobrist: &Zobrist, kill_switch: Option<Arc<AtomicBool>>) -> Option<i16> {
        self.tt.generation = self.tt.generation.wrapping_add(1);
        if self.multithreaded {
            panic!("multithreaded search");
            //PRAGMA FOR LOOP HERE
            /* for i in 0..THREAD_COUNT {
                self.start_search_node(i, move_gen, zobrist, kill_switch.clone());
            } */
        } else {
            self.start_search_node(0, move_gen, zobrist, kill_switch.as_deref())
        }
    }

    fn start_search_node(&mut self, idx: usize, move_gen: &MoveGen, zobrist: &Zobrist, kill_switch: Option<&AtomicBool>) -> Option<i16> {
        let (target_depth, soft_ms, hard_ms) = match self.search_config.search_mode {
            SearchMode::StaticDepth(d) => {
                assert!(
                    d <= MAX_SEARCH_DEPTH,
                    "static search depth {d} exceeds MAX_SEARCH_DEPTH {MAX_SEARCH_DEPTH}"
                );
                (d, None, None)
            }
            SearchMode::SoftNodes(_) => (MAX_SEARCH_DEPTH, None, None),
            SearchMode::StaticTime(t) => (MAX_SEARCH_DEPTH, None, Some(t)),
            SearchMode::Clock { soft_ms, hard_ms } => {
                (MAX_SEARCH_DEPTH, Some(soft_ms), Some(hard_ms))
            }
        };
        let control = SearchControl::new(soft_ms, hard_ms, kill_switch);
        self.search_data[idx].age_history();
        self.search(target_depth, idx, move_gen, zobrist, &control)
    }
 
    ///alpha-beta pruned negamax algorithm with iterative deepening
    fn search(
        &mut self,
        target_depth: usize,
        idx: usize,
        move_gen: &MoveGen,
        zobrist: &Zobrist,
        control: &SearchControl<'_>,
    ) -> Option<i16> {
        fn inner(
            d: i16,
            ply: usize,
            target_d: usize,
            mut alpha: i16,
            mut beta: i16,
            use_quiescence: bool,
            follows_prev_pv: bool,
            is_pv_node: bool,
            is_null_window: bool,
            prev_pv: &[u32],
            pos: &mut Position,
            nnue: &mut Nnue,
            search_data: &mut SearchData,
            move_gen: &MoveGen,
            zobrist: &Zobrist,
            control: &SearchControl<'_>,
            tt: &mut TranspositionTable,
        ) -> i16 {
            if d <= 0 && use_quiescence {
                return Searcher::quiescence(
                    ply, alpha, beta, is_pv_node, None, pos, nnue, search_data, move_gen, zobrist,
                    control, tt,
                );
            }

            if control.should_stop(search_data.positions_searched) {
                return EVAL_QUIT;
            }

            if d > 0 { //initialize triangular pv row for this ply
                let row_start = search_data.pv_ply_indices[ply];
                search_data.pv[row_start] = NULL_MOVE;
            }

            search_data.positions_searched += 1;
            search_data.sel_depth = max(search_data.sel_depth, ply);

            let (s, e) = pos.search_move_bounds();
            let is_three_fold: bool = search_data.in_three_fold(pos);
            //terminal conditions
            if s == e {
                if pos.board.nof_checkers > 0 {
                    return -MATE_EVAL + ply as i16;
                }
                return 0; // stalemate
            }
            if is_three_fold || pos.board.is_fifty_move_draw() || (pos.board.has_insufficient_material() && ply != 0) {
                return 0;
            }
            if d <= 0 {
                return nnue_score(nnue, pos.board.turn);
            }

            let depth = d.max(0) as u8;
            let key = Zobrist::zkey50_adjusted(pos.zhash, pos.board.half_move_clock);
            let tte = Searcher::probe_tt(tt, key, &pos.move_arr[s..e], ply);
            if let Some(tt_entry) = tte {
                if !is_pv_node
                    && !is_three_fold
                    && pos.board.half_move_clock < 96
                    && tt_entry.depth() >= depth
                {
                    match tt_entry.bound_type() {
                        TTEntryType::Exact => {
                            if d > 0 {
                                let row_start = search_data.pv_ply_indices[ply];
                                let row_end = search_data.pv_ply_indices[ply + 1];
                                search_data.pv[row_start..row_end].fill(NULL_MOVE);
                                search_data.pv[row_start] = tt_entry.best_move;
                            }
                            return tt_entry.score;
                        }
                        TTEntryType::LowerBound => alpha = max(alpha, tt_entry.score),
                        TTEntryType::UpperBound => beta = min(beta, tt_entry.score),
                    }
                    if alpha >= beta {
                        return tt_entry.score;
                    }
                }
            }

            let in_check = pos.board.nof_checkers != 0;
            let reduce = d >= 5 && tte.is_none() && !is_pv_node && !in_check;
            let d = d - i16::from(reduce); //internal iterative reduction, guess that not an important node since non-pv and no tt
            let depth = d as u8;
            let can_prune_with_quiescence = use_quiescence && ply > 0 && !in_check && alpha < MATE_BOUND;
            let null_move_allowed = !is_pv_node
                && d >= 4
                && !in_check
                && pos.last_target != NULL_MOVE
                && beta.abs() < MATE_BOUND
                && pos.board.half_move_clock < 96
                && pos.board.has_non_pawn_material();
            let can_prune_quiets = !is_pv_node && !in_check && d <= 6
                && alpha.abs() < MATE_BOUND && pos.board.half_move_clock < 90;
            let need_eval = can_prune_with_quiescence || null_move_allowed || can_prune_quiets;
            let static_eval = if need_eval {
                nnue_score(nnue, pos.board.turn)
            } else {
                0
            };

            let improving = ply >= 2 && search_data.static_evals[ply - 2].is_some_and(|v| static_eval > v);
            search_data.static_evals[ply] = need_eval.then_some(static_eval);

            if can_prune_with_quiescence {
                if d <= 6
                    && !is_pv_node
                    && alpha > -MATE_BOUND
                    && beta.abs() < MATE_BOUND
                    && pos.board.half_move_clock < 90
                    && static_eval >= beta + REVERSE_FUTILITY_MARGIN_PER_DEPTH * d
                    && pos.board.has_non_pawn_material()
                { //can reverse futility prune?
                    search_data.ab_cutoffs += 1;
                    return beta + ((i32::from(static_eval) - i32::from(beta)) / 2) as i16;
                }

                let depth = i32::from(d);
                let margin = 245 + 140 * depth * depth;
                if i32::from(static_eval) < i32::from(alpha) - margin { //can razor?
                    let value = Searcher::quiescence(
                        ply, alpha - 1, alpha, false, Some(static_eval), pos, nnue,
                        search_data, move_gen, zobrist, control, tt,
                    );
                    if value == EVAL_QUIT || (value < alpha && value.abs() < MATE_BOUND) {
                        return value;
                    }
                }
            }

            if null_move_allowed && static_eval >= beta {
                // A null move changes the output perspective and leaves the accumulator intact.
                pos.make_null_move(move_gen, zobrist);
                // A repetition must stay within the real moves after the pass.
                let repetition_start = search_data.repetition_start;
                search_data.repetition_start = search_data.board_hash_history.len();
                let surplus = i32::from(static_eval) - i32::from(beta);
                let reduction = 3 + d / 3 + (surplus / 200).min(3) as i16;
                let null_eval = -inner(
                    (d - reduction).max(1),
                    ply + 1,
                    target_d,
                    -beta,
                    1 - beta,
                    use_quiescence,
                    false,
                    false,
                    true,
                    prev_pv,
                    pos,
                    nnue,
                    search_data,
                    move_gen,
                    zobrist,
                    control,
                    tt,
                );
                search_data.repetition_start = repetition_start;
                pos.unmake_null_move();

                if null_eval.abs() == EVAL_QUIT {
                    return EVAL_QUIT;
                }
                if null_eval >= beta {
                    search_data.ab_cutoffs += 1;
                    return if null_eval >= MATE_BOUND { beta } else { null_eval };
                }
            }

            let futility_prune = can_prune_quiets && d <= 4 && static_eval <= alpha - 90 * d;
            let late_move_limit = (3 + d * d) as usize / if improving || d == 1 { 1 } else { 2 };
            let mut quiet_pruning_done = false;
            let (old_alpha, old_beta) = (alpha, beta);
            let root_relative_d = target_d - ply.min(target_d); // LMR can change d
            let mut eval = EVAL_INIT;
            let mut best_move: u32 = NULL_MOVE;
            let mut only_bad_captures_left: Option<bool> = None;

            let prev_pv_mv: u32 = if follows_prev_pv && ply < prev_pv.len() { prev_pv[ply] } else { NULL_MOVE };
            let (mut primary_selection, mut secondary_selection) = match tte {
                Some(entry) if prev_pv_mv == NULL_MOVE || entry.depth() >= depth => {
                    (entry.best_move, prev_pv_mv)
                }
                Some(entry) => (prev_pv_mv, entry.best_move),
                None => (prev_pv_mv, NULL_MOVE),
            };
            if move_eq(primary_selection, secondary_selection) {
                secondary_selection = NULL_MOVE;
            }

            let mut i = s;
            let mut end = e;
            let count_root_nodes = ply == 0 && control.soft_target.is_some();
            while i < end {
                let late_move_prune = can_prune_quiets && i - s >= late_move_limit;
                // Require a searched move above the losing mate range before pruning quiets.
                if !quiet_pruning_done && eval > -MATE_BOUND && (futility_prune || late_move_prune) {
                    quiet_pruning_done = true;
                    // Keep the searched prefix intact for history updates.
                    end = i + Searcher::prune_quiet_moves(
                        &mut pos.move_arr[i..end],
                        primary_selection,
                        secondary_selection,
                        move_gen,
                        &pos.board,
                    );
                    if i == end {
                        break;
                    }
                }
                let mov: u32 =
                    Searcher::partial_selection_sort(&mut pos.move_arr[i..end], primary_selection, secondary_selection, &mut only_bad_captures_left, move_gen, search_data, &pos.board);

                if move_eq(mov, primary_selection) {
                    primary_selection = NULL_MOVE;
                } else if move_eq(mov, secondary_selection) {
                    secondary_selection = NULL_MOVE;
                }

                let quiet = !is_eating(mov) && !is_promotion(mov);
                let history = if quiet && d >= 3 && i > s {
                    search_data.get_history_entry(pos.board.turn, mov)
                } else {
                    0
                };

                let child_follows_prev_pv = follows_prev_pv && move_eq(mov, prev_pv_mv);
                let nodes_before_move = if count_root_nodes {
                    search_data.positions_searched
                } else {
                    0
                };
                
                pos.make_move(mov, true, false, use_quiescence && d == 1, move_gen, zobrist);
                nnue.efficient_update(mov);
                search_data.board_hash_history.push(pos.zhash);

                // Keep at least one full ply after a reduction. Its move list includes quiets.
                let lmr = if d >= 3 && i - s >= 1 + usize::from(is_pv_node)
                    && (quiet || is_negative_see(mov)) && pos.board.nof_checkers == 0
                    && (ply != 0 || pos.board.has_non_pawn_material())
                {
                    let base = 0.8 + (d as f32).ln() * ((i - s + 1) as f32).ln() / 2.25;
                    let reduction = base as i16 + i16::from(!is_pv_node)
                        - i16::from(in_check) - i16::from(!quiet)
                        - (history / 4000) as i16;
                    reduction.clamp(0, d - 2)
                } else {
                    0
                };
                let mut search_child = |depth, pv| {
                    let child_alpha = if pv { -beta } else { -alpha - 1 };
                    -inner(
                        depth, ply + 1, target_d, child_alpha, -alpha, use_quiescence,
                        child_follows_prev_pv, pv, !pv, prev_pv, pos, nnue, search_data, move_gen,
                        zobrist, control, tt,
                    )
                };
                let first_pv_move = i == s && is_pv_node;
                // If first move of PV node ->                               full window search
                // Else ->                                                   null window search with LMR 
                //      ---(raises alpha)--->                                null-window search without LMR 
                //      ---(raises alpha, doesn't fail high here, in pv)---> full-window search  
                let mut new_eval = search_child(d - 1 - lmr, first_pv_move);
                if lmr > 0 && new_eval > alpha && new_eval.abs() != EVAL_QUIT {
                    new_eval = search_child(d - 1, false);
                }
                if is_pv_node && !first_pv_move && new_eval > alpha && new_eval < beta
                    && new_eval.abs() != EVAL_QUIT
                {
                    new_eval = search_child(d - 1, true);
                }

                search_data.board_hash_history.pop();
                pos.unmake_move(mov, zobrist);
                nnue.undo_efficient_update(mov);

                if new_eval.abs() == EVAL_QUIT {
                    return EVAL_QUIT;
                }
                if new_eval > eval {
                    if count_root_nodes {
                        search_data.root_best_move_nodes =
                            search_data.positions_searched - nodes_before_move;
                    }
                    eval = new_eval;
                    best_move = mov;
                    
                    // A root move that fails low cannot replace the fallback PV on interruption.
                    if !is_null_window && (new_eval > old_alpha || ply != 0) {
                        let cur_ply_s_idx: usize = search_data.pv_ply_indices[ply];
                        let child_ply_s_idx: usize = cur_ply_s_idx + root_relative_d;
                        let child_ply_e_idx: usize = child_ply_s_idx + root_relative_d - 1;
                        search_data.pv.copy_within(child_ply_s_idx..child_ply_e_idx, cur_ply_s_idx + 1);
                        search_data.pv[cur_ply_s_idx] = mov;
                    }
                }

                alpha = max(alpha, new_eval);

                if alpha >= beta {
                    search_data.ab_cutoffs += 1;
                    Searcher::update_quiet_history_after_cutoff(
                        search_data,
                        pos.board.turn,
                        mov,
                        &pos.move_arr[s..i],
                        d as usize,
                    );
                    break;
                }
                i += 1;
            }
            if end != e {
                // Treat skipped moves as failing low against the original alpha.
                eval = max(eval, old_alpha);
            }
            Searcher::store_tt(tt, key, best_move, depth, eval, ply, old_alpha, old_beta);
            eval
        }
        //iterative deepening:
        let mut pv_len: usize = self.count_pv_moves(idx);
        let use_quiescence = self.search_config.quiescence;
        let log_uci_diagnostics = self.search_config.log_uci_diagnostics;
        let pos: &mut Position = &mut self.positions[idx];
        let mut nnue = Nnue::embedded(&pos.board);
        let search_data: &mut SearchData = &mut self.search_data[idx];
        let nodes_at_search_start = search_data.cumul_positions_searched;
        let mut previous_score: Option<i16> = None;
        let mut best_move_repeats = 0;
        let mut completed_score = None;
        let start_depth = match self.search_config.search_mode {
            // Each search gets a fresh node budget, checked after each completed iteration.
            SearchMode::SoftNodes(_) => 1,
            _ => search_data.completed_depth + 1,
        };
        for td in start_depth..=target_depth {
            if control.time_expired() || (control.soft_target.is_some() && control.stop_requested()) {
                break;
            }
            let depth_timing = control.soft_target.zip(control.hard_limit).map(
                |(base_target, (search_start, hard_limit))| {
                    (base_target, search_start, hard_limit, Instant::now())
                },
            );
            let mut prev_pv = vec![NULL_MOVE; td];
            let ordering_pv_len = pv_len.min(td);
            prev_pv[..ordering_pv_len]
                .copy_from_slice(&search_data.pv[..ordering_pv_len]);
            search_data.pv_ply_indices = get_triang_pv_ply_idx_table(td);

            let mut delta = ASPIRATION_DELTA;
            let (mut alpha, mut beta) = (ALPHA_INIT, BETA_INIT);
            if let Some(score) = search_data.completed_score.filter(|_| td >= ASPIRATION_MIN_DEPTH) {
                alpha = score.saturating_sub(delta).max(ALPHA_INIT);
                beta = score.saturating_add(delta);
            }
            let mut fail_high_move = NULL_MOVE;
            let (eval, attempt_start) = loop {
                search_data.pv[0] = NULL_MOVE;
                let attempt_start = search_data.positions_searched;
                let eval = inner(
                    td as i16, 0, td, alpha, beta, use_quiescence, true, true, false,
                    &prev_pv, pos, &mut nnue, search_data, move_gen, zobrist, control, &mut self.tt,
                );
                if eval == EVAL_QUIT || (alpha < eval && eval < beta) {
                    break (eval, attempt_start);
                }
                delta = delta.saturating_mul(2);
                if eval <= alpha {
                    alpha = eval.saturating_sub(delta).max(ALPHA_INIT);
                } else {
                    fail_high_move = search_data.pv[0];
                    beta = eval.saturating_add(delta);
                }
            };
            search_data.cumul_positions_searched += search_data.positions_searched;
            if eval == EVAL_QUIT {
                search_data.reset_temp_performance_data();
                let prefer_previous_pv = control.hard_limit.is_some() && ordering_pv_len > 0;
                if prefer_previous_pv || search_data.pv[0] == NULL_MOVE {
                    if !prefer_previous_pv && fail_high_move != NULL_MOVE {
                        search_data.pv[0] = fail_high_move;
                        search_data.pv[1..td].fill(NULL_MOVE);
                    } else {
                        search_data.pv[..td].copy_from_slice(&prev_pv);
                    }
                }
                break;
            }

            completed_score = Some(eval);
            search_data.completed_depth = td;
            search_data.completed_score = Some(eval);
            pv_len = search_data.pv[..td]
                .iter()
                .position(|mov| *mov == NULL_MOVE)
                .unwrap_or(td);

            if log_uci_diagnostics {
                let (score_kind, score) = if eval.abs() >= MATE_BOUND {
                    let mate_plies = MATE_EVAL - eval.abs();
                    ("mate", ((mate_plies + 1) / 2) * eval.signum())
                } else {
                    ("cp", eval)
                };
                println!(
                    "info depth {td} seldepth {} score {score_kind} {score} nodes {} ab-cutoffs {} stand-pat-cutoffs {} pv {}",
                    search_data.sel_depth, search_data.positions_searched, search_data.ab_cutoffs, search_data.stand_pat_cutoffs, search_data.pv[0..pv_len].iter().map(|m| _move::to_string(*m, true)).collect::<Vec<String>>().join(" ")
                );
            }
            let start_next_depth = if let Some((base_target, search_start, hard_limit, depth_start)) =
                depth_timing
            {
                if previous_score.is_some() && move_eq(search_data.pv[0], prev_pv[0]) {
                    best_move_repeats += 1;
                } else {
                    best_move_repeats = 0;
                }
                let attempt_nodes = search_data.positions_searched - attempt_start;
                let best_move_node_share =
                    search_data.root_best_move_nodes as f64 / attempt_nodes as f64;
                let score_drop_cp = previous_score
                    .map_or(0, |score| i32::from(score) - i32::from(eval));
                previous_score = Some(eval);

                let soft_target = adjusted_soft_target(
                    base_target, best_move_repeats, best_move_node_share, score_drop_cp,
                )
                .min(hard_limit);
                let now = Instant::now();
                should_start_next_depth(
                    now - search_start, now - depth_start, soft_target, hard_limit,
                )
            } else if let SearchMode::SoftNodes(budget) = self.search_config.search_mode {
                search_data.cumul_positions_searched - nodes_at_search_start < budget
            } else {
                true
            };
            search_data.reset_temp_performance_data();
            if !start_next_depth {
                break;
            }
        }
        if control.hard_limit.is_some() && search_data.pv[0] == NULL_MOVE {
            search_data.pv[0] = pos.legal_search_moves().first().copied().unwrap_or(NULL_MOVE);
        }
        completed_score
    }

    fn quiescence(
        ply: usize,
        mut alpha: i16,
        mut beta: i16,
        is_pv_node: bool,
        razor_eval: Option<i16>,
        pos: &mut Position,
        nnue: &mut Nnue,
        search_data: &mut SearchData,
        move_gen: &MoveGen,
        zobrist: &Zobrist,
        control: &SearchControl<'_>,
        tt: &mut TranspositionTable,
    ) -> i16 {
        if control.should_stop(search_data.positions_searched) {
            return EVAL_QUIT;
        }

        search_data.positions_searched += 1;
        search_data.sel_depth = max(search_data.sel_depth, ply);

        if pos.board.has_insufficient_material() {
            return 0;
        }

        let is_three_fold = search_data.in_three_fold(pos);
        let (s, e) = pos.search_move_bounds();
        let key = Zobrist::zkey50_adjusted(pos.zhash, pos.board.half_move_clock);
        let tte = Self::probe_tt(tt, key, &pos.move_arr[s..e], ply);
        if let Some(tt_entry) = tte {
            if !is_pv_node && !is_three_fold && pos.board.half_move_clock < 96 {
                match tt_entry.bound_type() {
                    TTEntryType::Exact => return tt_entry.score,
                    TTEntryType::LowerBound => alpha = max(alpha, tt_entry.score),
                    TTEntryType::UpperBound => beta = min(beta, tt_entry.score),
                }
                if alpha >= beta {
                    return tt_entry.score;
                }
            }
        }

        let in_check = pos.board.nof_checkers > 0;
        if s == e && in_check {
            return -MATE_EVAL + ply as i16;
        }
        if is_three_fold || pos.board.is_fifty_move_draw() {
            return 0;
        }

        let (old_alpha, old_beta) = (alpha, beta);
        let mut eval = EVAL_INIT;
        if !in_check {
            eval = razor_eval.unwrap_or_else(|| nnue_score(nnue, pos.board.turn));
            if s == e || eval >= beta {
                search_data.stand_pat_cutoffs += u64::from(eval >= beta);
                if tte.is_none() {
                    Self::store_tt(tt, key, NULL_MOVE, 0, eval, ply, old_alpha, old_beta);
                }
                return eval;
            }
            alpha = max(alpha, eval);
        }

        let mut best_move = NULL_MOVE;
        let mut primary_selection = tte.map_or(NULL_MOVE, |entry| entry.best_move);
        // Razoring starts with a full move list and keeps its bounds for the main search.
        let e = if razor_eval.is_some() {
            let noisy_end = s + Self::partition_noisy_moves(&mut pos.move_arr[s..e]);
            if !is_eating(primary_selection) && !is_promotion(primary_selection) {
                primary_selection = NULL_MOVE;
            }
            if noisy_end == s {
                return eval;
            }
            noisy_end
        } else {
            e
        };
        let mut only_bad_captures_left = None;
        let mut check_info = None;
        let stand_pat = eval;
        for i in s..e {
            let mov = Self::partial_selection_sort(
                &mut pos.move_arr[i..e],
                primary_selection,
                NULL_MOVE,
                &mut only_bad_captures_left,
                move_gen,
                search_data,
                &pos.board,
            );
            let priority = move_eq(mov, primary_selection);
            primary_selection = NULL_MOVE;
            if !in_check && !is_promotion(mov) && !priority {
                let victim = PIECE_MATERIAL_VALUE[eaten_piece(mov).unwrap() as usize];
                if is_negative_see(mov) || stand_pat + victim + 160 < alpha { //SEE prune or delta prune?
                    let info = check_info.get_or_insert_with(|| move_gen.check_info(&pos.board));
                    if !move_gen.gives_check(&pos.board, info, mov) {
                        continue;
                    }
                }
            }

            pos.make_move(mov, true, false, true, move_gen, zobrist);
            nnue.efficient_update(mov);
            search_data.board_hash_history.push(pos.zhash);

            let new_eval = -Self::quiescence(
                ply + 1,
                -beta,
                -alpha,
                is_pv_node,
                None,
                pos,
                nnue,
                search_data,
                move_gen,
                zobrist,
                control,
                tt,
            );

            search_data.board_hash_history.pop();
            pos.unmake_move(mov, zobrist);
            nnue.undo_efficient_update(mov);

            if new_eval.abs() == EVAL_QUIT {
                return EVAL_QUIT;
            }
            if new_eval > eval {
                eval = new_eval;
                best_move = mov;
            }
            alpha = max(alpha, new_eval);
            if alpha >= beta {
                search_data.ab_cutoffs += 1;
                break;
            }
        }
        Self::store_tt(tt, key, best_move, 0, eval, ply, old_alpha, old_beta);
        eval
    }

    /// Move pruned quiets to the end and return the number of moves to search.
    #[inline]
    fn prune_quiet_moves(
        moves: &mut [u32],
        primary_selection: u32,
        secondary_selection: u32,
        move_gen: &MoveGen,
        board: &Board,
    ) -> usize {
        let info = move_gen.check_info(board);
        let mut i = 0;
        let mut end = moves.len();
        while i < end {
            let mov = moves[i];
            if !is_eating(mov) && !is_promotion(mov) && !is_castle(mov)
                && !move_eq(mov, primary_selection) && !move_eq(mov, secondary_selection)
                && !move_gen.gives_check(board, &info, mov)
            {
                end -= 1;
                moves.swap(i, end);
            } else {
                i += 1;
            }
        }
        end
    }

    #[inline]
    fn partition_noisy_moves(moves: &mut [u32]) -> usize {
        let mut noisy_count = 0;
        for i in 0..moves.len() {
            let mov = moves[i];
            if is_eating(mov) || is_promotion(mov) {
                moves.swap(i, noisy_count);
                noisy_count += 1;
            }
        }
        noisy_count
    }

    #[inline]
    fn probe_tt(tt: &TranspositionTable, key: u64, moves: &[u32], ply: usize) -> Option<TTEntry> {
        tt.probe(key)
            .filter(|entry| {
                if entry.best_move == NULL_MOVE {
                    entry.depth() == 0
                } else {
                    moves.iter().any(|&mov| move_eq(mov, entry.best_move))
                }
            })
            .map(|entry| TTEntry {
                score: TranspositionTable::score_from_tt(entry.score, ply as i16),
                ..entry
            })
    }

    #[inline]
    fn store_tt(
        tt: &mut TranspositionTable,
        key: u64,
        best_move: u32,
        depth: u8,
        eval: i16,
        ply: usize,
        old_alpha: i16,
        old_beta: i16,
    ) {
        let bound = if eval <= old_alpha {
            TTEntryType::UpperBound
        } else if eval >= old_beta {
            TTEntryType::LowerBound
        } else {
            TTEntryType::Exact
        };
        tt.store(TTEntry::new_packed(
            key,
            best_move,
            depth,
            bound,
            TranspositionTable::score_to_tt(eval, ply as i16),
            tt.generation,
        ));
    }

    pub fn collect_best_move(&self) -> Option<u32> {
        if self.multithreaded {
            panic!("multithreaded search");
        } else {
            match self.search_data[0].pv[0] {
                NULL_MOVE => None,
                m => Some(m),
            }
        }
    }

    pub fn collect_ponder_move(&self) -> Option<u32> {
        if self.multithreaded {
            panic!("multithreaded search");
        } else {
            if self.count_pv_moves(0) > 1 {
                match self.search_data[0].pv[1] {
                    NULL_MOVE => None,
                    m => Some(m),
                }
            } else {
                return None;
            }
            
        }
    }

    fn drop_pv_head(&mut self, idx: usize) {
        let head_ply_e_idx: usize = self.search_data[idx].pv_ply_indices[1];
        self.search_data[idx].pv.copy_within(1..head_ply_e_idx, 0);
        self.search_data[idx].pv[head_ply_e_idx - 1] = NULL_MOVE;
    }

    fn count_pv_moves(&self, idx: usize) -> usize {
        let mut i: usize = 0;
        let root_pv_e_idx: usize = self.search_data[idx].pv_ply_indices[1];
        while i < root_pv_e_idx {
            if self.search_data[idx].pv[i] == NULL_MOVE {
                break;
            }
            i += 1;
        }
        return i;
    }

    #[inline]
    fn update_quiet_history_after_cutoff(
        search_data: &mut SearchData,
        side: u32,
        cutoff_move: u32,
        previously_searched_moves: &[u32],
        remaining_depth: usize,
    ) {
        if _move::is_eating(cutoff_move) || _move::is_promotion(cutoff_move) {
            return;
        }

        let bonus = remaining_depth as i32;
        search_data.update_history_entry(
            side,
            _move::get_init(cutoff_move),
            _move::get_target(cutoff_move),
            bonus,
        );

        for &previous_move in previously_searched_moves {
            if !_move::is_eating(previous_move) && !_move::is_promotion(previous_move) {
                search_data.update_history_entry(
                    side,
                    _move::get_init(previous_move),
                    _move::get_target(previous_move),
                    -bonus,
                );
            }
        }
    }

    ///k == 1, so "selection pick", in place <br>
    ///primary selection and secondary selection are for possible prev pv move and tt move, order depending on tt move depth
    fn partial_selection_sort(
        move_arr_s: &mut [u32],
        primary_selection: u32,
        secondary_selection: u32,
        only_bad_captures_left: &mut Option<bool>,
        move_gen: &MoveGen,
        search_data: &mut SearchData,
        board: &Board
    ) -> u32 {
        let mut best_i: usize = usize::MAX;
        if primary_selection != NULL_MOVE {
            best_i = move_arr_s
                .iter()
                .position(|&mov| move_eq(mov, primary_selection))
                .expect("primary selection was some but not generated");
        } else if secondary_selection != NULL_MOVE {
            best_i = move_arr_s
                .iter()
                .position(|&mov| move_eq(mov, secondary_selection))
                .expect("secondary selection was some but not generated");
        } else { //no priority move available
            //non-dominating is non-captures if !*only_bad_captures_left, else if *only_bad_captures_left then only bad captures.
            //If only_bad_captures_left == None, then non-dominating are both non-captures and bad captures
            let mut best_v: i32 = i32::MIN;
            let mut found_dominating: bool = false;
            let mut non_capture_count: usize = 0;

            for i in 0..move_arr_s.len() {
                let mov: u32 = move_arr_s[i];
                let mut cur_v: i32 = 0;
                if _move::is_eating(mov) {
                    if _move::is_negative_see(mov) {
                        if let Some(only_bad_left) = only_bad_captures_left {
                            if *only_bad_left {
                                cur_v = EATING_MULTIPLIER * PIECE_MATERIAL_VALUE[_move::eaten_piece(mov).unwrap() as usize] as i32;
                            } //else quiets left so ignore bad capture
                        } else { //quiets may remain but we don't know yet
                            cur_v = EATING_MULTIPLIER * PIECE_MATERIAL_VALUE[_move::eaten_piece(mov).unwrap() as usize] as i32;
                        }
                    } else if _move::is_positive_see(mov) {
                        cur_v = GOOD_CAPTURE_BONUS + EATING_MULTIPLIER * PIECE_MATERIAL_VALUE[_move::eaten_piece(mov).unwrap() as usize] as i32;
                        found_dominating = true;
                    } else { //unevaluated capture
                        let is_good_capture: bool =
                            search_data.see_helper.see_positive(mov, board, move_gen);

                        if is_good_capture {
                            move_arr_s[i] = _move::with_positive_see(mov);
                            cur_v = GOOD_CAPTURE_BONUS + EATING_MULTIPLIER * PIECE_MATERIAL_VALUE[_move::eaten_piece(mov).unwrap() as usize] as i32;
                            found_dominating = true;
                        } else {
                            move_arr_s[i] = _move::with_negative_see(mov);
                            if let Some(only_bad_left) = only_bad_captures_left {
                                if *only_bad_left {
                                    cur_v = EATING_MULTIPLIER * PIECE_MATERIAL_VALUE[_move::eaten_piece(mov).unwrap() as usize] as i32;
                                } //else quiets left so ignore bad capture
                            } else { //quiets may remain but we don't know yet
                                cur_v = EATING_MULTIPLIER * PIECE_MATERIAL_VALUE[_move::eaten_piece(mov).unwrap() as usize] as i32;
                            }
                        }
                    }
                    if _move::is_promotion(mov) {
                        cur_v += PROMOTION_SCORE + _move::get_promotion_piece(mov) as i32;
                    }
                } else if !found_dominating { //non-capture still candidate
                    if _move::is_promotion(mov) {
                        cur_v += PROMOTION_SCORE + _move::get_promotion_piece(mov) as i32;
                    } else {
                        cur_v += search_data.get_history_entry(board.turn, mov)
                    }
                    cur_v += NON_CAPTURE_BONUS; //give edge over bad captures
                    non_capture_count += 1;
                } else {
                    non_capture_count += 1;
                }

                if cur_v > best_v {
                    best_v = cur_v;
                    best_i = i;
                }
            }

            if non_capture_count == 0 {
                *only_bad_captures_left = Some(true);
            }
        }

        move_arr_s.swap(0, best_i);
        return move_arr_s[0];
    }

}

#[cfg(test)]
#[path = "../../tests/unit/searcher_tests.rs"]
mod tests;

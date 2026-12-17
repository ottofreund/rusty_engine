use crate::{
    repr::{
        _move::{self, NULL_MOVE},
        position::{Position, MOVE_ARR_SIZE},
    },
    search::{searcher::MAX_SEARCH_DEPTH, see::SeeWorker},
};

pub const TRIANG_PV_TABLE_SIZE: usize = (MAX_SEARCH_DEPTH * (MAX_SEARCH_DEPTH + 1)) / 2;
const MAX_HISTORY_VAL: i32 = 7183; //from stockfish
const BONUS_MULTIPLIER: i32 = 7;
const HISTORY_AGING_NUMERATOR: i32 = 3;
const HISTORY_AGING_DENOMINATOR: i32 = 4;

const PIECE_SQUARES: usize = 12 * 64;

#[inline]
fn piece_square(mov: u32) -> usize {
    (_move::get_moved_piece(mov) * 64 + _move::get_target(mov)) as usize
}

#[inline]
fn capture_index(mov: u32) -> usize {
    piece_square(mov) * 6 + (_move::eaten_piece(mov).unwrap() % 6) as usize
}

#[inline]
fn update_score(entry: &mut i16, bonus: i32) {
    let value = i32::from(*entry);
    *entry = (value + bonus - value * bonus.abs() / MAX_HISTORY_VAL) as i16;
}

pub struct SearchData {
    pub(super) move_scores: Box<[i32]>,
    pub(super) static_evals: [Option<i16>; MAX_SEARCH_DEPTH],
    pub(super) killers: [u32; MAX_SEARCH_DEPTH],
    continuation: Box<[i16]>,
    captures: Box<[i16]>,
    // Triangular scratch/result table. The root PV starts at index 0 and never
    // contains quiescence moves. It can be partial after interruption; its length
    // does not establish completed search depth.
    pub pv: [u32; TRIANG_PV_TABLE_SIZE],
    /// Nominal depth of the last completed iteration, independent of PV length.
    pub completed_depth: usize,
    pub(super) completed_score: Option<i16>,
    // Start of every ply row followed by the final one-past-end table boundary.
    pub pv_ply_indices: Vec<usize>,
    pub mate_in: Option<u32>,
    pub board_hash_history: Vec<u64>, //only relevant, i.e. since last non-reversible move
    pub(super) repetition_start: usize,
    pub history_table: [i16; 2 * 64 * 64], //history_table[side * 4096 + from_sq * 64 + to_sq]
    pub see_helper: SeeWorker,
    //per search data
    pub positions_searched: u64,
    pub(super) root_best_move_nodes: u64,
    pub stand_pat_cutoffs: u64,
    pub ab_cutoffs: u64,
    pub sel_depth: usize,
    //cumulative data
    pub cumul_positions_searched: u64,
}

impl SearchData {
    /// Between games reset
    pub fn reset(&mut self) {
        self.pv.fill(NULL_MOVE);
        self.completed_depth = 0;
        self.completed_score = None;
        self.pv_ply_indices = get_triang_pv_ply_idx_table(1);
        self.history_table.fill(0);
        self.killers.fill(NULL_MOVE);
        self.continuation.fill(0);
        self.captures.fill(0);
        self.mate_in = None;
        self.repetition_start = 0;
        self.reset_temp_performance_data();
        self.reset_cumul_performance_data();
    }

    pub fn new(pos: &Position) -> Self {
        let mut board_hash_history: Vec<u64> = Vec::with_capacity(32);
        board_hash_history.push(pos.zhash);
        return Self {
            pv: [NULL_MOVE; TRIANG_PV_TABLE_SIZE],
            completed_depth: 0,
            completed_score: None,
            pv_ply_indices: get_triang_pv_ply_idx_table(1),
            mate_in: None,
            board_hash_history: board_hash_history,
            repetition_start: 0,
            history_table: [0; 2 * 64 * 64],
            move_scores: vec![0; MOVE_ARR_SIZE].into_boxed_slice(),
            static_evals: [None; MAX_SEARCH_DEPTH],
            killers: [NULL_MOVE; MAX_SEARCH_DEPTH],
            continuation: vec![0; PIECE_SQUARES * PIECE_SQUARES].into_boxed_slice(),
            captures: vec![0; PIECE_SQUARES * 6].into_boxed_slice(),
            see_helper: SeeWorker::default(),
            positions_searched: 0,
            root_best_move_nodes: 0,
            stand_pat_cutoffs: 0,
            ab_cutoffs: 0,
            sel_depth: 0,
            cumul_positions_searched: 0,
        };
    }

    pub fn with_board_hash_history(pos: &Position, board_hash_history: Vec<u64>) -> Self {
        Self {
            board_hash_history,
            ..Self::new(pos)
        }
    }

    /// Score from the last completed iteration at the current root.
    pub fn completed_score(&self) -> Option<i16> {
        self.completed_score
    }

    pub fn in_three_fold(&self, pos: &Position) -> bool {
        let mut count: u32 = 1;
        let e = self.board_hash_history.len().saturating_sub(1);
        let mut i = self.repetition_start + ((e ^ self.repetition_start) & 1);
        while i < e {
            if pos.zhash == self.board_hash_history[i] {
                count += 1;
            }
            i += 2;
        }
        return count >= 3;
    }

    pub fn reset_temp_performance_data(&mut self) {
        self.positions_searched = 0;
        self.root_best_move_nodes = 0;
        self.ab_cutoffs = 0;
        self.sel_depth = 0;
        self.stand_pat_cutoffs = 0;
    }

    pub fn reset_cumul_performance_data(&mut self) {
        self.cumul_positions_searched = 0;
    }

    pub(crate) fn age_history(&mut self) {
        self.killers.fill(NULL_MOVE);
        for entry in &mut self.history_table {
            *entry = (*entry as i32 * HISTORY_AGING_NUMERATOR / HISTORY_AGING_DENOMINATOR) as i16;
        }
    }

    #[inline]
    pub fn update_history_entry(&mut self, side: u32, from: u32, to: u32, bonus: i32) {
        let idx: usize = (side * 4096 + from * 64 + to) as usize;
        let bonus = (BONUS_MULTIPLIER * bonus).clamp(-MAX_HISTORY_VAL, MAX_HISTORY_VAL);
        update_score(&mut self.history_table[idx], bonus);
    }

    #[inline]
    pub(super) fn capture_score(&self, mov: u32) -> i32 {
        i32::from(self.captures[capture_index(mov)])
    }

    #[inline]
    fn continuation_indices(mov: u32, stack: &[u32]) -> impl Iterator<Item = usize> + '_ {
        let current = piece_square(mov);
        stack
            .iter()
            .rev()
            .take(2)
            .take_while(|&&m| m != NULL_MOVE)
            .map(move |&m| piece_square(m) * PIECE_SQUARES + current)
    }

    #[inline]
    pub(super) fn quiet_score(&self, side: u32, mov: u32, stack: &[u32]) -> i32 {
        let mut score = self.get_history_entry(side, mov);
        for index in Self::continuation_indices(mov, stack) {
            score += i32::from(self.continuation[index]);
        }
        score
    }

    fn update_quiet(&mut self, side: u32, mov: u32, stack: &[u32], bonus: i32) {
        self.update_history_entry(side, _move::get_init(mov), _move::get_target(mov), bonus);
        for index in Self::continuation_indices(mov, stack) {
            update_score(&mut self.continuation[index], BONUS_MULTIPLIER * bonus);
        }
    }

    pub(super) fn record_cutoff(
        &mut self,
        pos: &Position,
        ply: usize,
        depth: i16,
        mov: u32,
        tried: &[u32],
    ) {
        let bonus = (16 * i32::from(depth) * i32::from(depth)).min(240);
        let quiet = !_move::is_eating(mov) && !_move::is_promotion(mov);
        if quiet {
            self.killers[ply] = mov;
            self.update_quiet(pos.board.turn, mov, &pos.played_moves_stack, bonus);
        } else if _move::is_eating(mov) {
            update_score(
                &mut self.captures[capture_index(mov)],
                BONUS_MULTIPLIER * bonus,
            );
        }
        for &previous in tried {
            if _move::is_eating(previous) {
                update_score(
                    &mut self.captures[capture_index(previous)],
                    -BONUS_MULTIPLIER * bonus,
                );
            } else if quiet && !_move::is_promotion(previous) {
                self.update_quiet(pos.board.turn, previous, &pos.played_moves_stack, -bonus);
            }
        }
    }

    #[inline]
    pub fn get_history_entry(&self, side: u32, mov: u32) -> i32 {
        let idx: usize =
            (side * 4096 + _move::get_init(mov) * 64 + _move::get_target(mov)) as usize;
        return self.history_table[idx] as i32;
    }
}

pub fn get_triang_pv_ply_idx_table(target_d: usize) -> Vec<usize> {
    let mut pv_ply_indices: Vec<usize> = Vec::with_capacity(target_d + 1);
    let mut cumul: usize = 0;
    for i in (1..=target_d).rev() {
        pv_ply_indices.push(cumul);
        cumul += i;
    }
    pv_ply_indices.push(cumul);
    return pv_ply_indices;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{repr::move_gen::MoveGen, utils::zobrist::Zobrist};

    #[test]
    fn continuation_history_stops_at_pass_and_resets_between_games() {
        let pos = Position::default(&MoveGen::init(), &Zobrist::default());
        let mut data = SearchData::new(&pos);
        let moves = pos.legal_search_moves();
        let reply = moves[0];
        let stack = [moves[1], moves[2]];
        let side = pos.board.turn;
        data.update_quiet(side, reply, &stack, 10);
        let main = data.get_history_entry(side, reply);
        assert!(main > 0);
        assert_eq!(data.quiet_score(side, reply, &stack), 3 * main);
        assert_eq!(
            data.quiet_score(side, reply, &[NULL_MOVE, stack[1]]),
            2 * main
        );
        assert_eq!(data.quiet_score(side, reply, &[stack[0], NULL_MOVE]), main);
        data.reset();
        assert_eq!(data.quiet_score(side, reply, &stack), 0);
    }

    #[test]
    fn repetition_scan_stops_at_null_move_boundary() {
        let pos = Position::default(&MoveGen::init(), &Zobrist::default());
        let hash = pos.zhash;
        let other = !hash;
        let mut data =
            SearchData::with_board_hash_history(&pos, vec![hash, other, hash, other, hash]);
        assert!(data.in_three_fold(&pos));
        data.repetition_start = 3;
        assert!(!data.in_three_fold(&pos));
        data.board_hash_history.extend([other, hash, other, hash]);
        assert!(data.in_three_fold(&pos));
    }
}

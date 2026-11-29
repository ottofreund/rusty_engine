use crate::{
    nnue::{
        accumulator::{Accumulator, HL_SIZE},
        output::Output,
    },
    repr::{
        _move,
        bitboard::pop_lsb,
        board::Board,
        types::{B_PAWN_U, B_ROOK_U, W_PAWN_U, W_ROOK_U},
    },
};

pub const INPUT_SIZE: usize = 768;
pub const HIDDEN_SCALE: i32 = 256;
pub const OUTPUT_WEIGHT_SCALE: i32 = 64;
pub const OUTPUT_SCALE: i32 = HIDDEN_SCALE * OUTPUT_WEIGHT_SCALE;

pub struct Nnue {
    accumulator: Accumulator,
    output: Output,
}

impl Nnue {
    /// Expects hidden parameters, output weights, and output bias rounded after
    /// multiplying by `HIDDEN_SCALE`, `OUTPUT_WEIGHT_SCALE`, and `OUTPUT_SCALE`, respectively.
    /// Output weights use mover-relative training targets and read the mover's lanes first.
    pub fn new(
        hl_weights: Vec<i32>,
        hl_biases: [i32; HL_SIZE],
        out_weights: Vec<i32>,
        out_bias: i32,
        board: Board,
    ) -> Self {
        assert_eq!(
            hl_weights.len(),
            INPUT_SIZE * HL_SIZE,
            "first-layer weights"
        );
        assert_eq!(out_weights.len(), 2 * HL_SIZE, "output weights");
        let mut accumulator = Accumulator {
            values: [hl_biases; 2],
            weights: hl_weights,
        };
        for (piece, mut squares) in board.pieces.into_iter().enumerate() {
            while squares != 0 {
                let square = pop_lsb(&mut squares) as usize;
                accumulator.add(piece, square);
            }
        }
        let output = Output {
            cached: None,
            weights: out_weights,
            bias: out_bias,
        };
        Self {
            accumulator,
            output,
        }
    }

    pub fn efficient_update(&mut self, mov: u32) {
        self.update_move::<false>(mov);
    }

    /// Reverses the last applied move using the same move encoding.
    pub fn undo_efficient_update(&mut self, mov: u32) {
        self.update_move::<true>(mov);
    }

    fn update_move<const UNDO: bool>(&mut self, mov: u32) {
        if mov == _move::NULL_MOVE {
            return;
        }
        let from: usize = _move::get_init(mov) as usize;
        let to: usize = _move::get_target(mov) as usize;
        let moved_piece: usize = _move::get_moved_piece(mov) as usize;
        let to_piece = if _move::is_promotion(mov) {
            _move::get_promotion_piece(mov) as usize
        } else {
            moved_piece
        };

        if !UNDO {
            self.accumulator.subtract(moved_piece, from);
            self.accumulator.add(to_piece, to);
        }

        if _move::is_eating(mov) {
            let (eaten_piece, eaten_square) = if _move::is_en_passant(mov) {
                if _move::is_white_move(mov) {
                    (B_PAWN_U, to - 8)
                } else {
                    (W_PAWN_U, to + 8)
                }
            } else {
                let piece = _move::eaten_piece(mov).expect("was eating but no piece") as usize;
                (piece, to)
            };
            if UNDO {
                self.accumulator.add(eaten_piece, eaten_square);
            } else {
                self.accumulator.subtract(eaten_piece, eaten_square);
            }
        } else if _move::is_castle(mov) {
            let rook = if _move::is_white_move(mov) {
                W_ROOK_U
            } else {
                B_ROOK_U
            };
            let rook_from = _move::get_rook_from(mov);
            let rook_to = _move::get_rook_to(mov);
            let (from, to) = if UNDO {
                (rook_to, rook_from)
            } else {
                (rook_from, rook_to)
            };
            self.accumulator.subtract(rook, from);
            self.accumulator.add(rook, to);
        }

        // Restore special-move features before reversing the mover's changes.
        if UNDO {
            self.accumulator.subtract(to_piece, to);
            self.accumulator.add(moved_piece, from);
        }
        self.output.cached = None;
    }

    pub fn get_output(&mut self, side_to_move: u32) -> i32 {
        self.output.value(&self.accumulator.values, side_to_move)
    }

    const CRELU_MIN: i32 = 0;
    #[inline]
    /// CReLU
    pub fn activate(v: i32) -> i32 {
        if v < Self::CRELU_MIN {
            return Self::CRELU_MIN;
        } else if v > HIDDEN_SCALE {
            return HIDDEN_SCALE;
        } else {
            return v;
        }
    }
}

#[cfg(test)]
mod tests {
    use rand::{rngs::StdRng, Rng, SeedableRng};

    use super::*;
    use crate::{
        repr::{
            move_gen::MoveGen,
            position::Position,
            types::{opposite_turn, BLACK, B_KNIGHT_U, WHITE, W_KNIGHT_U},
        },
        utils::{
            fen_tool::{board_to_fen, DEFAULT_FEN},
            zobrist::Zobrist,
        },
    };

    #[test]
    fn output_uses_the_movers_perspective_first() {
        let move_gen = MoveGen::init();
        let zobrist = Zobrist::default();
        let mut pos =
            Position::from("4k3/8/3p4/8/2N5/8/8/4K3 w - - 0 1", &move_gen, &zobrist).unwrap();
        let mut hl_weights = vec![0; INPUT_SIZE * HL_SIZE];
        for (piece, square, weights) in [
            (W_KNIGHT_U, 26, [11, -5, 0]),
            (B_PAWN_U, 43, [0, 0, 300]),
            (B_KNIGHT_U, 34, [23, 0, -20]),
            (W_PAWN_U, 19, [0, 7, 0]),
        ] {
            let start = (piece * 64 + square) * HL_SIZE;
            hl_weights[start..start + 3].copy_from_slice(&weights);
        }
        let mut hl_biases = [2; HL_SIZE];
        hl_biases[..3].copy_from_slice(&[4, -2, 9]);
        let mut out_weights = vec![0; 2 * HL_SIZE];
        out_weights[..3].copy_from_slice(&[128, 192, 320]);
        out_weights[HL_SIZE..HL_SIZE + 3].copy_from_slice(&[448, 704, 832]);
        let mut nnue = Nnue::new(
            hl_weights,
            hl_biases,
            out_weights,
            -131_072,
            pos.board.clone(),
        );

        let mut white = hl_biases;
        white[..3].copy_from_slice(&[15, -7, 309]);
        let mut black = hl_biases;
        black[..3].copy_from_slice(&[27, 5, -11]);
        assert_eq!(nnue.accumulator.values[WHITE as usize], white);
        assert_eq!(nnue.accumulator.values[BLACK as usize], black);
        assert_eq!(nnue.get_output(pos.board.turn), -1);
        assert_eq!(nnue.get_output(BLACK), 5);
        assert_eq!(nnue.get_output(pos.board.turn), -1);
        assert_eq!(nnue.get_output(pos.board.turn), -1, "cached score");

        let before = nnue.accumulator.values;
        pos.make_null_move(&move_gen, &zobrist);
        nnue.efficient_update(_move::NULL_MOVE);
        assert_eq!(nnue.accumulator.values, before);
        assert_eq!(pos.board.turn, BLACK);
        assert_eq!(nnue.get_output(pos.board.turn), 5);

        pos.unmake_null_move();
        nnue.undo_efficient_update(_move::NULL_MOVE);
        assert_eq!(nnue.accumulator.values, before);
        assert_eq!(pos.board.turn, WHITE);
        assert_eq!(nnue.get_output(pos.board.turn), -1);
        assert_eq!(nnue.get_output(BLACK), 5);
    }

    fn check_move_tree(
        pos: &mut Position,
        nnue: &mut Nnue,
        depth: usize,
        move_gen: &MoveGen,
        zobrist: &Zobrist,
        check: &impl Fn(&mut Nnue, &Board, u32, &str),
    ) {
        let (start, end) = pos.search_move_bounds();
        for i in start..end {
            let mov = pos.move_arr[i];
            pos.make_move(mov, true, true, false, move_gen, zobrist);
            nnue.efficient_update(mov);
            check(nnue, &pos.board, mov, "make");
            if depth > 1 {
                check_move_tree(pos, nnue, depth - 1, move_gen, zobrist, check);
            }
            pos.unmake_move(mov, zobrist);
            nnue.undo_efficient_update(mov);
            check(nnue, &pos.board, mov, "undo");
        }
    }

    #[test]
    fn incremental_updates_match_reconstruction_through_make_and_undo() {
        let move_gen = MoveGen::init();
        let zobrist = Zobrist::default();
        let mut hl_weights = vec![0; INPUT_SIZE * HL_SIZE];
        for feature in 0..INPUT_SIZE {
            let lane = feature % HL_SIZE;
            hl_weights[feature * HL_SIZE + lane] = 1 << (feature / HL_SIZE);
        }
        let hl_biases = [3; HL_SIZE];
        let out_weights: Vec<i32> = (1..=2 * HL_SIZE as i32).collect();
        let out_bias = -11;

        let rebuild = |board: &Board| {
            Nnue::new(
                hl_weights.clone(),
                hl_biases,
                out_weights.clone(),
                out_bias,
                board.clone(),
            )
        };
        let check = |nnue: &mut Nnue, board: &Board, mov: u32, direction: &str| {
            let mut rebuilt = rebuild(board);
            assert_eq!(
                nnue.accumulator.values,
                rebuilt.accumulator.values,
                "{direction} {} at {}",
                _move::to_string(mov, true),
                board_to_fen(board),
            );
            for side in [board.turn, opposite_turn(board.turn)] {
                assert_eq!(
                    nnue.get_output(side),
                    rebuilt.get_output(side),
                    "{direction} {} at {} for side {side}",
                    _move::to_string(mov, true),
                    board_to_fen(board),
                );
            }
        };

        for fen in [
            DEFAULT_FEN,
            "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
            "r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1",
            "r3k2r/8/8/8/8/8/8/R3K2R b KQkq - 0 1",
            "r3k3/1P6/8/8/8/8/8/4K3 w - - 0 1",
            "4k3/8/8/8/8/8/1p6/R3K3 b - - 0 1",
            "4k3/8/8/3pP3/8/8/8/4K3 w - d6 0 1",
            "4k3/8/8/8/3Pp3/8/8/4K3 b - d3 0 1",
        ] {
            let mut pos = Position::from(fen, &move_gen, &zobrist).unwrap();
            let mut nnue = rebuild(&pos.board);
            nnue.get_output(opposite_turn(pos.board.turn));
            check_move_tree(&mut pos, &mut nnue, 2, &move_gen, &zobrist, &check);
        }

        let mut rng = StdRng::seed_from_u64(2026);
        for _ in 0..8 {
            let mut pos = Position::default(&move_gen, &zobrist);
            let mut nnue = rebuild(&pos.board);
            nnue.get_output(opposite_turn(pos.board.turn));
            for _ in 0..40 {
                let legal = pos.legal_search_moves();
                if legal.is_empty() {
                    break;
                }
                let mov = legal[rng.random_range(0..legal.len())];
                pos.make_move(mov, true, false, false, &move_gen, &zobrist);
                nnue.efficient_update(mov);
                check(&mut nnue, &pos.board, mov, "make");
            }
            while let Some(&mov) = pos.played_moves_stack.last() {
                pos.unmake_move(mov, &zobrist);
                nnue.undo_efficient_update(mov);
                check(&mut nnue, &pos.board, mov, "undo");
            }
        }
    }
}

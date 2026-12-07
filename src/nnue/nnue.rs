use std::{mem::size_of, sync::OnceLock};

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
const HIDDEN_WEIGHTS: usize = INPUT_SIZE * HL_SIZE;
const WEIGHT_BYTES: usize = (HIDDEN_WEIGHTS + 3 * HL_SIZE + 1) * size_of::<i32>();

#[derive(Clone)]
pub struct Nnue {
    accumulator: Accumulator,
    output: Output,
}

impl Nnue {
    pub(crate) fn embedded(board: &Board) -> Self {
        static NETWORK: OnceLock<Nnue> = OnceLock::new();
        let mut network = NETWORK
            .get_or_init(|| {
                Self::load(include_bytes!("network.nnue"), [0; 12])
                    .expect("embedded NNUE weights must be valid")
            })
            .clone();
        network.add_pieces(board.pieces);
        network
    }

    /// Loads little-endian i32 parameters in exporter order for the starting board.
    pub fn from_bytes(bytes: &[u8], board: Board) -> Result<Self, &'static str> {
        Self::load(bytes, board.pieces)
    }

    fn load(bytes: &[u8], pieces: [u64; 12]) -> Result<Self, &'static str> {
        if bytes.len() != WEIGHT_BYTES {
            return Err("Incorrect NNUE weight file length");
        }

        let mut words = bytes
            .chunks_exact(size_of::<i32>())
            .map(|word| i32::from_le_bytes(word.try_into().unwrap()));
        let hl_weights: Vec<_> = words.by_ref().take(HIDDEN_WEIGHTS).collect();
        let hl_biases = std::array::from_fn(|_| words.next().unwrap());
        let out_weights: Vec<_> = words.by_ref().take(2 * HL_SIZE).collect();
        let out_bias = words.next().unwrap();

        let mut max_weights = [0; HL_SIZE];
        for feature in hl_weights.chunks_exact(HL_SIZE) {
            for (max_weight, &weight) in max_weights.iter_mut().zip(feature) {
                *max_weight = (*max_weight).max(i64::from(weight).abs());
            }
        }
        let limit = i64::from(i32::MAX);
        // The exporter bounds each lane by one active feature per square.
        if max_weights
            .into_iter()
            .zip(hl_biases)
            .any(|(weight, bias)| 64 * weight + i64::from(bias).abs() > limit)
        {
            return Err("NNUE hidden accumulator may overflow");
        }

        let output_weight_sum: i64 = out_weights.iter().map(|&w| i64::from(w).abs()).sum();
        if i64::from(HIDDEN_SCALE) * output_weight_sum + i64::from(out_bias).abs() > limit {
            return Err("NNUE output accumulator may overflow");
        }

        Ok(Self::with_pieces(
            hl_weights,
            hl_biases,
            out_weights,
            out_bias,
            pieces,
        ))
    }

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
        Self::with_pieces(hl_weights, hl_biases, out_weights, out_bias, board.pieces)
    }

    fn with_pieces(
        hl_weights: Vec<i32>,
        hl_biases: [i32; HL_SIZE],
        out_weights: Vec<i32>,
        out_bias: i32,
        pieces: [u64; 12],
    ) -> Self {
        assert_eq!(hl_weights.len(), HIDDEN_WEIGHTS, "first-layer weights");
        assert_eq!(out_weights.len(), 2 * HL_SIZE, "output weights");
        let mut network = Self {
            accumulator: Accumulator {
                values: [hl_biases; 2],
                weights: hl_weights.into(),
            },
            output: Output {
                cached: None,
                weights: out_weights.into(),
                bias: out_bias,
            },
        };
        network.add_pieces(pieces);
        network
    }

    fn add_pieces(&mut self, pieces: [u64; 12]) {
        for (piece, mut squares) in pieces.into_iter().enumerate() {
            while squares != 0 {
                self.accumulator.add(piece, pop_lsb(&mut squares) as usize);
            }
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
            self.accumulator
                .move_piece((moved_piece, from), (to_piece, to));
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
            self.accumulator.move_piece((rook, from), (rook, to));
        }

        // Restore special-move features before reversing the mover's changes.
        if UNDO {
            self.accumulator
                .move_piece((to_piece, to), (moved_piece, from));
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
#[path = "../../tests/unit/nnue_tests.rs"]
mod tests;

use std::{mem::size_of, sync::OnceLock};

use crate::{
    nnue::{
        accumulator::{Accumulator, HiddenValues, HL_SIZE},
        output::Output,
    },
    repr::{_move, bitboard::pop_lsb, board::Board},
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
    descendants: Vec<HiddenValues>,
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

        let accumulator = Accumulator::new(hl_weights, hl_biases)?;
        let output_weight_sum: i64 = out_weights.iter().map(|&w| i64::from(w).abs()).sum();
        if i64::from(HIDDEN_SCALE) * output_weight_sum + i64::from(out_bias).abs()
            > i64::from(i32::MAX)
        {
            return Err("NNUE output accumulator may overflow");
        }

        Ok(Self::with_pieces(
            accumulator,
            out_weights,
            out_bias,
            pieces,
        ))
    }

    /// Expects hidden parameters, output weights, and output bias rounded after
    /// multiplying by `HIDDEN_SCALE`, `OUTPUT_WEIGHT_SCALE`, and `OUTPUT_SCALE`, respectively.
    /// Output weights use mover-relative training targets and read the mover's lanes first.
    /// Panics if the hidden parameters could overflow an accumulator lane.
    pub fn new(
        hl_weights: Vec<i32>,
        hl_biases: [i32; HL_SIZE],
        out_weights: Vec<i32>,
        out_bias: i32,
        board: Board,
    ) -> Self {
        assert_eq!(hl_weights.len(), HIDDEN_WEIGHTS, "first-layer weights");
        let accumulator = Accumulator::new(hl_weights, hl_biases).unwrap();
        Self::with_pieces(accumulator, out_weights, out_bias, board.pieces)
    }

    fn with_pieces(
        accumulator: Accumulator,
        out_weights: Vec<i32>,
        out_bias: i32,
        pieces: [u64; 12],
    ) -> Self {
        assert_eq!(out_weights.len(), 2 * HL_SIZE, "output weights");
        let mut network = Self {
            accumulator,
            descendants: Vec::new(),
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

    /// Rewinds to a ply relative to the initialized board.
    #[inline]
    pub fn rewind(&mut self, ply: usize) {
        if self.descendants.len() > ply {
            self.descendants.truncate(ply);
            self.output.cached = None;
        }
    }

    /// Evaluates moves from the initialized board. Rewind to the common parent before evaluating a sibling branch.
    pub fn get_output(&mut self, side_to_move: u32, search_moves: &[u32]) -> i32 {
        for &mov in &search_moves[self.descendants.len()..] {
            let parent = self.descendants.last().unwrap_or(&self.accumulator.values);
            let values = if mov == _move::NULL_MOVE {
                *parent
            } else {
                self.output.cached = None;
                self.accumulator.after_move(parent, mov)
            };
            self.descendants.push(values);
        }
        let values = self.descendants.last().unwrap_or(&self.accumulator.values);
        self.output.value(values, side_to_move)
    }

    #[inline]
    /// CReLU
    pub fn activate(v: i32) -> i32 {
        v.clamp(0, HIDDEN_SCALE)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/nnue_tests.rs"]
mod tests;

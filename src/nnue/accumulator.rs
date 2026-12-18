use std::sync::Arc;

use crate::repr::types::NOF_PIECE_TYPES_U;

pub const HL_SIZE: usize = 256;

#[derive(Clone)]
pub struct Accumulator {
    pub values: [[i16; HL_SIZE]; 2],
    pub weights: Arc<[i16]>,
}

impl Accumulator {
    pub(super) fn new(weights: Vec<i32>, biases: [i32; HL_SIZE]) -> Result<Self, &'static str> {
        let mut max_weights = [0; HL_SIZE];
        for feature in weights.chunks_exact(HL_SIZE) {
            for (max_weight, &weight) in max_weights.iter_mut().zip(feature) {
                *max_weight = (*max_weight).max(i64::from(weight).abs());
            }
        }
        // Even during capture and undo, the feature count stays within the pre-capture piece count.
        if max_weights
            .into_iter()
            .zip(biases)
            .any(|(weight, bias)| 64 * weight + i64::from(bias).abs() > i64::from(i16::MAX))
        {
            return Err("NNUE hidden accumulator may overflow");
        }

        Ok(Self {
            values: [biases.map(|bias| bias as i16); 2],
            weights: weights.into_iter().map(|weight| weight as i16).collect(),
        })
    }

    #[inline]
    pub fn subtract(&mut self, piece: usize, square: usize) {
        self.update::<false>(piece, square);
    }

    #[inline]
    pub fn add(&mut self, piece: usize, square: usize) {
        self.update::<true>(piece, square);
    }

    #[inline]
    pub(crate) fn move_piece(&mut self, from: (usize, usize), to: (usize, usize)) {
        let from = Self::feature_offsets(from.0, from.1);
        let to = Self::feature_offsets(to.0, to.1);
        for ((lanes, from), to) in self.values.iter_mut().zip(from).zip(to) {
            let removed = &self.weights[from..from + HL_SIZE];
            let added = &self.weights[to..to + HL_SIZE];
            for ((lane, &removed), &added) in lanes.iter_mut().zip(removed).zip(added) {
                *lane = *lane - removed + added;
            }
        }
    }

    #[inline]
    fn feature_offsets(piece: usize, square: usize) -> [usize; 2] {
        let swapped_piece = if piece < NOF_PIECE_TYPES_U {
            piece + NOF_PIECE_TYPES_U
        } else {
            piece - NOF_PIECE_TYPES_U
        };
        [
            (piece * 64 + square) * HL_SIZE,
            (swapped_piece * 64 + (square ^ 56)) * HL_SIZE,
        ]
    }

    #[inline]
    fn update<const ADD: bool>(&mut self, piece: usize, square: usize) {
        for (lanes, start) in self
            .values
            .iter_mut()
            .zip(Self::feature_offsets(piece, square))
        {
            let weights = &self.weights[start..start + HL_SIZE];
            for (lane, &weight) in lanes.iter_mut().zip(weights) {
                if ADD {
                    *lane += weight;
                } else {
                    *lane -= weight;
                }
            }
        }
    }
}

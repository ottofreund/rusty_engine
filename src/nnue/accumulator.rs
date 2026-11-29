use crate::repr::types::{BLACK, NOF_PIECE_TYPES_U, WHITE};

pub const HL_SIZE: usize = 256;

pub struct Accumulator {
    pub values: [[i32; HL_SIZE]; 2],
    pub weights: Vec<i32>,
}

impl Accumulator {
    #[inline]
    pub fn subtract(&mut self, piece: usize, square: usize) {
        self.update::<false>(piece, square);
    }

    #[inline]
    pub fn add(&mut self, piece: usize, square: usize) {
        self.update::<true>(piece, square);
    }

    #[inline]
    fn update<const ADD: bool>(&mut self, piece: usize, square: usize) {
        let swapped_piece = if piece < NOF_PIECE_TYPES_U {
            piece + NOF_PIECE_TYPES_U
        } else {
            piece - NOF_PIECE_TYPES_U
        };
        let white_feature = piece * 64 + square;
        let black_feature = swapped_piece * 64 + (square ^ 56);
        for (side, feature) in [(WHITE, white_feature), (BLACK, black_feature)] {
            let start = feature * HL_SIZE;
            let weights = &self.weights[start..start + HL_SIZE];
            for (lane, &weight) in self.values[side as usize].iter_mut().zip(weights) {
                if ADD {
                    *lane += weight;
                } else {
                    *lane -= weight;
                }
            }
        }
    }
}

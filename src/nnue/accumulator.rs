use std::sync::Arc;

use crate::repr::{
    _move,
    types::{B_PAWN_U, B_ROOK_U, NOF_PIECE_TYPES_U, W_PAWN_U, W_ROOK_U},
};

pub const HL_SIZE: usize = 256;
pub(super) type HiddenValues = [[i16; HL_SIZE]; 2];

#[derive(Clone)]
pub struct Accumulator {
    pub values: HiddenValues,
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
        // Removing features before adding them keeps every partial sum within 64 features.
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
    pub(super) fn after_move(&self, parent: &HiddenValues, mov: u32) -> HiddenValues {
        let from = _move::get_init(mov) as usize;
        let to = _move::get_target(mov) as usize;
        let piece = _move::get_moved_piece(mov) as usize;
        let to_piece = _move::lift_promotion_piece(mov).map_or(piece, |piece| piece as usize);
        let from = Self::feature_offsets(piece, from);
        let target = Self::feature_offsets(to_piece, to);

        if let Some(captured) = _move::eaten_piece(mov) {
            let (piece, square) = if _move::is_en_passant(mov) {
                if _move::is_white_move(mov) {
                    (B_PAWN_U, to - 8)
                } else {
                    (W_PAWN_U, to + 8)
                }
            } else {
                (captured as usize, to)
            };
            self.apply(
                parent,
                [from, Self::feature_offsets(piece, square)],
                [target],
            )
        } else if _move::is_castle(mov) {
            let rook = if _move::is_white_move(mov) {
                W_ROOK_U
            } else {
                B_ROOK_U
            };
            let rook_from = Self::feature_offsets(rook, _move::get_rook_from(mov));
            let rook_to = Self::feature_offsets(rook, _move::get_rook_to(mov));
            self.apply(parent, [from, rook_from], [target, rook_to])
        } else {
            self.apply(parent, [from], [target])
        }
    }

    #[inline]
    fn apply<const REMOVED: usize, const ADDED: usize>(
        &self,
        parent: &HiddenValues,
        removed: [[usize; 2]; REMOVED],
        added: [[usize; 2]; ADDED],
    ) -> HiddenValues {
        std::array::from_fn(|side| {
            let weights = |offsets: [usize; 2]| {
                self.weights[offsets[side]..]
                    .first_chunk::<HL_SIZE>()
                    .unwrap()
            };
            let removed = removed.map(weights);
            let added = added.map(weights);

            std::array::from_fn(|lane| {
                let mut value = parent[side][lane];
                for weights in removed {
                    value -= weights[lane];
                }
                for weights in added {
                    value += weights[lane];
                }
                value
            })
        })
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

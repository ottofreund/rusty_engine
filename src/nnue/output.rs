use std::sync::Arc;

use crate::{
    nnue::{
        accumulator::HL_SIZE,
        nnue::{Nnue, OUTPUT_SCALE},
    },
    repr::types::opposite_turn,
};

#[derive(Clone)]
pub struct Output {
    pub cached: Option<(u32, i32)>,
    pub weights: Arc<[i32]>,
    pub bias: i32,
}

impl Output {
    pub fn value(&mut self, unactivated_in: &[[i16; HL_SIZE]; 2], side_to_move: u32) -> i32 {
        if let Some((side, value)) = self.cached {
            if side == side_to_move {
                return value;
            }
        }

        let (mover_weights, opponent_weights) = self.weights.split_at(HL_SIZE);
        let mut sum = self.bias;
        for (side, weights) in [
            (side_to_move, mover_weights),
            (opposite_turn(side_to_move), opponent_weights),
        ] {
            for (&lane, &weight) in unactivated_in[side as usize].iter().zip(weights) {
                sum += Nnue::activate(i32::from(lane)) * weight;
            }
        }
        let score = sum / OUTPUT_SCALE;
        self.cached = Some((side_to_move, score));
        score
    }
}

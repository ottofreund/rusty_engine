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

        let score = self.evaluate(unactivated_in, side_to_move);
        self.cached = Some((side_to_move, score));
        score
    }

    #[inline]
    fn evaluate(&self, lanes: &[[i16; HL_SIZE]; 2], side: u32) -> i32 {
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx2") {
            // SAFETY: the CPU supports the target feature used by this function.
            return unsafe { self.evaluate_avx2(lanes, side) };
        }
        self.dot_product(lanes, side)
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    unsafe fn evaluate_avx2(&self, lanes: &[[i16; HL_SIZE]; 2], side: u32) -> i32 {
        self.dot_product(lanes, side)
    }

    #[inline(always)]
    fn dot_product(&self, unactivated_in: &[[i16; HL_SIZE]; 2], side_to_move: u32) -> i32 {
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
        sum / OUTPUT_SCALE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatched_output_matches_portable_arithmetic() {
        let mut output = Output {
            cached: None,
            weights: (0..2 * HL_SIZE)
                .map(|i| (i as i32 * 1031 % 131071) - 65535)
                .collect(),
            bias: -20667,
        };
        for offset in [-128, 0, 128, 256] {
            let lanes = std::array::from_fn(|side| {
                std::array::from_fn(|i| i as i16 + offset - side as i16 * 97)
            });
            for side in [0, 1] {
                assert_eq!(output.value(&lanes, side), output.dot_product(&lanes, side));
            }
        }
    }
}

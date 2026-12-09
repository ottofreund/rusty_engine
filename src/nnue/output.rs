use std::sync::Arc;

use crate::{
    nnue::{
        accumulator::HL_SIZE,
        nnue::{Nnue, HIDDEN_SCALE, OUTPUT_SCALE},
    },
    repr::types::opposite_turn,
};

const REQUANTIZED_SCALE: i32 = 63;
const MAX_WEIGHT: u32 = u8::MAX as u32;

#[derive(Clone)]
pub struct Output {
    pub cached: Option<(u32, i32)>,
    pub weights: Arc<[i16]>,
    pub bias: i32,
}

impl Output {
    pub(super) fn new(weights: Vec<i32>, bias: i32) -> Result<Self, &'static str> {
        // The power-of-two denominator makes the rescaling exact in f64.
        let scale = f64::from(REQUANTIZED_SCALE) / f64::from(OUTPUT_SCALE);
        let requantize = |value| (f64::from(value) * scale).round_ties_even() as i32;
        let bias = requantize(bias);
        let mut weight_sum = 0_i64;
        let mut quantized_weights = Vec::with_capacity(weights.len());
        for weight in weights {
            let weight = requantize(weight);
            let magnitude = weight.unsigned_abs();
            if magnitude > MAX_WEIGHT {
                return Err("NNUE output weight magnitude exceeds 255 after requantization");
            }
            weight_sum += i64::from(magnitude);
            quantized_weights.push(weight as i16);
        }
        if i64::from(HIDDEN_SCALE) * weight_sum + i64::from(bias).abs() > i64::from(i32::MAX) {
            return Err("NNUE output accumulator may overflow");
        }

        Ok(Self {
            cached: None,
            weights: quantized_weights.into(),
            bias,
        })
    }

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
                let activation = Nnue::activate(i32::from(lane)) as u16;
                sum += i32::from(activation) * i32::from(weight);
            }
        }
        let score = sum / REQUANTIZED_SCALE;
        self.cached = Some((side_to_move, score));
        score
    }
}

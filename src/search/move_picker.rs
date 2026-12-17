use crate::repr::{_move::*, move_gen::MoveGen, position::Position};

use super::{search_data::SearchData, see::PIECE_MATERIAL_VALUE};

pub(super) struct MovePicker {
    priority: [u32; 2],
    scored: bool,
}

impl MovePicker {
    pub fn new(first: u32, second: u32) -> Self {
        Self {
            priority: [
                first,
                if move_eq(first, second) {
                    NULL_MOVE
                } else {
                    second
                },
            ],
            scored: false,
        }
    }

    // Keep the searched prefix intact for history updates.
    pub fn prune_quiets(
        &self,
        pos: &mut Position,
        data: &mut SearchData,
        move_gen: &MoveGen,
        mut start: usize,
        mut end: usize,
    ) -> usize {
        let info = move_gen.check_info(&pos.board);
        while start < end {
            let mov = pos.move_arr[start];
            if !is_eating(mov)
                && !is_promotion(mov)
                && !is_castle(mov)
                && !self.priority.iter().any(|&m| move_eq(mov, m))
                && !move_gen.gives_check(&pos.board, &info, mov)
            {
                end -= 1;
                pos.move_arr.swap(start, end);
                data.move_scores.swap(start, end);
            } else {
                start += 1;
            }
        }
        end
    }

    pub fn pick(
        &mut self,
        pos: &mut Position,
        data: &mut SearchData,
        move_gen: &MoveGen,
        ply: usize,
        start: usize,
        end: usize,
    ) -> u32 {
        let moves = &mut pos.move_arr[start..end];
        for priority in &mut self.priority {
            if *priority != NULL_MOVE {
                let index = moves.iter().position(|&m| move_eq(m, *priority)).unwrap();
                *priority = NULL_MOVE;
                moves.swap(0, index);
                return moves[0];
            }
        }

        // Wait for the PV and TT moves to fail before scoring the remaining siblings.
        if !self.scored {
            for (i, mov) in moves.iter_mut().enumerate() {
                let score = if is_eating(*mov) {
                    if !is_positive_see(*mov) && !is_negative_see(*mov) {
                        *mov = if data.see_helper.see_positive(*mov, &pos.board, move_gen) {
                            with_positive_see(*mov)
                        } else {
                            with_negative_see(*mov)
                        };
                    }
                    let victim = PIECE_MATERIAL_VALUE[eaten_piece(*mov).unwrap() as usize];
                    let attacker = PIECE_MATERIAL_VALUE[get_moved_piece(*mov) as usize];
                    let base = if is_positive_see(*mov) {
                        100_000
                    } else {
                        -100_000
                    };
                    base + 16 * i32::from(victim) - i32::from(attacker.min(1000))
                        + data.capture_score(*mov)
                } else if is_promotion(*mov) {
                    100_000
                } else if data.killers.get(ply) == Some(mov) {
                    50_000
                } else {
                    data.quiet_score(pos.board.turn, *mov, &pos.played_moves_stack)
                };
                data.move_scores[start + i] = score
                    + if is_promotion(*mov) {
                        16 * i32::from(PIECE_MATERIAL_VALUE[get_promotion_piece(*mov) as usize])
                    } else {
                        0
                    };
            }
            self.scored = true;
        }

        let scores = &mut data.move_scores[start..end];
        let mut best = 0;
        for i in 1..scores.len() {
            if scores[i] > scores[best] {
                best = i;
            }
        }
        scores.swap(0, best);
        moves.swap(0, best);
        moves[0]
    }
}

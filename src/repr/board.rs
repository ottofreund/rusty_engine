use crate::{
    repr::{
        _move::NULL_MOVE,
        move_gen::{add_en_passant, MoveGen},
        types::{
            opposite_turn, B_BISHOP_U, B_KING, B_KING_U, B_KNIGHT_U, B_PAWN_U, B_QUEEN_U, B_ROOK_U,
            WHITE, W_BISHOP_U, W_KING, W_KING_U, W_KNIGHT_U, W_PAWN_U, W_QUEEN_U, W_ROOK_U,
        },
    },
    search::eval::{MAX_LATE_GAME_PHASE, PHASE_MULTIPLIERS},
};

pub const FILES: [u64; 8] = [
    72340172838076673,
    144680345676153346,
    289360691352306692,
    578721382704613384,
    1157442765409226768,
    2314885530818453536,
    4629771061636907072,
    0x8080808080808080,
];
pub const RANKS: [u64; 8] = [
    0xFF,
    65280,
    0xFF0000,
    0xFF000000,
    0xFF00000000,
    0xFF0000000000,
    0xFF000000000000,
    0xFF00000000000000,
];
pub const EDGES: u64 = FILES[0] | FILES[7] | RANKS[0] | RANKS[7];
pub(crate) const DARK_SQUARES: u64 = 0xAA55_AA55_AA55_AA55;
/// Mutable state board representing a legal chess position
#[derive(Clone, Debug)]
pub struct Board {
    pub pieces: [u64; 12],
    pub white_occupation: u64,
    pub black_occupation: u64,
    pub white_attacks: u64, //includes own squares (protected)
    pub black_attacks: u64,
    pub ep_square: Option<u32>, //doesn't guarantee en passant take exists
    pub turn: u32,
    pub nof_checkers: u32,
    pub check_block_sqrs: u64,
    pub white_pinned: u64, //bitboard of white's pinned pieces
    pub black_pinned: u64,
    //if white_pinned[sqr], then white_pinned_restrictions[sqr] contains squares that keep the pin (don't expose king)
    pub white_pinned_restrictions: [u64; 64],
    pub black_pinned_restrictions: [u64; 64],
    pub meta_attacks: u64, //when checked by scanner, this contains the squares behind the king
    pub late_game_phase: usize,
    phase_material: usize,
    pub major_minor_count: u32,
    pub half_move_clock: u32,
    ws: u32, //white short castling right distance
    wl: u32, //semaphore-like usage or "castling distance"
    bs: u32, //if 0, then has right else, num tells how many moves ago you had the right
    bl: u32,
}

impl Board {
    ///Returns bb with both black and white occupations toggled.
    #[inline]
    pub fn total_occupation(&self) -> u64 {
        return self.white_occupation | self.black_occupation;
    }

    #[inline]
    pub fn is_occupied(&self, sqr: u32) -> bool {
        return self.is_white_occupied(sqr) || self.is_black_occupied(sqr);
    }

    pub fn is_occupied_by(&self, sqr: u32, by: u32) -> bool {
        if by == WHITE {
            return self.is_white_occupied(sqr);
        } else {
            return self.is_black_occupied(sqr);
        }
    }

    #[inline]
    pub fn is_white_occupied(&self, sqr: u32) -> bool {
        return (self.white_occupation & (1 << sqr)) != 0;
    }

    #[inline]
    pub fn is_black_occupied(&self, sqr: u32) -> bool {
        return (self.black_occupation & (1 << sqr)) != 0;
    }

    /// Gets piece of **owner** color at **sqr**. <br/>
    /// Expects that contains piece, panics if doesn't. <br/>
    /// Should only be used after checking occupany with is_{color}_occupied -method.
    pub fn get_piece_type_at(&self, sqr: u32, owner: u32) -> u32 {
        return self
            .lift_piece_type_at(sqr, owner)
            .expect("sqr wasn't occupied although expected");
    }

    /// Lifts piece of **owner** color at **sqr**. <br/>
    /// Some(piece) if exists, None if no piece
    pub fn lift_piece_type_at(&self, sqr: u32, owner: u32) -> Option<u32> {
        //iterate through all piece bitboards of owner until found
        let mut p: usize;
        let e: usize;
        if owner == WHITE {
            p = W_PAWN_U;
            e = B_PAWN_U;
        } else {
            p = B_PAWN_U;
            e = self.pieces.len();
        }
        while p < e {
            if self.pieces[p] & (1 << sqr) != 0 {
                //found
                break;
            }
            p += 1
        }
        if p == e {
            return None;
        } else {
            return Some(p as u32);
        }
    }
    ///Gets the idx of king's square for **side**.
    pub fn get_king_sqr_idx(&self, side: u32) -> u32 {
        if side == WHITE {
            return self.pieces[W_KING_U].trailing_zeros();
        } else {
            return self.pieces[B_KING_U].trailing_zeros();
        }
    }

    ///called when making a move
    pub fn update_castling_rights_make(
        &mut self,
        from: u32,
        to: u32,
        is_white_turn: bool,
        moved_piece: u32,
    ) {
        let short_dist: &mut u32;
        let short_corner_idx: u32;
        let long_dist: &mut u32;
        let long_corner_idx: u32;
        let king_piece_idx: u32;
        let non_mover_s_dist: &mut u32;
        let non_mover_l_dist: &mut u32;
        let non_mover_s_corner_idx: u32;
        let non_mover_l_corner_idx: u32;
        if is_white_turn {
            short_dist = &mut self.ws;
            long_dist = &mut self.wl;
            short_corner_idx = 7;
            long_corner_idx = 0;
            king_piece_idx = W_KING;
            non_mover_s_dist = &mut self.bs;
            non_mover_l_dist = &mut self.bl;
            non_mover_s_corner_idx = 63;
            non_mover_l_corner_idx = 56;
        } else {
            short_dist = &mut self.bs;
            long_dist = &mut self.bl;
            short_corner_idx = 63;
            long_corner_idx = 56;
            king_piece_idx = B_KING;
            non_mover_s_dist = &mut self.ws;
            non_mover_l_dist = &mut self.wl;
            non_mover_s_corner_idx = 7;
            non_mover_l_corner_idx = 0;
        }
        let short_right: bool = *short_dist == 0;
        let long_right: bool = *long_dist == 0;
        //update for mover
        if moved_piece == king_piece_idx {
            *short_dist += 1;
            *long_dist += 1;
        } else {
            //check individual rights
            if !short_right || from == short_corner_idx || to == short_corner_idx {
                //check if from or to corresponding corner or already lost short right
                *short_dist += 1;
            }
            if !long_right || from == long_corner_idx || to == long_corner_idx {
                *long_dist += 1;
            }
        }
        //update for non-mover
        let non_mover_short_right: bool = *non_mover_s_dist == 0;
        let non_mover_long_right: bool = *non_mover_l_dist == 0;
        if !non_mover_short_right || to == non_mover_s_corner_idx {
            *non_mover_s_dist += 1;
        }
        if !non_mover_long_right || to == non_mover_l_corner_idx {
            *non_mover_l_dist += 1;
        }
        return;
    }

    ///Called when unmaking a move
    pub fn update_castling_rights_unmake(&mut self) {
        if self.ws != 0 {
            self.ws -= 1;
        }
        if self.wl != 0 {
            self.wl -= 1;
        }
        if self.bs != 0 {
            self.bs -= 1;
        }
        if self.bl != 0 {
            self.bl -= 1;
        }
        return;
    }

    /// Only called during initialization
    fn phase_material_from_pieces(pieces: &[u64; 12]) -> usize {
        pieces
            .iter()
            .zip(PHASE_MULTIPLIERS)
            .map(|(piece_bb, multiplier)| piece_bb.count_ones() as usize * multiplier as usize)
            .sum()
    }

    /// Incremental update to phase
    pub(crate) fn update_late_game_phase(
        &mut self,
        removed_piece: Option<usize>,
        added_piece: Option<usize>,
    ) {
        let removed_phase = removed_piece.map_or(0, |piece| PHASE_MULTIPLIERS[piece] as usize);
        let added_phase = added_piece.map_or(0, |piece| PHASE_MULTIPLIERS[piece] as usize);

        if removed_phase == added_phase {
            return;
        }

        self.phase_material -= removed_phase;
        self.phase_material += added_phase;
        self.late_game_phase = MAX_LATE_GAME_PHASE.saturating_sub(self.phase_material);
    }

    pub fn default_board(move_gen: &MoveGen) -> Self {
        let pieces: [u64; 12] = [
            65280,
            66,
            36,
            129,
            8,
            16,
            71776119061217280,
            4755801206503243776,
            2594073385365405696,
            9295429630892703744,
            576460752303423488,
            1152921504606846976,
        ];
        let white_occupation: u64 = 0xFFFF;
        let black_occupation: u64 = 0xFFFF000000000000;
        let ep_square: Option<u32> = None;
        let (ws, wl, bs, bl) = (0, 0, 0, 0);
        let turn: u32 = WHITE;
        let major_minor_count: u32 = 14;
        let half_move_clock: u32 = 0;
        return Board::board_with(
            pieces,
            white_occupation,
            black_occupation,
            turn,
            ws,
            wl,
            bs,
            bl,
            ep_square,
            major_minor_count,
            move_gen,
            half_move_clock,
        );
    }

    ///Returns filled in valid state board after taking minimal positional information.
    pub fn board_with(
        pieces: [u64; 12],
        white_occupation: u64,
        black_occupation: u64,
        turn: u32,
        ws: u32,
        wl: u32,
        bs: u32,
        bl: u32,
        ep_square: Option<u32>,
        major_minor_count: u32,
        move_gen: &MoveGen,
        half_move_clock: u32,
    ) -> Self {
        let phase_material = Self::phase_material_from_pieces(&pieces);
        let late_game_phase = MAX_LATE_GAME_PHASE.saturating_sub(phase_material);
        let mut res: Board = Self {
            pieces,
            white_occupation,
            black_occupation,
            white_attacks: 0,
            black_attacks: 0,
            ep_square,
            ws,
            wl,
            bs,
            bl,
            turn,
            white_pinned: 0,
            black_pinned: 0,
            white_pinned_restrictions: [0u64; 64],
            black_pinned_restrictions: [0u64; 64],
            nof_checkers: 0,
            check_block_sqrs: 0,
            meta_attacks: 0,
            late_game_phase,
            phase_material,
            major_minor_count,
            half_move_clock,
        }; //set computable to some defaults and compute now to get correct vals
        let non_mover_attacks: u64 = move_gen.compute_attacked(&mut res, opposite_turn(turn));
        if turn == WHITE {
            res.black_attacks = non_mover_attacks
        } else {
            res.white_attacks = non_mover_attacks
        }
        move_gen.compute_pinned(&mut res, turn);
        //now in valid state
        return res;
    }

    ///white has short castle right
    pub fn ws(&self) -> bool {
        return self.ws == 0;
    }
    ///white has long castle right
    pub fn wl(&self) -> bool {
        return self.wl == 0;
    }
    ///black has short castle right
    pub fn bs(&self) -> bool {
        return self.bs == 0;
    }
    ///black has long castle right
    pub fn bl(&self) -> bool {
        return self.bl == 0;
    }
    ///Is there a legal en passant capture in this pos?
    fn no_legal_en_passant(&self, move_gen: &MoveGen) -> bool {
        if self.ep_square.is_some() {
            let mut eps: [u32; 2] = [NULL_MOVE; 2];
            let generated: usize = add_en_passant(self, self.turn, &mut eps, 0);

            return eps[0..generated]
                .iter()
                .filter(|ep| move_gen.pseudolegal_is_legal(**ep, self))
                .count()
                == 0;
        } else {
            return true;
        }
    }

    pub(crate) fn repetition_ep(&self, move_gen: &MoveGen) -> Option<u32> {
        if self.no_legal_en_passant(move_gen) {
            None
        } else {
            self.ep_square
        }
    }

    pub fn is_fifty_move_draw(&self) -> bool {
        return self.half_move_clock >= 100;
    }

    #[inline]
    pub(crate) fn has_non_pawn_material(&self) -> bool {
        if self.turn == WHITE {
            self.white_occupation & !(self.pieces[W_PAWN_U] | self.pieces[W_KING_U]) != 0
        } else {
            self.black_occupation & !(self.pieces[B_PAWN_U] | self.pieces[B_KING_U]) != 0
        }
    }

    #[inline]
    pub(crate) fn has_insufficient_material(&self) -> bool {
        let pieces = &self.pieces;
        if pieces[W_PAWN_U] | pieces[B_PAWN_U] != 0
            || pieces[W_ROOK_U] | pieces[B_ROOK_U] | pieces[W_QUEEN_U] | pieces[B_QUEEN_U] != 0
        {
            return false;
        }

        let knights = pieces[W_KNIGHT_U] | pieces[B_KNIGHT_U];
        let bishops = pieces[W_BISHOP_U] | pieces[B_BISHOP_U];
        if knights != 0 {
            return bishops == 0 && knights.is_power_of_two();
        }
        bishops & DARK_SQUARES == 0 || bishops & !DARK_SQUARES == 0
    }

    pub fn eq(&self, other: &Self, move_gen: &MoveGen) -> bool {
        return self.pieces == other.pieces
            && self.turn == other.turn
            && self.ws() == other.ws()
            && self.wl() == other.wl()
            && self.bs() == other.bs()
            && self.bl() == other.bl()
            && self.repetition_ep(move_gen) == other.repetition_ep(move_gen); //only if en passant capture is actually possible
    }
}

impl std::fmt::Display for Board {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const PIECE_CHARS: [char; 12] =
            ['P', 'N', 'B', 'R', 'Q', 'K', 'p', 'n', 'b', 'r', 'q', 'k'];

        writeln!(f, "    a b c d e f g h")?;
        writeln!(f, "  +-----------------+")?;

        for rank in (0..8).rev() {
            write!(f, "{} | ", rank + 1)?;

            for file in 0..8 {
                let square = rank * 8 + file;
                let piece = self
                    .pieces
                    .iter()
                    .position(|bitboard| bitboard & (1u64 << square) != 0)
                    .map_or('.', |piece_idx| PIECE_CHARS[piece_idx]);

                write!(f, "{piece}")?;
                if file < 7 {
                    write!(f, " ")?;
                }
            }

            writeln!(f, " | {}", rank + 1)?;
        }

        writeln!(f, "  +-----------------+")?;
        write!(f, "    a b c d e f g h")
    }
}

pub const FILE_CHARS: [&str; 8] = ["a", "b", "c", "d", "e", "f", "g", "h"];

pub fn square_to_string(sqr_idx: u32) -> String {
    let mut res: String = String::new();
    res.push_str(FILE_CHARS[(sqr_idx % 8) as usize]);
    let rank: u32 = sqr_idx / 8 + 1;
    res.push_str(&rank.to_string());
    return res;
}

#[cfg(test)]
mod tests {
    use super::MoveGen;
    use crate::utils::fen_tool::fen_to_board;

    #[test]
    fn detects_insufficient_material_from_piece_squares() {
        let move_gen = MoveGen::init();
        for (fen, expected) in [
            ("7k/8/8/8/8/8/8/K7 w - - 0 1", true),
            ("7k/8/8/8/8/8/8/K2B4 w - - 0 1", true),
            ("5n1k/8/8/8/8/8/8/K7 w - - 0 1", true),
            ("5b1k/8/8/6B1/8/4B3/8/K1B5 w - - 0 1", true),
            ("7k/5b2/8/8/8/8/8/K2B4 w - - 0 1", true),
            ("7k/8/8/8/8/4N3/8/K1N5 w - - 0 1", false),
            ("5n1k/8/8/8/8/8/8/K1B5 w - - 0 1", false),
            ("5b1k/8/8/8/8/8/8/K2B4 w - - 0 1", false),
            ("7k/8/8/8/8/8/2P5/K7 w - - 0 1", false),
            ("7k/8/8/8/8/8/8/K1R5 w - - 0 1", false),
            ("7k/4q3/8/8/8/8/8/K7 w - - 0 1", false),
        ] {
            let board = fen_to_board(fen.to_owned(), &move_gen).expect(fen);
            assert_eq!(board.has_insufficient_material(), expected, "{fen}");
        }
    }
}

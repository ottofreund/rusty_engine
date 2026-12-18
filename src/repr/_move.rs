use crate::{repr::{board::square_to_string, types::*}};
//moves are represented with 32 bit integers
//0-5: source square
//6-11: target square
//12: is eating move?
//13: is pawn double push?
//14-17: eaten piece
//18: see is negative?
//19: see is positive?
//20: free
//21: is promotion?
//22-25: promotion piece
//26-29: moved piece
//30: en passant?
//31: mover is white?
//this file contains utility methods for using them

pub const NULL_MOVE: u32 = u32::MAX;
//castling moves:
pub const WHITE_SHORT: u32 = 2483028356; //1 0 0101 0000 0 00 0 0000 0 0 000110 000100
pub const WHITE_LONG: u32 = 2483028100;  //1 0 0101 0000 0 00 0 0000 0 0 000010 000100
pub const BLACK_SHORT: u32 = 738201532;  //0 0 1011 0000 0 00 0 0000 0 0 111110 111100
pub const BLACK_LONG: u32 = 738201276;   //0 0 1011 0000 0 00 0 0000 0 0 111010 111100

///Encode move to u32 <br>
///taken piece idx is found and added after checking pseudolegal is legal to save compute
#[inline]
pub fn create(from: u32, to: u32, is_take: bool, mover: u32, moved_piece: u32) -> u32 {
    let mut res: u32 = from;
    res = res | (to << 6);
    res = res | (moved_piece << 26);
    if is_take {
        res = res | 4096; // toggle 12 bit, signal is eating move
    }
    if mover == WHITE {
        res = res | 2147483648; //toggle most significant bit
    }
    return res;
}
///Castling move creator
#[inline]
pub fn create_castling(mover: u32, is_short: bool) -> u32 {
    if mover == WHITE {
        if is_short {
            return WHITE_SHORT;
        } else {
            return WHITE_LONG;
        }
    } else {
        if is_short {
            return BLACK_SHORT;
        } else {
            return BLACK_LONG;
        }
    }
}

///Pawn double push move
#[inline]
pub fn create_double_push(from: u32, to: u32, mover: u32, moved_piece: u32) -> u32 {
    return create(from, to, false, mover, moved_piece) | 8192; // | 2^13
}

///**to** is the ep_square the pawn ends up on, eaten pawn must be cleared in make_move with some extra logic
#[inline]
pub fn create_en_passant(from: u32, to: u32, mover: u32, moved_piece: u32) -> u32 {
    return create(from, to, true, mover, moved_piece) | 1073741824; // | 2^30
}

/// Promotion move creator
#[inline]
pub fn create_promotion(
    from: u32,
    to: u32,
    is_take: bool,
    promotion_piece: u32,
    mover: u32,
    moved_piece: u32,
) -> u32 {
    return (create(from, to, is_take, mover, moved_piece) | 2097152) | (promotion_piece << 22);
    //2097152 == 2^21
}
///Add all promotions for this pawn to a mutably borrowed move vector **vec**. Doesn't validate input, assumes correct usage
pub fn add_all_promotions(
    from: u32,
    to: u32,
    is_take: bool,
    mover: u32,
    move_arr: &mut [u32],
    move_arr_s_idx: usize,
) {
    let mut p: u32;
    let e: u32;
    let moved_piece: u32;
    //start and end indices of piece based off color. Also moved piece
    if mover == WHITE {
        p = W_KNIGHT;
        e = W_KING;
        moved_piece = W_PAWN;
    } else {
        p = B_KNIGHT;
        e = B_KING;
        moved_piece = B_PAWN;
    };
    let mut i = move_arr_s_idx;
    while p < e {
        move_arr[i] = create_promotion(from, to, is_take, p, mover, moved_piece);
        p += 1;
        i += 1;
    }
}

///Add only queen and knight promotions to a mutably borrowed move vector **vec**. Doesn't validate input, assumes correct usage
pub fn add_search_promotions(
    from: u32,
    to: u32,
    is_take: bool,
    mover: u32,
    move_arr: &mut [u32],
    move_arr_s_idx: usize,
) {
    let moved_pawn_idx: u32;
    let queen_piece_idx: u32;
    let knight_piece_idx: u32;
    if mover == WHITE {
        moved_pawn_idx = W_PAWN;
        queen_piece_idx = W_QUEEN;
        knight_piece_idx = W_KNIGHT;
    } else {
        moved_pawn_idx = B_PAWN;
        queen_piece_idx = B_QUEEN;
        knight_piece_idx = B_KNIGHT;
    }
    move_arr[move_arr_s_idx] =
        create_promotion(from, to, is_take, queen_piece_idx, mover, moved_pawn_idx);
    move_arr[move_arr_s_idx + 1] =
        create_promotion(from, to, is_take, knight_piece_idx, mover, moved_pawn_idx);
    return;
}

//decoding methods
/// Get square moved from / init square
#[inline]
pub fn get_init(mov: u32) -> u32 {
    return mov & 0x3F;
}

///Get square moved to / target square
#[inline]
pub fn get_target(mov: u32) -> u32 {
    return (mov & 0xFC0) >> 6;
}

///Get piece type idx
#[inline]
pub fn get_moved_piece(mov: u32) -> u32 {
    return (mov >> 26) & 0xF;
}

#[inline]
pub fn get_promotion_piece(mov: u32) -> u32 {
    return (mov >> 22) & 0xF;
}

#[inline]
pub fn lift_promotion_piece(mov: u32) -> Option<u32> {
    if is_promotion(mov) {
        return Some(get_promotion_piece(mov));
    } else {
        return None;
    }
}

#[inline]
pub fn is_white_move(mov: u32) -> bool {
    return (mov & 2147483648) > 0; //msb toggled?
}

#[inline]
pub fn is_short_castle(mov: u32) -> bool {
    return mov == WHITE_SHORT || mov == BLACK_SHORT;
}

#[inline]
pub fn is_long_castle(mov: u32) -> bool {
    return mov == WHITE_LONG || mov == BLACK_LONG;
}

#[inline]
pub fn is_castle(mov: u32) -> bool {
    return is_short_castle(mov) || is_long_castle(mov);
}

/// Returns the rook's starting square for a castling move.
#[inline]
pub fn get_rook_from(mov: u32) -> usize {
    match mov {
        WHITE_SHORT => 7,
        WHITE_LONG => 0,
        BLACK_SHORT => 63,
        BLACK_LONG => 56,
        _ => panic!("expected a castling move, got {mov}"),
    }
}

/// Returns the rook's destination square for a castling move.
#[inline]
pub fn get_rook_to(mov: u32) -> usize {
    match mov {
        WHITE_SHORT => 5,
        WHITE_LONG => 3,
        BLACK_SHORT => 61,
        BLACK_LONG => 59,
        _ => panic!("expected a castling move, got {mov}"),
    }
}

#[inline]
pub fn is_eating(mov: u32) -> bool {
    return (mov & 4096) > 0;
}

#[inline]
pub fn is_promotion(mov: u32) -> bool {
    return (mov & 2097152) > 0;
}

#[inline]
pub fn is_en_passant(mov: u32) -> bool {
    return (mov & 1073741824) > 0; //2^30
}

#[inline]
pub fn is_double_push(mov: u32) -> bool {
    return (mov & 8192) > 0;
}

#[inline]
pub fn eaten_piece(mov: u32) -> Option<u32> {
    if is_eating(mov) {
        return Some((mov >> 14) & 0xF);
    } else {
        return None;
    }
}

#[inline]
pub fn with_eaten_piece(mov: u32, eaten: u32) -> u32 {
    return mov | (eaten << 14);
}

#[inline]
pub fn breaks_fifty_move(mov: u32) -> bool {
    return is_eating(mov) || (get_moved_piece(mov) % 6) == W_PAWN;
}

#[inline]
pub fn is_unrepeatable(mov: u32) -> bool {
    return is_eating(mov) || (get_moved_piece(mov) % 6) == W_PAWN || is_castle(mov);
}

#[inline]
pub fn breaks_fifty_counter(mov: u32) -> bool {
    return is_eating(mov) || (get_moved_piece(mov) % 6) == W_PAWN;
}

#[inline]
pub fn is_negative_see(mov: u32) -> bool {
    return (mov & 262144) > 0; //2^18
}

#[inline]
pub fn with_negative_see(mov: u32) -> u32 {
    mov | 262144 //2^18
}

#[inline]
pub fn is_positive_see(mov: u32) -> bool {
    return (mov & 524288) > 0; //2^19
}

#[inline]
pub fn with_positive_see(mov: u32) -> u32 {
    mov | 524288 //2^19
}

#[inline]
pub fn with_see_cleared(mov: u32) -> u32 {
    return mov & 0xFFF3FFFF; //clear bits 18 and 19
}

#[inline]
pub fn move_eq(a: u32, b: u32) -> bool {
    with_see_cleared(a ^ b) == 0
}

#[inline]
pub fn promotion_matches(mov: u32, promotion: Option<u32>) -> bool {
    match promotion {
        Some(piece) => return is_promotion(mov) && get_promotion_piece(mov) == piece,
        None => return !is_promotion(mov),
    }
}

const PIECE_CHARS: [&str; 12] = ["P", "N", "B", "R", "Q", "K", "p", "n", "b", "r", "q", "k"];

pub fn from_string(mov: &str) -> Result<(u32, u32, Option<u32>), &'static str> {
    let bytes = mov.as_bytes();
    if bytes.len() != 4 && bytes.len() != 5 {
        return Err("Invalid UCI move length");
    }

    let from: u32 = parse_square(bytes[0], bytes[1])?;
    let to: u32 = parse_square(bytes[2], bytes[3])?;
    if from == to {
        return Err("Invalid UCI move target");
    }

    let promotion: Option<u32> = if bytes.len() == 5 {
        Some(parse_promotion_piece(bytes[4], bytes[3])?)
    } else {
        None
    };

    return Ok((from, to, promotion));
}

fn parse_square(file: u8, rank: u8) -> Result<u32, &'static str> {
    if file < b'a' || file > b'h' {
        return Err("Invalid UCI file");
    }
    if rank < b'1' || rank > b'8' {
        return Err("Invalid UCI rank");
    }

    return Ok(((rank - b'1') as u32) * 8 + (file - b'a') as u32);
}

fn parse_promotion_piece(piece: u8, target_rank: u8) -> Result<u32, &'static str> {
    let promotes_to_white_piece: bool = match target_rank {
        b'8' => true,
        b'1' => false,
        _ => return Err("Invalid UCI promotion target"),
    };

    return match (piece, promotes_to_white_piece) {
        (b'n', true) => Ok(W_KNIGHT),
        (b'b', true) => Ok(W_BISHOP),
        (b'r', true) => Ok(W_ROOK),
        (b'q', true) => Ok(W_QUEEN),
        (b'n', false) => Ok(B_KNIGHT),
        (b'b', false) => Ok(B_BISHOP),
        (b'r', false) => Ok(B_ROOK),
        (b'q', false) => Ok(B_QUEEN),
        _ => Err("Invalid UCI promotion piece"),
    };
}

pub fn to_string(mov: u32, uci: bool) -> String {
    if mov == NULL_MOVE {
        if uci {
            return "0000".to_string();
        }
        return "NULL_MOVE".to_string();
    }
    if uci {
        let mut res = square_to_string(get_init(mov));
        res.push_str(&square_to_string(get_target(mov)));
        if is_promotion(mov) {
            res.push_str(&PIECE_CHARS[get_promotion_piece(mov) as usize].to_ascii_lowercase());
        }
        return res;
    }
    //verbose, good for debugging
    let mut res = String::new();
    let piece: usize = get_moved_piece(mov) as usize;
    res.push_str(PIECE_CHARS[piece]);
    res.push('(');
    res.push_str(&square_to_string(get_init(mov)));
    res.push(')');
    if is_eating(mov) {
        res.push_str(" x ");
    } else {
        res.push_str(" -> ");
    }
    res.push_str(&square_to_string(get_target(mov)));
    if is_promotion(mov) {
        res.push_str(" -- promoting to ");
        res.push_str(PIECE_CHARS[get_promotion_piece(mov) as usize]);
    }
    return res;
}

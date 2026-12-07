use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use rand::{rngs::StdRng, seq::SliceRandom, Rng, SeedableRng};

use crate::repr::{
    _move,
    move_gen::MoveGen,
    position::Position,
    types::{B_PAWN_U, WHITE, W_PAWN_U},
};
use crate::utils::{
    fen_tool::{board_to_fen_with_fullmove, fen_to_board, DEFAULT_FEN},
    zobrist::Zobrist,
};

pub(super) const RANDOM_PLIES: usize = 2;
pub(super) const MIN_ATTEMPTS: usize = 128;

#[derive(Default)]
pub(super) struct BookStats {
    pub valid: usize,
    pub invalid: usize,
    pub unique: usize,
    pub overlap: usize,
}

#[derive(Default)]
pub(super) struct Pool {
    positions: Vec<String>,
    seen: HashSet<String>,
}

impl Pool {
    pub fn add_book(&mut self, contents: &str, move_gen: &MoveGen) -> BookStats {
        let mut stats = BookStats::default();
        let mut in_book = HashSet::new();
        for line in contents
            .trim_start_matches('\u{feff}')
            .lines()
            .map(str::trim)
        {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, fen)) = parse_position(line, move_gen) else {
                stats.invalid += 1;
                continue;
            };
            stats.valid += 1;
            if in_book.insert(key.clone()) {
                stats.unique += 1;
                if self.seen.insert(key) {
                    self.positions.push(fen);
                } else {
                    stats.overlap += 1;
                }
            }
        }
        stats
    }

    pub fn sampler(self, seed: u64) -> Sampler {
        let mut positions = self.positions;
        if positions.is_empty() {
            positions.push(DEFAULT_FEN.to_owned());
        }
        let mut rng = seeded_rng(seed, 0);
        positions.shuffle(&mut rng);
        Sampler {
            positions,
            next: 0,
            seed,
            pool_rng: rng,
        }
    }

    pub fn len(&self) -> usize {
        self.positions.len()
    }
}

fn parse_position(line: &str, move_gen: &MoveGen) -> Option<(String, String)> {
    let mut rest = line;
    let mut fields = [""; 4];
    for field in &mut fields {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        *field = &rest[..end];
        rest = rest[end..].trim_start();
    }
    let (halfmove, fullmove) = move_counters(rest)?;
    let [placement, turn, castling, ep] = fields;
    if placement.contains('0')
        || placement
            .split('/')
            .enumerate()
            .any(|(rank, row)| (rank == 0 || rank == 7) && row.contains(['p', 'P']))
        || (castling != "-" && castling.chars().any(|c| castling.matches(c).count() > 1))
    {
        return None;
    }
    let fen = format!("{placement} {turn} {castling} {ep} {halfmove} {fullmove}");
    let mut board = fen_to_board(fen, move_gen).ok()?;
    if board.white_occupation.count_ones() > 16
        || board.black_occupation.count_ones() > 16
        || board.pieces[W_PAWN_U].count_ones() > 8
        || board.pieces[B_PAWN_U].count_ones() > 8
    {
        return None;
    }
    if let Some(square) = board.ep_square {
        let (rank, origin) = if board.turn == WHITE {
            (5, square + 8)
        } else {
            (2, square - 8)
        };
        if square / 8 != rank || board.is_occupied(square) || board.is_occupied(origin) {
            return None;
        }
    }
    let mover = board.turn;
    let other_king = board.get_king_sqr_idx(mover ^ 1);
    if move_gen.compute_attacked(&mut board, mover) & (1 << other_king) != 0 {
        return None;
    }

    let fen = board_to_fen_with_fullmove(&board, fullmove.into());
    // An en passant target only distinguishes positions when it enables a legal capture.
    board.ep_square = board.repetition_ep(move_gen);
    let mut key = board_to_fen_with_fullmove(&board, 1);
    key.truncate(key.rmatch_indices(' ').nth(1)?.0);
    Some((key, fen))
}

fn move_counters(rest: &str) -> Option<(u32, u32)> {
    let mut fields = rest.split_whitespace();
    let Some(first) = fields.next() else {
        return Some((0, 1));
    };
    if first.starts_with(|c: char| c.is_ascii_digit()) {
        let halfmove = first.parse().ok()?;
        let fullmove = fields.next()?.parse().ok()?;
        return (fullmove > 0 && fields.next().is_none()).then_some((halfmove, fullmove));
    }
    if !rest.ends_with(';') {
        return None;
    }

    let (mut halfmove, mut fullmove) = (0, 1);
    let (mut quoted, mut escaped) = (false, false);
    let operations = rest.split(|character| {
        if escaped {
            escaped = false;
        } else if quoted && character == '\\' {
            escaped = true;
        } else if character == '"' {
            quoted = !quoted;
        } else if !quoted && character == ';' {
            return true;
        }
        false
    });
    for operation in operations {
        let mut fields = operation.split_whitespace();
        match fields.next() {
            Some("hmvc") => halfmove = fields.next()?.parse().ok()?,
            Some("fmvn") => fullmove = fields.next()?.parse().ok()?,
            Some(op) if op.starts_with(|c: char| c.is_ascii_alphabetic()) => continue,
            None => continue,
            _ => return None,
        }
        if fields.next().is_some() {
            return None;
        }
    }
    (!quoted && fullmove > 0).then_some((halfmove, fullmove))
}

pub(super) fn seeded_rng(seed: u64, stream: u64) -> StdRng {
    let mut bytes = [0; 32];
    bytes[..8].copy_from_slice(&seed.to_le_bytes());
    bytes[8..16].copy_from_slice(&stream.to_le_bytes());
    StdRng::from_seed(bytes)
}

pub(super) fn is_terminal(pos: &Position) -> bool {
    pos.legal_moves().is_empty()
        || pos.board.is_fifty_move_draw()
        || pos.board.has_insufficient_material()
}

pub(super) struct Opening {
    pub position: Position,
    pub fullmove: u64,
    pub history: Vec<u64>,
}

impl Opening {
    pub fn fen(&self) -> String {
        board_to_fen_with_fullmove(&self.position.board, self.fullmove)
    }

    pub fn play(&mut self, mov: u32, move_gen: &MoveGen, zobrist: &Zobrist) {
        self.fullmove += u64::from(self.position.board.turn != WHITE);
        self.position
            .make_move(mov, false, false, false, move_gen, zobrist);
    }
}

pub(super) struct Sampler {
    positions: Vec<String>,
    next: usize,
    seed: u64,
    pool_rng: StdRng,
}

impl Sampler {
    pub fn next(
        &mut self,
        id: u64,
        move_gen: &MoveGen,
        zobrist: &Zobrist,
        stop: &AtomicBool,
    ) -> Result<Option<Opening>, String> {
        let mut rng = seeded_rng(self.seed, id + 1);
        let attempts = MIN_ATTEMPTS.max(self.positions.len().saturating_mul(2));
        for _ in 0..attempts {
            if stop.load(Relaxed) {
                return Ok(None);
            }
            if self.next == self.positions.len() {
                self.positions.shuffle(&mut self.pool_rng);
                self.next = 0;
            }
            let fen = &self.positions[self.next];
            self.next += 1;
            let position = Position::from(fen, move_gen, zobrist)
                .map_err(|error| format!("Could not load sampled opening {fen}: {error}"))?;
            let fullmove = fen.rsplit_once(' ').unwrap().1.parse().unwrap();
            let mut opening = Opening {
                history: vec![position.zhash],
                position,
                fullmove,
            };
            for _ in 0..RANDOM_PLIES {
                if is_terminal(&opening.position) {
                    break;
                }
                let moves = opening.position.legal_moves();
                let mov = moves[rng.random_range(0..moves.len())];
                opening.play(mov, move_gen, zobrist);
                if _move::is_unrepeatable(mov) {
                    opening.history.clear();
                }
                opening.history.push(opening.position.zhash);
            }
            if !is_terminal(&opening.position) {
                return Ok(Some(opening));
            }
        }
        Err(format!(
            "Opening generation exhausted {attempts} attempts for game {id}"
        ))
    }
}

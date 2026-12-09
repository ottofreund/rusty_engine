use std::process::Command;

use rand::{rngs::StdRng, Rng, SeedableRng};

use super::*;
use crate::{
    repr::{
        move_gen::MoveGen,
        position::Position,
        types::{opposite_turn, BLACK, B_KNIGHT_U, B_PAWN_U, WHITE, W_KNIGHT_U, W_PAWN_U},
    },
    utils::{
        fen_tool::{board_to_fen, fen_to_board, DEFAULT_FEN},
        zobrist::Zobrist,
    },
};

#[test]
fn weight_loader_rejects_short_and_oversized_files() {
    let board = Board::default_board(&MoveGen::init());
    for length in [WEIGHT_BYTES - 1, WEIGHT_BYTES + 1] {
        let bytes = vec![0; length];
        assert_eq!(
            Nnue::from_bytes(&bytes, board.clone()).err(),
            Some("Incorrect NNUE weight file length")
        );
    }
}

#[test]
fn weight_loader_checks_accumulator_bounds() {
    let board = Board::default_board(&MoveGen::init());
    let load = |parameters: &[(usize, i32)]| {
        let mut bytes = vec![0; WEIGHT_BYTES];
        for &(word, value) in parameters {
            let offset = word * size_of::<i32>();
            bytes[offset..offset + size_of::<i32>()].copy_from_slice(&value.to_le_bytes());
        }
        Nnue::from_bytes(&bytes, board.clone())
    };
    let hidden_weight = (HIDDEN_WEIGHTS - 1, -(i32::from(i16::MAX) / 64));
    let hidden_bias = HIDDEN_WEIGHTS + HL_SIZE - 1;
    assert!(load(&[hidden_weight, (hidden_bias, 63)]).is_ok());
    assert_eq!(
        load(&[hidden_weight, (hidden_bias, 64)]).err(),
        Some("NNUE hidden accumulator may overflow")
    );

    let output_start = HIDDEN_WEIGHTS + HL_SIZE;
    for sign in [1, -1] {
        let mut network = load(&[
            (output_start, sign * 66_446),
            (HIDDEN_WEIGHTS, HIDDEN_SCALE),
        ])
        .unwrap();
        assert_eq!(network.get_output(board.turn, &[]), sign * (256 * 255 / 63));
        assert_eq!(
            load(&[(output_start, sign * 66_447)]).err(),
            Some("NNUE output weight magnitude exceeds 255 after requantization")
        );
    }

    let output_bias = output_start + 2 * HL_SIZE;
    for bias in [i32::MIN, i32::MAX] {
        assert!(load(&[(output_bias, bias)]).is_ok());
    }
}

#[test]
#[should_panic(expected = "NNUE output weight magnitude exceeds 255 after requantization")]
fn constructor_rejects_out_of_range_output_weights() {
    Nnue::new(
        vec![0; HIDDEN_WEIGHTS],
        [0; HL_SIZE],
        vec![66_447; 2 * HL_SIZE],
        0,
        Board::default_board(&MoveGen::init()),
    );
}

#[test]
fn requantized_output_matches_reference() {
    let mut weights = (0..2 * HL_SIZE as i32)
        .map(|lane| (lane % 511 - 255) * 260)
        .collect::<Vec<_>>();
    weights[..4].copy_from_slice(&[8192, -8192, 24_576, -24_576]);
    let mut nnue = Nnue::new(
        vec![0; HIDDEN_WEIGHTS],
        [0; HL_SIZE],
        weights,
        -24_576,
        Board::default_board(&MoveGen::init()),
    );
    assert_eq!(&nnue.output.weights[..4], &[32, -32, 94, -94]);
    assert_eq!(nnue.output.bias, -94);

    let activations = [i16::MIN, -1, 0, 1, 255, 256, 257, i16::MAX];
    let lanes = std::array::from_fn(|side| {
        std::array::from_fn(|lane| activations[(lane + side * 3) % activations.len()])
    });
    for side in [WHITE, BLACK] {
        let mover_first = lanes[side as usize]
            .iter()
            .chain(&lanes[opposite_turn(side) as usize]);
        let reference = mover_first.zip(nnue.output.weights.iter()).fold(
            i64::from(nnue.output.bias),
            |sum, (&lane, &weight)| {
                sum + i64::from(lane).clamp(0, i64::from(HIDDEN_SCALE)) * i64::from(weight)
            },
        );
        assert_eq!(i64::from(nnue.output.value(&lanes, side)), reference / 63);
    }
}

#[test]
#[ignore = "requires Python with TensorFlow"]
fn python_export_matches_rust_inference() {
    let output = Command::new("python3")
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests"))
        .args([
            "-B",
            "-c",
            r#"
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

from test_train import export, fixture_model

with TemporaryDirectory() as directory:
    path = Path(directory) / "network.nnue"
    export(fixture_model(), path)
    sys.stdout.buffer.write(path.read_bytes())
"#,
        ])
        .output()
        .expect("run the Python exporter");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let move_gen = MoveGen::init();
    for (mover, expected) in [("w", 76), ("b", -73)] {
        let fen = format!("4k3/8/3p4/8/2N5/8/8/4K3 {mover} - - 0 1");
        let board = fen_to_board(fen, &move_gen).unwrap();
        let turn = board.turn;
        let mut network = Nnue::from_bytes(&output.stdout, board).unwrap();
        assert_eq!(network.get_output(turn, &[]), expected);
    }
}

#[test]
fn output_uses_the_movers_perspective_first() {
    let move_gen = MoveGen::init();
    let zobrist = Zobrist::default();
    let mut pos = Position::from("4k3/8/3p4/8/2N5/8/8/4K3 w - - 0 1", &move_gen, &zobrist).unwrap();
    let mut hl_weights = vec![0; INPUT_SIZE * HL_SIZE];
    for (piece, square, weights) in [
        (W_KNIGHT_U, 26, [11, -5, 0]),
        (B_PAWN_U, 43, [0, 0, 300]),
        (B_KNIGHT_U, 34, [23, 0, -20]),
        (W_PAWN_U, 19, [0, 7, 0]),
    ] {
        let start = (piece * 64 + square) * HL_SIZE;
        hl_weights[start..start + 3].copy_from_slice(&weights);
    }
    let mut hl_biases = [2; HL_SIZE];
    hl_biases[..3].copy_from_slice(&[4, -2, 9]);
    let mut out_weights = vec![0; 2 * HL_SIZE];
    out_weights[..3].copy_from_slice(&[128, 192, 320]);
    out_weights[HL_SIZE..HL_SIZE + 3].copy_from_slice(&[448, 704, 832]);
    let mut nnue = Nnue::new(
        hl_weights,
        hl_biases,
        out_weights,
        -131_072,
        pos.board.clone(),
    );

    let mut white = hl_biases.map(|bias| bias as i16);
    white[..3].copy_from_slice(&[15, -7, 309]);
    let mut black = hl_biases.map(|bias| bias as i16);
    black[..3].copy_from_slice(&[27, 5, -11]);
    assert_eq!(nnue.accumulator.values[WHITE as usize], white);
    assert_eq!(nnue.accumulator.values[BLACK as usize], black);
    assert_eq!(nnue.get_output(pos.board.turn, &[]), -2);
    assert_eq!(nnue.get_output(BLACK, &[]), 4);
    assert_eq!(nnue.get_output(pos.board.turn, &[]), -2);
    assert_eq!(nnue.get_output(pos.board.turn, &[]), -2, "cached score");

    pos.make_null_move(&move_gen, &zobrist);
    assert_eq!(pos.board.turn, BLACK);
    assert_eq!(nnue.get_output(pos.board.turn, &pos.played_moves_stack), 4);
    assert_eq!(nnue.descendants.as_slice(), &[nnue.accumulator.values]);

    pos.unmake_null_move();
    nnue.rewind(pos.played_moves_stack.len());
    assert!(nnue.descendants.is_empty());
    assert_eq!(pos.board.turn, WHITE);
    assert_eq!(nnue.get_output(pos.board.turn, &[]), -2);
    assert_eq!(nnue.get_output(BLACK, &[]), 4);
}

fn check_move_tree(
    pos: &mut Position,
    nnue: &mut Nnue,
    depth: usize,
    move_gen: &MoveGen,
    zobrist: &Zobrist,
    check: &impl Fn(&mut Nnue, &Position, u32, &str),
) {
    let (start, end) = pos.search_move_bounds();
    for i in start..end {
        let mov = pos.move_arr[i];
        pos.make_move(mov, true, true, false, move_gen, zobrist);
        if depth > 1 {
            check_move_tree(pos, nnue, depth - 1, move_gen, zobrist, check);
        }
        check(nnue, pos, mov, "make");
        pos.unmake_move(mov, zobrist);
        nnue.rewind(pos.played_moves_stack.len());
        check(nnue, pos, mov, "undo");
    }
}

#[test]
fn incremental_updates_match_reconstruction_through_make_and_undo() {
    let move_gen = MoveGen::init();
    let zobrist = Zobrist::default();
    let mut hl_weights = vec![0; INPUT_SIZE * HL_SIZE];
    for feature in 0..INPUT_SIZE {
        let lane = feature % HL_SIZE;
        hl_weights[feature * HL_SIZE + lane] = 1 << (feature / HL_SIZE);
    }
    let hl_biases = [3; HL_SIZE];
    let out_weights: Vec<i32> = (1..=2 * HL_SIZE as i32).collect();
    let out_bias = -11;

    let template = Nnue::with_pieces(
        Accumulator::new(hl_weights, hl_biases).unwrap(),
        out_weights,
        out_bias,
        [0; 12],
    )
    .unwrap();
    let rebuild = |board: &Board| {
        let mut network = template.clone();
        network.add_pieces(board.pieces);
        network
    };
    let check = |nnue: &mut Nnue, pos: &Position, mov: u32, direction: &str| {
        let board = &pos.board;
        let mut rebuilt = rebuild(board);
        for side in [board.turn, opposite_turn(board.turn)] {
            assert_eq!(
                nnue.get_output(side, &pos.played_moves_stack),
                rebuilt.get_output(side, &[]),
                "{direction} {} at {} for side {side}",
                _move::to_string(mov, true),
                board_to_fen(board),
            );
        }
        assert_eq!(nnue.descendants.len(), pos.played_moves_stack.len());
        assert_eq!(
            *nnue.descendants.last().unwrap_or(&nnue.accumulator.values),
            rebuilt.accumulator.values,
            "{direction} {} at {}",
            _move::to_string(mov, true),
            board_to_fen(board),
        );
    };

    let mut pos = Position::default(&move_gen, &zobrist);
    let mut nnue = rebuild(&pos.board);
    for notation in ["e2e4", "e7e5", "g1f3"] {
        let mov = pos
            .legal_search_moves()
            .iter()
            .copied()
            .find(|&mov| _move::to_string(mov, true) == notation)
            .unwrap();
        pos.make_move(mov, true, false, false, &move_gen, &zobrist);
    }
    let mov = *pos.played_moves_stack.last().unwrap();
    pos.unmake_move(mov, &zobrist);
    nnue.rewind(pos.played_moves_stack.len());

    pos.make_null_move(&move_gen, &zobrist);
    assert!(nnue.descendants.is_empty());
    check(&mut nnue, &pos, _move::NULL_MOVE, "null with pending moves");
    assert_eq!(nnue.descendants[2], nnue.descendants[1]);
    pos.unmake_null_move();
    nnue.rewind(pos.played_moves_stack.len());
    check(&mut nnue, &pos, _move::NULL_MOVE, "undo null");

    for fen in [
        DEFAULT_FEN,
        "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
        "r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1",
        "r3k2r/8/8/8/8/8/8/R3K2R b KQkq - 0 1",
        "r3k3/1P6/8/8/8/8/8/4K3 w - - 0 1",
        "4k3/8/8/8/8/8/1p6/R3K3 b - - 0 1",
        "4k3/8/8/3pP3/8/8/8/4K3 w - d6 0 1",
        "4k3/8/8/8/3Pp3/8/8/4K3 b - d3 0 1",
    ] {
        let mut pos = Position::from(fen, &move_gen, &zobrist).unwrap();
        let mut nnue = rebuild(&pos.board);
        nnue.get_output(opposite_turn(pos.board.turn), &[]);
        check_move_tree(&mut pos, &mut nnue, 2, &move_gen, &zobrist, &check);
    }

    let mut rng = StdRng::seed_from_u64(2026);
    for _ in 0..8 {
        let mut pos = Position::default(&move_gen, &zobrist);
        let mut nnue = rebuild(&pos.board);
        nnue.get_output(opposite_turn(pos.board.turn), &[]);
        for _ in 0..40 {
            let legal = pos.legal_search_moves();
            if legal.is_empty() {
                break;
            }
            let mov = legal[rng.random_range(0..legal.len())];
            pos.make_move(mov, true, false, false, &move_gen, &zobrist);
            check(&mut nnue, &pos, mov, "make");
        }
        while let Some(&mov) = pos.played_moves_stack.last() {
            pos.unmake_move(mov, &zobrist);
            nnue.rewind(pos.played_moves_stack.len());
            check(&mut nnue, &pos, mov, "undo");
        }
    }
}

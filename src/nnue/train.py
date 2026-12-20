"""Train the NNUE from FENs labeled with centipawn evaluations."""

import argparse
import math
from pathlib import Path

import numpy as np
import tensorflow as tf
from tensorflow import keras


PIECES = "PNBRQKpnbrqk"
INPUT_SIZE = 768
HL_SIZE = 256
HIDDEN_SCALE = 256
OUTPUT_WEIGHT_SCALE = 64
# Train in units of four pawns and convert back to centipawns on export.
SCORE_SCALE = 400
DEFAULT_WDL_WEIGHT = 0.75


def sigmoid_mse(targets, outputs):
    return tf.reduce_mean(tf.square(tf.math.sigmoid(outputs) - targets), axis=-1)


def build_model(learning_rate):
    model = keras.Sequential([
        keras.Input(shape=(2, INPUT_SIZE)),
        keras.layers.Dense(
            HL_SIZE,
            activation=keras.layers.ReLU(max_value=1),
            kernel_initializer=keras.initializers.RandomNormal(stddev=0.03),
            bias_initializer=keras.initializers.Constant(0.25),
            name="hidden",
        ),
        keras.layers.Flatten(),
        keras.layers.Dense(
            1,
            kernel_initializer=keras.initializers.RandomNormal(stddev=0.02),
            name="score",
        ),
    ])
    model.compile(optimizer=keras.optimizers.SGD(learning_rate=learning_rate), loss=sigmoid_mse)
    return model


def features(fen):
    placement, turn, *_ = fen.split()
    ranks = placement.split("/")
    if len(ranks) != 8 or turn not in ("w", "b"):
        raise ValueError("invalid FEN placement or side to move")

    white, black = [], []
    for rank, row in enumerate(reversed(ranks)):
        file = 0
        for symbol in row:
            if symbol in "12345678":
                file += int(symbol)
            else:
                piece = PIECES.index(symbol)
                square = rank * 8 + file
                white.append(piece * 64 + square)
                black.append(((piece + 6) % 12) * 64 + (square ^ 56))
                file += 1
        if file != 8:
            raise ValueError("FEN rank must cover eight squares")

    return (white, black) if turn == "w" else (black, white)


def batches(dataset, batch_size, wdl_weight=DEFAULT_WDL_WEIGHT):
    inputs = np.zeros((batch_size, 2, INPUT_SIZE), dtype=np.float32)
    targets = np.empty((batch_size, 1), dtype=np.float32)
    max_score = float(np.finfo(targets.dtype).max)
    size = 0
    with dataset.open(encoding="utf-8") as rows:
        for line_number, row in enumerate(rows, 1):
            if not row.strip():
                continue
            try:
                fields = row.split("|")
                fen = fields[0]
                mover, opponent = features(fen)
                if len(fields) not in (2, 3):
                    raise ValueError("expected FEN | mover eval or FEN | white eval | game result")
                mover_eval = float(fields[1])
                mover_result = None
                if len(fields) == 3:
                    if fields[2].strip() not in ("0.0", "0.5", "1.0"):
                        raise ValueError("expected one game result (0.0, 0.5 or 1.0)")
                    mover_result = float(fields[2])
                    if fen.split(maxsplit=2)[1] == "b":
                        mover_eval = -mover_eval
                        mover_result = 1 - mover_result
                score = mover_eval / SCORE_SCALE
                if not math.isfinite(score) or abs(score) > max_score:
                    raise ValueError("score must be finite and representable")
            except ValueError as error:
                raise ValueError(f"{dataset}:{line_number}: {error}") from error

            exp = math.exp(-abs(score))
            target = 1 / (1 + exp) if score >= 0 else exp / (1 + exp)
            if mover_result is not None:
                target = (1 - wdl_weight) * target + wdl_weight * mover_result

            inputs[size, 0, mover] = 1
            inputs[size, 1, opponent] = 1
            targets[size, 0] = target
            size += 1
            if size == batch_size:
                yield inputs, targets
                inputs.fill(0)
                size = 0

    if size:
        yield inputs[:size], targets[:size]


def export(model, output):
    hidden_weights, hidden_biases = model.get_layer("hidden").get_weights()
    output_weights, output_bias = model.get_layer("score").get_weights()
    output_weight_scale = SCORE_SCALE * OUTPUT_WEIGHT_SCALE
    output_scale = HIDDEN_SCALE * output_weight_scale
    weights = np.rint(hidden_weights.astype(np.float64) * HIDDEN_SCALE)
    biases = np.rint(hidden_biases.astype(np.float64) * HIDDEN_SCALE)
    output_weights = np.rint(output_weights.ravel().astype(np.float64) * output_weight_scale)
    output_bias = np.rint(output_bias.astype(np.float64) * output_scale)

    hidden_bound = 64 * np.abs(weights).max(axis=0) + np.abs(biases)
    if not np.all(hidden_bound <= np.iinfo(np.int16).max):
        raise ValueError("quantized network may overflow the Rust i16 hidden accumulator")
    output_bound = HIDDEN_SCALE * np.abs(output_weights).sum() + np.abs(output_bias[0])
    if not output_bound <= np.iinfo(np.int32).max:
        raise ValueError("quantized network may overflow the Rust i32 output accumulator")

    data = np.concatenate((weights.ravel(), biases, output_weights, output_bias))
    with output.open("xb") as file:
        file.write(data.astype("<i4").tobytes())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dataset", type=Path, help="FEN | white eval | result or legacy FEN | mover eval")
    parser.add_argument("output", type=Path, help="path for the quantized weights")
    parser.add_argument("--epochs", type=int, default=10)
    parser.add_argument("--batch-size", type=int, default=256)
    parser.add_argument("--learning-rate", type=float, default=0.01)
    parser.add_argument("--wdl-weight", type=float, default=DEFAULT_WDL_WEIGHT,
                        help="game result weight from 0 to 1 (default: %(default)s)")
    args = parser.parse_args()
    if not 0 <= args.wdl_weight <= 1:
        parser.error("wdl-weight must be finite and between 0 and 1")
    if args.epochs < 1 or args.batch_size < 1:
        parser.error("epochs and batch size must be positive")
    if not math.isfinite(args.learning_rate) or args.learning_rate <= 0:
        parser.error("learning rate must be finite and positive")
    if args.output.exists():
        parser.error(f"output already exists: {args.output}")

    keras.utils.set_random_seed(0)
    model = build_model(args.learning_rate)
    try:
        for epoch in range(1, args.epochs + 1):
            squared_error = 0.0
            count = 0
            for inputs, targets in batches(args.dataset, args.batch_size, args.wdl_weight):
                # Keras may return a running mean. Weight each batch by its actual size.
                model.reset_metrics()
                squared_error += float(model.train_on_batch(inputs, targets)) * len(targets)
                count += len(targets)
            if not count:
                raise ValueError("dataset contains no positions")
            if not math.isfinite(squared_error):
                raise ValueError("training diverged; try a lower learning rate")
            rmse = math.sqrt(squared_error / count)
            print(f"epoch {epoch}/{args.epochs}  {count:,} positions  RMSE {rmse:.6f} expected score", flush=True)

        export(model, args.output)
    except (OSError, ValueError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()

import io
import math
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest.mock import patch

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src" / "nnue"))
from train import HL_SIZE, INPUT_SIZE, batches, build_model, export, features, main


WHITE_FEN = "4k3/8/3p4/8/2N5/8/8/4K3 w - - 0 1"
BLACK_FEN = WHITE_FEN.replace(" w ", " b ")


def fixture_model():
    model = build_model(0.01)
    weights = np.zeros((INPUT_SIZE, HL_SIZE), dtype=np.float32)
    biases = np.zeros(HL_SIZE, dtype=np.float32)
    output_weights = np.zeros((2 * HL_SIZE, 1), dtype=np.float32)
    weights[90, 0] = 0.5
    biases[0] = 0.25
    output_weights[0, 0] = 0.25
    output_weights[HL_SIZE, 0] = -0.5
    model.get_layer("hidden").set_weights([weights, biases])
    model.get_layer("score").set_weights([output_weights, np.array([0.125])])
    return model


class TrainerTests(unittest.TestCase):
    def test_feature_order_matches_rust(self):
        white = [324, 90, 427, 764]
        black = [764, 482, 19, 324]
        self.assertEqual(features(WHITE_FEN), (white, black))
        self.assertEqual(features(BLACK_FEN), (black, white))

    def test_training_and_quantized_export(self):
        model = fixture_model()

        with tempfile.TemporaryDirectory() as directory:
            dataset = Path(directory) / "positions.txt"
            dataset.write_text(f"{WHITE_FEN} | 100\n{BLACK_FEN} | -100\n")
            [(inputs, targets)] = batches(dataset, 3)
            loss = float(model.train_on_batch(inputs, targets))
            expected = 1 / (1 + math.exp(-75 / 400)) - 1 / (1 + math.exp(-100 / 400))
            self.assertAlmostEqual(loss, expected ** 2, places=8)
            model.reset_metrics()
            self.assertLess(float(model.train_on_batch(inputs, targets)), loss)

            output = Path(directory) / "network.nnue"
            export(model, output)
            packed = np.fromfile(output, dtype="<i4")

        hidden_end = INPUT_SIZE * HL_SIZE
        biases_end = hidden_end + HL_SIZE
        weights, biases = model.get_layer("hidden").get_weights()
        output_weights, output_bias = model.get_layer("score").get_weights()
        self.assertEqual(packed.size, biases_end + 2 * HL_SIZE + 1)
        self.assertEqual(packed[90 * HL_SIZE], round(float(weights[90, 0]) * 256))
        self.assertEqual(packed[hidden_end], round(float(biases[0]) * 256))
        self.assertEqual(packed[biases_end], round(float(output_weights[0, 0]) * 400 * 64))
        self.assertEqual(packed[-1], round(float(output_bias[0]) * 400 * 256 * 64))

    def test_default_blend_for_both_movers(self):
        with tempfile.TemporaryDirectory() as directory:
            dataset = Path(directory) / "positions.txt"
            for fen, sign in [(WHITE_FEN, 1), (BLACK_FEN, -1)]:
                dataset.write_text("".join(f"{fen} | 100 | {r}\n" for r in (0.0, 0.5, 1.0)))
                [(_, targets)] = batches(dataset, 3)
                evaluation = 1 / (1 + math.exp(-sign * 0.25))
                results = np.array([0.0, 0.5, 1.0])[::sign]
                np.testing.assert_allclose(targets[:, 0], 0.25 * evaluation + 0.75 * results)

    def test_mixed_rows_and_configurable_weights(self):
        with tempfile.TemporaryDirectory() as directory:
            dataset = Path(directory) / "positions.txt"
            dataset.write_text(f"{BLACK_FEN} | -400\n{BLACK_FEN} | 400 | 0.0\n")
            evaluation = 1 / (1 + math.e)
            for weight in (0, 0.25, 0.5, 1):
                [(inputs, targets)] = batches(dataset, 2, weight)
                np.testing.assert_array_equal(inputs[0], inputs[1])
                np.testing.assert_allclose(targets[:, 0], [evaluation, (1 - weight) * evaluation + weight])

    def test_invalid_cli_weights(self):
        for weight in ("-0.1", "1.1", "inf", "-inf", "nan", "invalid"):
            with self.subTest(weight=weight), patch.object(
                sys, "argv", ["train.py", "positions", "output", f"--wdl-weight={weight}"]
            ), redirect_stderr(io.StringIO()) as errors, self.assertRaises(SystemExit) as error:
                main()
            self.assertEqual(error.exception.code, 2)
            self.assertIn("wdl-weight", errors.getvalue())

    def test_extreme_evaluations(self):
        with tempfile.TemporaryDirectory() as directory:
            dataset = Path(directory) / "positions.txt"
            dataset.write_text(f"{WHITE_FEN} | -1e30\n{WHITE_FEN} | 1e30\n")
            [(_, targets)] = batches(dataset, 2)
            np.testing.assert_array_equal(targets[:, 0], [0, 1])
            for score in ("inf", "-inf", "nan", "1e50"):
                dataset.write_text(f"{WHITE_FEN} | {score} | 1.0\n")
                with self.assertRaisesRegex(ValueError, "positions.txt:1:.*score"):
                    list(batches(dataset, 1, 1.0))

    def test_epoch_rmse_weights_partial_batch(self):
        with tempfile.TemporaryDirectory() as directory:
            dataset = Path(directory) / "positions.txt"
            dataset.write_text(f"{WHITE_FEN} | 0 | 1.0\n" * 2 + f"{WHITE_FEN} | 0 | 0.5\n")
            args = ["train.py", str(dataset), str(Path(directory) / "network.nnue"),
                    "--epochs", "2", "--batch-size", "2", "--wdl-weight", "1"]
            model = fixture_model()
            model.optimizer.learning_rate.assign(0.0)
            with patch.object(sys, "argv", args), patch("train.build_model", return_value=model), \
                    redirect_stdout(io.StringIO()) as log:
                main()
            prediction = 1 / (1 + math.exp(-75 / 400))
            rmse = math.sqrt((2 * (prediction - 1) ** 2 + (prediction - 0.5) ** 2) / 3)
            self.assertEqual(log.getvalue().count(f"RMSE {rmse:.6f} expected score"), 2)

    def test_export_rejects_output_accumulator_overflow(self):
        model = fixture_model()
        score = model.get_layer("score")
        weights, biases = score.get_weights()
        biases[0] = 400
        score.set_weights([weights, biases])
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "network.nnue"
            with self.assertRaisesRegex(ValueError, "i32 output accumulator"):
                export(model, output)
            self.assertFalse(output.exists())

    def test_export_rejects_hidden_accumulator_overflow(self):
        model = fixture_model()
        hidden = model.get_layer("hidden")
        weights, biases = hidden.get_weights()
        weights[90, 0] = 511 / 256
        biases[0] = 64 / 256
        hidden.set_weights([weights, biases])

        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "network.nnue"
            with self.assertRaisesRegex(ValueError, "i16 hidden accumulator"):
                export(model, output)
            self.assertFalse(output.exists())

    def test_invalid_result_identifies_the_row(self):
        with tempfile.TemporaryDirectory() as directory:
            dataset = Path(directory) / "positions.txt"
            for result in ("", "0.1", "nan", "0.5 | 1.0"):
                dataset.write_text(f"\n{BLACK_FEN} | 100 | {result}\n")
                with self.assertRaisesRegex(ValueError, "positions.txt:2:.*game result"):
                    list(batches(dataset, 1))


if __name__ == "__main__":
    unittest.main()

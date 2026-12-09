import sys
import tempfile
import unittest
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src" / "nnue"))
from train import HL_SIZE, INPUT_SIZE, batches, build_model, export, features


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
            self.assertAlmostEqual(loss, (25 / 400) ** 2)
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

    def test_result_rows_match_legacy_targets_for_both_movers(self):
        with tempfile.TemporaryDirectory() as directory:
            dataset = Path(directory) / "positions.txt"
            for fen, mover_score in [(WHITE_FEN, 100), (BLACK_FEN, -100)]:
                rows = [f"{fen} | {mover_score}"] + [
                    f"{fen} | 100 | {result}" for result in ("0.0", "0.5", "1.0")
                ]
                dataset.write_text("\n".join(rows))
                [(inputs, targets)] = batches(dataset, len(rows))
                for i in range(1, len(rows)):
                    np.testing.assert_array_equal(inputs[i], inputs[0])
                    np.testing.assert_array_equal(targets[i], targets[0])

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

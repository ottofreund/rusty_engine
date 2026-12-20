import io
import math
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest.mock import patch

import numpy as np
from tensorflow import keras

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


class CheckpointTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.dataset = self.root / "positions.txt"
        self.dataset.write_text(f"{WHITE_FEN} | 100\n{BLACK_FEN} | -100\n{WHITE_FEN} | 0 | 1.0\n")

    def train(self, name, epochs, *options):
        args = ["train.py", str(self.dataset), str(self.root / name), "--epochs", str(epochs), *options]
        with patch.object(sys, "argv", args), redirect_stdout(io.StringIO()) as log:
            main()
        return log.getvalue()

    def test_export_schedule(self):
        for epochs, snapshots in [(3, []), (5, []), (10, [5]), (12, [5, 10])]:
            with self.subTest(epochs=epochs):
                directory = self.root / str(epochs)
                directory.mkdir()
                with patch("train.batches", wraps=batches) as stream:
                    log = self.train(directory / "network.nnue", epochs)
                self.assertEqual(stream.call_args.args[1], 1024)
                expected = {"network.nnue", f"network.epoch-{epochs}.keras"}
                expected.update(f"network.epoch-{epoch}.nnue" for epoch in snapshots)
                self.assertEqual({p.name for p in directory.iterdir()}, expected)
                for name in expected:
                    self.assertIn(f"saved {directory / name}\n", log)

    def test_adam_cosine_decay(self):
        rates = []

        def record_rate(model, output):
            self.assertIsInstance(model.optimizer, keras.optimizers.Adam)
            rates.append(float(model.optimizer.learning_rate.numpy()))

        with patch("train.export", side_effect=record_rate):
            self.train("network.nnue", 4, "--checkpoint-interval", "1")
        np.testing.assert_allclose(rates, [0.001, 0.00085355339, 0.0005, 0.00014644661])

    def test_resume_matches_uninterrupted_training(self):
        options = ("--batch-size", "2", "--checkpoint-interval", "2")
        self.train("full.nnue", 5, *options, "--learning-rate", "0.03")
        self.train("start.nnue", 3, *options, "--learning-rate", "0.03", "--decay-epochs", "5")
        log = self.train("end.nnue", 5, *options, "--resume", str(self.root / "start.epoch-3.keras"))
        self.assertEqual(log.count("positions  RMSE"), 2)
        self.assertFalse((self.root / "end.epoch-2.nnue").exists())
        for suffix in (".epoch-4.nnue", ".nnue"):
            self.assertEqual((self.root / ("full" + suffix)).read_bytes(),
                             (self.root / ("end" + suffix)).read_bytes())
        full, resumed = [keras.models.load_model(self.root / f"{name}.epoch-5.keras")
                         for name in ("full", "end")]
        self.assertEqual(int(resumed.optimizer.iterations.numpy()), 10)
        self.assertAlmostEqual(float(resumed.optimizer.learning_rate.numpy()), 0.03)
        for actual, expected in zip(resumed.get_weights(), full.get_weights(), strict=True):
            np.testing.assert_array_equal(actual, expected)

    def test_resume_learning_rate_override(self):
        self.train("start.nnue", 1)
        self.train("end.nnue", 2, "--resume", str(self.root / "start.epoch-1.keras"),
                   "--learning-rate", "0.02")
        model = keras.models.load_model(self.root / "end.epoch-2.keras")
        self.assertAlmostEqual(float(model.optimizer.learning_rate.numpy()), 0.02)
        self.assertEqual(int(model.optimizer.iterations.numpy()), 2)

    def test_existing_outputs_rejected_before_training(self):
        for name in ("network.nnue", "network.epoch-5.nnue", "network.epoch-10.keras"):
            path = self.root / name
            path.write_bytes(b"existing")
            with self.subTest(name=name), redirect_stderr(io.StringIO()) as errors, self.assertRaises(SystemExit):
                self.train("network.nnue", 10)
            self.assertIn(f"output already exists: {path}", errors.getvalue())
            self.assertEqual(path.read_bytes(), b"existing")
            path.unlink()

    def test_invalid_options(self):
        for name in ("bad.keras", "net.epoch-0.keras", "net.epoch-3.keras"):
            (self.root / name).touch()
        for option in ("--checkpoint-interval=0", "--checkpoint-interval=-1", "--batch-size=0",
                       "--decay-epochs=2", "--learning-rate=nan", "--resume=bad.keras", "--resume=net.epoch-0.keras",
                       "--resume=missing.epoch-1.keras", "--resume=net.epoch-3.keras"):
            option = option.replace("--resume=", f"--resume={self.root}/")
            with self.subTest(option=option), redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as error:
                self.train("network.nnue", 3, option)
            self.assertEqual(error.exception.code, 2)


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

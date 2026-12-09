## Current net
10 epochs on 5 million fen | eval pair pilot dataset generated with self-play on 2.0 release with static depth searches at depth 6.

# NNUE training

Install TensorFlow with `python3 -m pip install tensorflow`.

Prepare a shuffled text file with one `FEN | eval | result` row per position.
Positive centipawn evals favor White. The trainer validates the result
(`1.0` for a White win, `0.5` for a draw, `0.0` for a Black win) and
converts the eval to the mover's perspective for the training target.
Legacy two-column `FEN | eval` rows already use mover-relative scores.
Use numeric evaluations and omit mate scores.

```text
4k3/8/8/8/2N5/8/8/4K3 w - - 0 1 | 310 | 0.5
4k3/8/8/8/2N5/8/8/4K3 b - - 0 1 | 310 | 0.5
```

```sh
python3 src/nnue/train.py positions.txt network.nnue --epochs 10
```

The trainer streams mini-batches in file order, uses Keras to minimize mean
squared error, and reports training RMSE in centipawns each epoch. Pass `--help`
to see the batch size and learning rate options.

The 789,508-byte output contains little-endian signed 32-bit integers in
`Nnue::new` parameter order.

| Parameters | Count | Layout |
| --- | ---: | --- |
| Hidden weights | 196,608 | 768 features, each followed by its 256 lanes |
| Hidden biases | 256 | One per lane, shared by both perspectives |
| Output weights | 512 | 256 mover lanes followed by 256 opponent lanes |
| Output bias | 1 | Scalar |

UCI search, `bench`, and `datagen` use the embedded `src/nnue/network.nnue`.
Replace that file with a new export and rebuild to change the weights.

To load an export directly in Rust, pass the bytes and starting `Board` to
`Nnue::from_bytes`.

```rust
use rusty_engine::nnue::nnue::Nnue;

let bytes = std::fs::read("network.nnue")?;
let network = Nnue::from_bytes(&bytes, board)?;
```

`Nnue::from_bytes` validates the file length. It and `Nnue::new` accept the
exporter's parameter scales and requantize the output weights and bias by
63 / 16,384, rounding ties to even. Both check accumulator bounds and limit
requantized output weight magnitudes to 255. Inference stores weights and
hidden lanes as 16-bit integers and uses 32-bit output products and sums.

The trainer tests and exporter parity test require TensorFlow in `python3`.
Run both from the repository root.

```sh
python3 -B tests/test_train.py
cargo test --lib python_export_matches_rust_inference -- --ignored --test-threads=1
```

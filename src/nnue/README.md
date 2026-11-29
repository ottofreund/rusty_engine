# NNUE training

Install TensorFlow with `python3 -m pip install tensorflow`.

Prepare a shuffled text file with one FEN and one centipawn score per line,
separated by `|`. Positive scores favor the side to move. Use numeric evaluations
and omit mate scores. The trainer reads piece placement and side to move from the FEN.

```text
4k3/8/8/8/2N5/8/8/4K3 w - - 0 1 | 310
4k3/8/8/8/2N5/8/8/4K3 b - - 0 1 | -310
```

```sh
python3 src/nnue/train.py positions.txt network.nnue --epochs 10
```

The trainer streams mini-batches in file order, uses Keras to minimize mean
squared error, and reports training RMSE in centipawns each epoch. Pass `--help`
to see the batch size and learning rate options.

The output is a sequence of little-endian signed 32-bit integers in
`Nnue::new` parameter order.

| Parameters | Count | Layout |
| --- | ---: | --- |
| Hidden weights | 196,608 | 768 features, each followed by its 256 lanes |
| Hidden biases | 256 | One per lane, shared by both perspectives |
| Output weights | 512 | 256 mover lanes followed by 256 opponent lanes |
| Output bias | 1 | Scalar |

Decode each word with `i32::from_le_bytes` and pass the four parameter groups
and the starting `Board` to `Nnue::new`. The trainer applies the Rust inference
scales before writing the file.

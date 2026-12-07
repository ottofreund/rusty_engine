## Generate training positions

```sh
cargo run --release -- datagen --run-dir .data/nnue-pilot --games 1000 --depth 6 \
  --workers 4 --seed 1 --book /path/to/8moves_v3.epd --book /path/to/Pohl.epd
```

Datagen takes standard-chess FEN or EPD books. Omit `--book` to sample from the
initial position. The opening pool is deduplicated and shuffled before sampling.
Each start gets two random legal plies before fixed-depth self-play begins.
Search scores come from the NNUE embedded in the engine binary.

The run directory holds `manifest.txt` and one file per finished game in
`games/`. After Ctrl+C or SIGTERM, rerun the command with the same engine binary,
book contents and order, seed, depth, and game count. You can change
`--workers` when you resume. Keep the same binary until the run finishes because
its SHA-256 is part of the manifest.

The completed run publishes deduplicated `FEN | score` rows to
`.data/nnue-pilot/positions.txt`. For each placement and side to move, the
earliest row in game ID and file order supplies the FEN and score. A seeded
SHA-256 sort gives the rows a reproducible shuffled order for the same seed
and completed games.

Publication sorts batches with a 32 MiB record-storage budget and merges them
from the reserved `.publish` directory. Allow temporary disk space alongside
the game files and any existing `positions.txt` for the sorted runs and new
output. The run removes `.publish` after publication and clears stale scratch
on retry.

OpenBench reads starts from the `genfens` argv command. Use `book None` to sample
from the initial position.

```sh
target/release/rusty_engine "genfens 20 seed 1 book /path/to/8moves_v3.epd" "quit"
```

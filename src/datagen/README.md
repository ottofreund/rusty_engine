## Generate training positions

```sh
cargo run --release -- datagen --run-dir .data/nnue-pilot-v2 --games 1000 --depth 6 \
  --workers 4 --seed 1 --book /path/to/8moves_v3.epd --book /path/to/Pohl.epd
```

Datagen takes standard-chess FEN or EPD books. Omit `--book` to sample from the
initial position. The opening pool is deduplicated and shuffled before sampling.
Each start gets two random legal plies before self-play begins.
Search scores come from the NNUE embedded in the engine binary.

Self-play defaults to depth 6. Choose one search limit with `--depth D` or
`--soft-nodes N`. With a soft-node limit, each move starts at depth 1 with a
fresh budget of N nodes (a positive integer), including quiescence nodes and
aspiration-window retries. The engine finishes the iteration that reaches the
budget and uses its move and score, so the final count can exceed N.

Start format 2 in a fresh run directory. The run directory holds
`manifest.txt` and one file per finished game in
`games/`. After Ctrl+C or SIGTERM, rerun the command with the same engine binary,
book contents and order, seed, and search limit. You can change `--workers`.
Omit `--games` to use the saved target on resume or to default to 1,000 games
for a new run. Pass a larger `--games` total to extend a run, including one
that already published `positions.txt`. Use the same binary for the initial
batch and every extension because its SHA-256 is part of the manifest.

Each game file begins with its start FEN, followed by `FEN | eval | result`
rows. Positive centipawn evals favor White. Every row carries the game's
result from White's perspective (`1.0` for a win, `0.5` for a draw, `0.0`
for a loss). Checkmate on the 200th self-play ply counts as a win for the
mating side. Games still in progress at that limit count as draws.

The completed run publishes deduplicated rows to
`.data/nnue-pilot-v2/positions.txt`. An extension reuses finished games and
replaces `positions.txt` once all games for the new target are complete.
For each placement and side to move, the earliest row in game ID and file order
supplies the FEN, eval, and result. A seeded SHA-256 sort gives the rows a
reproducible shuffled order for the same seed and completed games.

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

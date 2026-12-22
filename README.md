# Rusty Engine

Rusty Engine is a strong chess engine written in Rust. It combines a
bitboard-based chess core, perft-tested legal move generation, iterative-deepening
principal-variation search, and a UCI command-line interface.


## Features

### Move generation and position state

- Bitboard board representation and magic-bitboard sliding attacks
- Legal move generation for checks, pins, castling, en passant, and promotions
- Compact `u32` moves, reversible make/unmake state, and FEN loading with
  king-count, castling-right, and en-passant consistency checks
- Incremental Zobrist hashing with threefold repetition and fifty-move-rule
  handling in both games and search

### Search

- Fixed-depth or timed iterative-deepening negamax with principal variation
  search (PVS) and alpha-beta pruning
- Aspiration windows from depth 5, centered on the previous completed score
  and widened on fail-low or fail-high
- Adaptive clock management with a hard time limit and a soft target that
  adjusts after each completed depth based on best-move stability, the share
  of nodes spent on that move, and score drops
- Cooperative cancellation and UCI diagnostics for depth, selective depth,
  score, node and cutoff counts, and the principal variation

### Selectivity

- Capture-and-promotion quiescence search with stand-pat pruning, reuse of
  stand-pat scores through the transposition table, and full move generation
  when the side to move is in check
- Static exchange evaluation (SEE) and delta pruning of quiescence captures
  outside check, preserving checking moves, promotions, and the
  transposition-table move
- Internal iterative reduction (IIR) at deeper non-PV nodes outside check
  without a transposition-table entry
- Logarithmic late-move reductions (LMR) adjusted by node type, checks, capture
  quality, and quiet move history, with a full-depth re-search when a reduced
  move improves alpha
- Null-move pruning at eligible non-PV nodes, with a reduction that grows with
  remaining depth and the static evaluation's margin over beta
- Depth-scaled futility pruning for later quiet moves when static evaluation is
  below alpha by at least a margin that grows with remaining depth
- Late move pruning (LMP) of remaining quiet moves based on depth, the number
  of moves searched, and whether static evaluation is improving. Both futility
  and late move pruning preserve checking moves, castling, and priority moves
- Razoring when static evaluation falls well below alpha and quiescence search
  confirms the fail-low
- Reverse futility pruning at eligible shallow non-PV nodes when static
  evaluation exceeds beta by a depth-scaled margin

### Search enhancements and move ordering

- Previous-principal-variation and transposition-table move priority, static
  exchange evaluation for captures, and an aged history heuristic for quiet moves
- A configurable 16 MB-by-default, cache-line-aligned, clustered transposition
  table with depth-, bound-, and generation-aware replacement and search cutoffs

### Evaluation

- Incremental NNUE evaluation using the embedded `src/nnue/network.nnue` weights
  for search, benchmarking, and self-play data generation
- Two perspectives with 768 piece-square features, a shared 256-unit hidden
  layer, 16-bit accumulators, and a 32-bit output sum

### Interfaces

- A UCI front end for position import, `ucinewgame`, clock-based, fixed-time, or
  fixed-depth search, Hash configuration, `stop`, board display with `d`, and
  `bestmove` output with a principal-variation-derived `ponder` move
- An `iced` desktop GUI on the `with-gui` branch for player-versus-engine games
  and FEN loading, with image and evaluation assets embedded in the binary

## Quick Start
### Option 1. Download release executable

Choose Windows, Linux, or M-series Mac with GUI versions for Windows & Mac.

### Option 2. Build from source
Requires a current stable Rust toolchain with Cargo.

```sh
git clone https://github.com/ottofreund/rusty_engine.git
cd rusty_engine
cargo run --release
```

To run the deterministic OpenBench workload and exit, use:

```sh
cargo run --release -- bench
```

It searches five fixed positions at depth 6 with one thread and emits a final
`<nodes> nodes <nps> nps` line suitable for OpenBench.

The default executable starts the stdin/stdout UCI interface. For example, after
launching it, enter:

```text
uci
setoption name Hash value 64
isready
position startpos moves e2e4 e7e5
go depth 6
quit
```

Supported search modes are `go depth <plies>`, `go movetime <milliseconds>`, or
clock-based `go` commands using `wtime`, `btime`, `winc`, `binc`, and optional
`movestogo`. The `Move Overhead` spin option reserves time from the clock and
defaults to 15 ms in release builds and 65 ms in debug builds. Positions may use
`startpos` or a FEN followed by optional UCI moves. `ucinewgame` clears
search state between games, while `stop` cooperatively cancels an active search.
The non-standard `d` command prints the current board. The UCI `Hash` spin option
configures the transposition table in MB, with a default of 16 and an accepted
range of 1–32768.

To launch the desktop GUI, run `cargo run --release` on the `with-gui` branch.
It supports player-side and promotion selection, legal-move highlighting, and
game-over dialogs.

## NNUE development

The engine can generate training positions through resumable self-play using
fixed-depth searches or soft node budgets, with optional FEN or EPD opening
books and per-book game shares.

The [NNUE training guide](src/nnue/README.md) describes the current network,
TensorFlow trainer, and quantized weight export. Replace the embedded
`src/nnue/network.nnue` file and rebuild the engine to use newly trained weights.

## Architecture

- **`repr`** is the chess core: bitboards, compact moves, `Board` state,
  reversible `Position` state, magic sliding attacks, and legal move generation.
- **`search`** owns the PVS/LMR searcher, per-search state and configuration,
  static exchange evaluation, move ordering, and the transposition table.
- **`nnue`** contains the embedded network, incremental accumulators, and output
  evaluation, as well as the Python trainer and weight exporter.
- **`datagen`** handles opening sampling, parallel self-play, resumable game
  generation, and publication of training datasets.
- **`game`** provides `Game` for tracked player-versus-engine games and `CpuGame`
  for importing or incrementally synchronizing UCI positions.
- **`uci`** parses commands, manages UCI options, and runs cancellable searches
  on a worker thread.
- **`utils`** provides FEN conversion and Zobrist hashing.
- **`main.rs`** starts the UCI front end by default and runs the OpenBench
  workload, self-play data generation, or opening generation when invoked with
  `bench`, `datagen`, or `genfens`.

## Testing

```sh
cargo test -- --test-threads=1
```

The suite covers move encoding, FEN handling, UCI parsing, move generation and
perft, incremental NNUE evaluation, static exchange evaluation, search and
cancellation, transposition-table behavior, incremental Zobrist hashing,
threefold repetition, special-move make/unmake round trips, and self-play data
generation and resumption.
Perft, timing, and datagen tests can take noticeably longer than the other tests.

The optional Python trainer and exporter parity tests require TensorFlow, as
described in the [NNUE training guide](src/nnue/README.md).

Ignored fixed-depth, consecutive-search, and timed-search benchmarks can be run
with:

```sh
cargo test --release --test search_benchmark -- --ignored --test-threads=1 --show-output
cargo test --release --test move_gen_benchmark -- --ignored --test-threads=1 --show-output
```

Run benchmarks in release mode and one at a time to avoid CPU contention between
tests. Search diagnostics are disabled during measurements; benchmark summaries
are printed afterward.

## Possible Future Work

Advanced NNUE-architecture, search improvements, UCI ponder

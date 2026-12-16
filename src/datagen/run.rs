use std::collections::HashSet;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use sha2::{Digest, Sha256};

mod publish;

use super::openings::{self, Opening, Pool, Sampler};
use crate::repr::{
    _move,
    move_gen::MoveGen,
    position::Position,
    types::{VERSION, WHITE},
};
use crate::search::{
    search_config::{SearchConfig, SearchMode},
    searcher::{Searcher, MAX_SEARCH_DEPTH},
    tt::DEFAULT_TT_SIZE_MB,
    MATE_BOUND,
};
use crate::utils::zobrist::Zobrist;

const MAX_PLIES: usize = 200;
const DEFAULT_GAMES: usize = 1000;
const SHARE_SLOTS: usize = 100;
pub(super) const USAGE: &str =
    "Usage: rusty_engine datagen --run-dir DIR [--games N] [--depth 6 | --soft-nodes N] [--workers 4] [--seed 1] [--book FILE ... | --book-share PERCENT FILE ...]\n\
     --book-share percentages must be positive whole numbers that sum to 100.\n\
     --games defaults to 1000 for a new run and the saved target on resume.";

struct Book {
    path: PathBuf,
    share: Option<usize>,
}

pub(super) struct Settings {
    dir: PathBuf,
    games: Option<usize>,
    search_mode: SearchMode,
    workers: usize,
    seed: u64,
    books: Vec<Book>,
}

impl Settings {
    pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Option<Self>, String> {
        let mut dir = None;
        let (mut games, mut workers, mut seed) = (None, 4, 1);
        let mut search_mode = SearchMode::StaticDepth(6);
        let mut books = Vec::new();
        let mut flags = HashSet::new();
        while let Some(flag) = args.next() {
            if flag == "--help" || flag == "-h" {
                return Ok(None);
            }
            if !matches!(flag.as_str(), "--book" | "--book-share") && !flags.insert(flag.clone()) {
                return Err(format!("Repeated datagen option {flag}"));
            }
            let value = args
                .next()
                .ok_or_else(|| format!("Missing value for {flag}\n{USAGE}"))?;
            let invalid = || format!("Invalid {flag} value: {value}");
            match flag.as_str() {
                "--run-dir" => dir = Some(PathBuf::from(value)),
                "--games" => games = Some(value.parse().map_err(|_| invalid())?),
                "--depth" => {
                    let depth = value.parse().map_err(|_| invalid())?;
                    if !(1..=MAX_SEARCH_DEPTH).contains(&depth) {
                        return Err(format!("Depth must be between 1 and {MAX_SEARCH_DEPTH}"));
                    }
                    search_mode = SearchMode::StaticDepth(depth);
                }
                "--soft-nodes" => {
                    let nodes = value.parse().map_err(|_| invalid())?;
                    if nodes == 0 {
                        return Err(invalid());
                    }
                    search_mode = SearchMode::SoftNodes(nodes);
                }
                "--workers" => workers = value.parse().map_err(|_| invalid())?,
                "--seed" => seed = value.parse().map_err(|_| invalid())?,
                "--book" => books.push(Book {
                    path: PathBuf::from(value),
                    share: None,
                }),
                "--book-share" => {
                    let share = value.parse().map_err(|_| invalid())?;
                    if !(1..=SHARE_SLOTS).contains(&share) {
                        return Err(invalid());
                    }
                    let path = args
                        .next()
                        .ok_or_else(|| format!("Missing file for {flag}\n{USAGE}"))?;
                    books.push(Book {
                        path: PathBuf::from(path),
                        share: Some(share),
                    });
                }
                _ => return Err(format!("Unknown datagen option {flag}\n{USAGE}")),
            }
        }
        if flags.contains("--depth") && flags.contains("--soft-nodes") {
            return Err("--depth and --soft-nodes are mutually exclusive".into());
        }
        if games == Some(0) || workers == 0 {
            return Err("Games and workers must be positive".into());
        }
        let total_share: usize = books.iter().filter_map(|book| book.share).sum();
        if total_share != 0 {
            if books.iter().any(|book| book.share.is_none()) {
                return Err("--book and --book-share are mutually exclusive".into());
            }
            if total_share != SHARE_SLOTS {
                return Err(format!(
                    "--book-share percentages must sum to 100, got {total_share}"
                ));
            }
        }
        Ok(Some(Self {
            dir: dir.ok_or_else(|| format!("Missing --run-dir\n{USAGE}"))?,
            games,
            search_mode,
            workers,
            seed,
            books,
        }))
    }
}

pub(super) fn run(settings: Settings, stop: Arc<AtomicBool>) -> Result<(), String> {
    let started = Instant::now();
    let dir = &settings.dir;
    fs::create_dir_all(dir).map_err(|error| disk_error(dir, error))?;
    let _lock = lock_directory(dir)?;
    let games_dir = dir.join("games");

    let move_gen = MoveGen::init();
    let zobrist = Zobrist::default();
    let (samplers, manifest) = prepare_run(&settings, &move_gen)?;
    let (games, completed) = resume(dir, &games_dir, &manifest, settings.games)?;
    fs::create_dir_all(&games_dir).map_err(|error| disk_error(&games_dir, error))?;

    samplers.report_schedule(games);
    let initial = completed.len();
    eprintln!("Datagen: {initial}/{games} games already complete");
    let count = AtomicUsize::new(initial);
    let queue = Mutex::new(GameQueue {
        next_id: 0,
        completed,
        samplers,
    });
    let workers = settings.workers.min(games - initial);
    thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let handle = thread::Builder::new().spawn_scoped(scope, || {
                let result = run_worker(
                    settings.search_mode,
                    games,
                    &games_dir,
                    &queue,
                    &count,
                    &move_gen,
                    &zobrist,
                    &stop,
                );
                if result.is_err() {
                    stop.store(true, Relaxed);
                }
                result
            });
            match handle {
                Ok(handle) => handles.push(handle),
                Err(error) => {
                    stop.store(true, Relaxed);
                    return Err(format!("Could not start datagen worker: {error}"));
                }
            }
        }
        let mut result = Ok(());
        for handle in handles {
            let worker_result = handle
                .join()
                .unwrap_or_else(|_| Err("Datagen worker panicked".into()));
            if result.is_ok() {
                result = worker_result;
            }
        }
        result
    })?;
    drop(queue);

    let done = count.load(Relaxed);
    if done < games {
        return Err(format!(
            "Datagen interrupted with {done}/{games} games complete. \
             Resume with the same engine, books, shares, seed, and search limit. \
             Omit --games to use the saved target, or increase it to extend the run. \
             You can change --workers."
        ));
    }
    let report = publish::publish(dir, &games_dir, games, settings.seed)?;
    let seconds = started.elapsed().as_secs_f64();
    eprintln!(
        "Datagen complete: {} unique starts, {} unique rows from {} raw rows, {} new games in {:.2}s ({:.2} games/s)",
        report.starts,
        report.unique,
        report.raw,
        done - initial,
        seconds,
        (done - initial) as f64 / seconds
    );
    Ok(())
}

fn run_worker(
    search_mode: SearchMode,
    games: usize,
    games_dir: &Path,
    queue: &Mutex<GameQueue>,
    count: &AtomicUsize,
    move_gen: &MoveGen,
    zobrist: &Zobrist,
    stop: &Arc<AtomicBool>,
) -> Result<(), String> {
    let mut searcher = Searcher::from(&Position::default(move_gen, zobrist), false);
    searcher.search_config = SearchConfig {
        search_mode,
        log_uci_diagnostics: false,
        ..SearchConfig::default()
    };
    loop {
        let job = queue
            .lock()
            .map_err(|_| "Datagen queue lock poisoned")?
            .next(games, move_gen, zobrist, stop)?;
        let Some((id, opening)) = job else {
            return Ok(());
        };
        let Some(game) = play_game(opening, &mut searcher, move_gen, zobrist, stop, MAX_PLIES)
            .map_err(|error| format!("Game {id}: {error}"))?
        else {
            return Ok(());
        };
        commit_game(games_dir, id, &game)?;
        let done = count.fetch_add(1, Relaxed) + 1;
        if done % 50 == 0 || done == games {
            eprintln!("Datagen: {done}/{games} games complete");
        }
    }
}

struct GameQueue {
    next_id: usize,
    completed: HashSet<usize>,
    samplers: BookSamplers,
}

impl GameQueue {
    fn next(
        &mut self,
        games: usize,
        move_gen: &MoveGen,
        zobrist: &Zobrist,
        stop: &AtomicBool,
    ) -> Result<Option<(usize, Opening)>, String> {
        while self.next_id < games && !stop.load(Relaxed) {
            let id = self.next_id;
            self.next_id += 1;
            // Terminal rollouts consume pool entries, so advance the sampler for every game ID.
            let opening = self.samplers.next(id, move_gen, zobrist, stop)?;
            if !self.completed.contains(&id) {
                return Ok(opening.map(|opening| (id, opening)));
            }
        }
        Ok(None)
    }
}

enum BookSamplers {
    Pooled(Sampler),
    Weighted {
        schedule: BookSchedule,
        books: Vec<(PathBuf, Sampler)>,
    },
}

impl BookSamplers {
    fn next(
        &mut self,
        id: usize,
        move_gen: &MoveGen,
        zobrist: &Zobrist,
        stop: &AtomicBool,
    ) -> Result<Option<Opening>, String> {
        match self {
            Self::Pooled(sampler) => sampler.next(id as u64, move_gen, zobrist, stop),
            Self::Weighted { schedule, books } => {
                let (path, sampler) = &mut books[usize::from(schedule.slots[id % SHARE_SLOTS])];
                sampler
                    .next(id as u64, move_gen, zobrist, stop)
                    .map_err(|error| format!("{}: {error}", path.display()))
            }
        }
    }

    fn report_schedule(&self, games: usize) {
        if let Self::Weighted { schedule, books } = self {
            let counts = schedule.counts(games);
            for ((path, _), count) in books.iter().zip(counts) {
                eprintln!("{}: {count}/{games} games scheduled", path.display());
            }
        }
    }
}

struct BookSchedule {
    slots: [u8; SHARE_SLOTS],
}

impl BookSchedule {
    fn new(shares: &[usize]) -> Self {
        let mut slots = [0; SHARE_SLOTS];
        let mut assigned = [0; SHARE_SLOTS];
        for (index, book) in slots.iter_mut().enumerate() {
            // The first eligible slot is zero-indexed here. Equal deadlines retain CLI order.
            let (selected, _) = shares
                .iter()
                .enumerate()
                .filter(|&(book, &share)| assigned[book] * SHARE_SLOTS / share <= index)
                .min_by_key(|&(book, &share)| ((assigned[book] + 1) * SHARE_SLOTS).div_ceil(share))
                .expect("validated book shares have an eligible slot");
            *book = selected as u8;
            assigned[selected] += 1;
        }
        Self { slots }
    }

    fn counts(&self, games: usize) -> [usize; SHARE_SLOTS] {
        let mut counts = [0; SHARE_SLOTS];
        let (cycles, tail) = (games / SHARE_SLOTS, games % SHARE_SLOTS);
        for (index, &book) in self.slots.iter().enumerate() {
            counts[usize::from(book)] += cycles + usize::from(index < tail);
        }
        counts
    }
}

struct Game {
    start: String,
    rows: Vec<(String, i16)>,
    result: &'static str,
}

fn play_game(
    mut opening: Opening,
    searcher: &mut Searcher,
    move_gen: &MoveGen,
    zobrist: &Zobrist,
    stop: &Arc<AtomicBool>,
    max_plies: usize,
) -> Result<Option<Game>, String> {
    let start = opening.fen();
    let mut rows = Vec::new();
    searcher.tt.clear();
    searcher.import_position(
        &opening.position,
        Some(std::mem::take(&mut opening.history)),
    );
    for _ in 0..max_plies {
        if openings::is_terminal(&opening.position)
            || searcher.search_data[0].in_three_fold(&opening.position)
        {
            break;
        }
        if stop.load(Relaxed) {
            return Ok(None);
        }
        searcher.start_search(move_gen, zobrist, Some(Arc::clone(stop)));
        if stop.load(Relaxed) {
            return Ok(None);
        }
        let data = &searcher.search_data[0];
        let (Some(score), Some(mov)) = (data.completed_score(), searcher.collect_best_move())
        else {
            return Err(format!(
                "Search returned no score or move at {}",
                opening.fen()
            ));
        };
        let Some(legal_move) = opening
            .position
            .legal_moves()
            .iter()
            .copied()
            .find(|&legal| _move::move_eq(legal, mov))
        else {
            return Err(format!(
                "Search returned an illegal move at {}",
                opening.fen()
            ));
        };
        if let SearchMode::StaticDepth(depth) = searcher.search_config.search_mode {
            if data.completed_depth != depth {
                return Err(format!(
                    "Search stopped at depth {} of {depth}",
                    data.completed_depth
                ));
            }
        }
        if let Some(row) = training_row(&opening, legal_move, score) {
            rows.push(row);
        }
        opening.play(legal_move, move_gen, zobrist);
        searcher.sync_new_move(&opening.position, Some(legal_move));
    }
    let pos = &opening.position;
    let result = if pos.in_checkmate() {
        if pos.board.turn == WHITE {
            "0.0"
        } else {
            "1.0"
        }
    } else {
        "0.5"
    };
    Ok(Some(Game {
        start,
        rows,
        result,
    }))
}

fn training_row(opening: &Opening, legal_move: u32, score: i16) -> Option<(String, i16)> {
    let board = &opening.position.board;
    if score.abs() >= MATE_BOUND
        || board.nof_checkers != 0
        || _move::is_eating(legal_move)
        || _move::is_promotion(legal_move)
    {
        return None;
    }
    let white_score = if board.turn == WHITE { score } else { -score };
    Some((opening.fen(), white_score))
}

fn prepare_run(settings: &Settings, move_gen: &MoveGen) -> Result<(BookSamplers, String), String> {
    let binary =
        std::env::current_exe().map_err(|err| format!("Could not locate engine: {err}"))?;
    let build = checksum(&fs::read(&binary).map_err(|error| disk_error(&binary, error))?);
    let mut manifest = [
        "format=2".to_owned(),
        format!("engine_version={VERSION}"),
        format!("engine_sha256={build}"),
        format!("games={}", settings.games.unwrap_or(DEFAULT_GAMES)),
        match settings.search_mode {
            SearchMode::StaticDepth(depth) => format!("depth={depth}"),
            SearchMode::SoftNodes(nodes) => format!("soft_nodes={nodes}"),
            _ => return Err("Invalid datagen search mode".into()),
        },
        format!("seed={}", settings.seed),
        format!("random_plies={}", openings::RANDOM_PLIES),
        format!("minimum_opening_attempts={}", openings::MIN_ATTEMPTS),
        format!("max_self_play_plies={MAX_PLIES}"),
        format!("search_hash_mb={DEFAULT_TT_SIZE_MB}"),
        "sampling=quiet_non_mate".to_owned(),
        "label_deduplication=placement_and_mover".to_owned(),
        String::new(),
    ]
    .join("\n");
    let mut pool = Pool::default();
    let mut shares = Vec::new();
    let mut weighted = Vec::new();
    if settings.books.is_empty() {
        manifest.push_str("opening=startpos\n");
    }
    for (index, book) in settings.books.iter().enumerate() {
        let Book { path, share } = book;
        let number = index + 1;
        let bytes = fs::read(path).map_err(|error| disk_error(path, error))?;
        let digest = checksum(&bytes);
        manifest.push_str(&format!("book_{number}_sha256={digest}\n"));
        let contents = std::str::from_utf8(&bytes).map_err(|error| disk_error(path, error))?;
        let stats = pool.add_book(contents, move_gen);
        let overlap = if share.is_none() {
            format!(", {} overlapping earlier books", stats.overlap)
        } else {
            String::new()
        };
        eprintln!(
            "{}: {} valid, {} invalid, {} unique{overlap}",
            path.display(),
            stats.valid,
            stats.invalid,
            stats.unique
        );
        if stats.valid == 0 {
            return Err(format!(
                "{}: book has no valid standard-chess positions",
                path.display()
            ));
        }
        if let Some(share) = share {
            manifest.push_str(&format!("book_{number}_share={share}\n"));
            shares.push(*share);
            weighted.push((
                path.clone(),
                std::mem::take(&mut pool).sampler(settings.seed),
            ));
        }
    }
    let samplers = if weighted.is_empty() {
        if !settings.books.is_empty() {
            eprintln!("Opening pool: {} unique positions", pool.len());
        }
        BookSamplers::Pooled(pool.sampler(settings.seed))
    } else {
        BookSamplers::Weighted {
            schedule: BookSchedule::new(&shares),
            books: weighted,
        }
    };
    Ok((samplers, manifest))
}

fn checksum(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn lock_directory(dir: &Path) -> Result<File, String> {
    let path = dir.join(".lock");
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|error| disk_error(&path, error))?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => Err(format!("{}: run directory is locked", dir.display())),
        Err(TryLockError::Error(error)) => Err(disk_error(&path, error)),
    }
}

fn resume(
    dir: &Path,
    games_dir: &Path,
    manifest: &str,
    requested_games: Option<usize>,
) -> Result<(usize, HashSet<usize>), String> {
    let path = dir.join("manifest.txt");
    let games = requested_games.unwrap_or(DEFAULT_GAMES);
    let completed = match fs::read_to_string(&path) {
        Ok(previous) if previous == manifest => {
            return Ok((games, completed_games(games_dir, games)?));
        }
        Ok(previous) => {
            let previous_games = previous
                .lines()
                .find_map(|line| line.strip_prefix("games="))
                .and_then(|value| value.parse::<usize>().ok())
                .filter(|&value| value > 0)
                .ok_or_else(|| {
                    format!("{}: invalid games target in run manifest", path.display())
                })?;
            let manifest_at_previous_target = manifest.replacen(
                &format!("\ngames={games}\n"),
                &format!("\ngames={previous_games}\n"),
                1,
            );
            if previous != manifest_at_previous_target {
                let change = previous
                    .lines()
                    .zip(manifest_at_previous_target.lines())
                    .find(|(old, new)| old != new)
                    .map_or_else(
                        || "manifest entries changed".to_owned(),
                        |(old, new)| format!("expected {old}, got {new}"),
                    );
                return Err(format!(
                    "{}: run manifest does not match ({change})",
                    path.display()
                ));
            }
            let target = requested_games.unwrap_or(previous_games);
            if target < previous_games {
                return Err(format!(
                    "{}: cannot decrease --games from {previous_games} to {target}",
                    path.display()
                ));
            }
            let completed = completed_games(games_dir, previous_games)?;
            if target == previous_games {
                return Ok((target, completed));
            }
            completed
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let completed = completed_games(games_dir, games)?;
            if !completed.is_empty() || dir.join("positions.txt").exists() {
                return Err(format!(
                    "{}: manifest missing from an existing run",
                    path.display()
                ));
            }
            completed
        }
        Err(error) => return Err(disk_error(&path, error)),
    };
    atomic_write(&path, |output| output.write_all(manifest.as_bytes()))?;
    Ok((games, completed))
}

fn game_path(dir: &Path, id: usize) -> PathBuf {
    dir.join(format!("{id}.txt"))
}

fn completed_games(dir: &Path, games: usize) -> Result<HashSet<usize>, String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(HashSet::new()),
        Err(error) => return Err(disk_error(dir, error)),
    };
    let mut completed = HashSet::new();
    for entry in entries {
        let entry = entry.map_err(|error| disk_error(dir, error))?;
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "txt") {
            let id = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| stem.parse::<usize>().ok());
            if let Some(id) = id.filter(|&id| id < games && path == game_path(dir, id)) {
                completed.insert(id);
            } else {
                return Err(format!("{}: unexpected game file", path.display()));
            }
        }
    }
    Ok(completed)
}

fn commit_game(dir: &Path, id: usize, game: &Game) -> Result<(), String> {
    atomic_write(&game_path(dir, id), |output| {
        writeln!(output, "start {}", game.start)?;
        for (fen, score) in &game.rows {
            writeln!(output, "{fen} | {score} | {}", game.result)?;
        }
        Ok(())
    })
}

fn atomic_write(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
) -> Result<(), String> {
    atomic_write_from(path, &path.with_extension("tmp"), write)
}

fn atomic_write_from(
    path: &Path,
    temp: &Path,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
) -> Result<(), String> {
    let file = File::create(temp).map_err(|error| disk_error(temp, error))?;
    let mut output = BufWriter::new(file);
    write(&mut output)
        .and_then(|_| output.flush())
        .and_then(|_| output.get_ref().sync_all())
        .map_err(|error| disk_error(temp, error))?;
    drop(output);
    fs::rename(temp, path).map_err(|error| disk_error(path, error))?;
    #[cfg(unix)]
    {
        let parent = path.parent().unwrap();
        File::open(parent)
            .and_then(|directory| directory.sync_all())
            .map_err(|error| disk_error(parent, error))?;
    }
    Ok(())
}

fn disk_error(path: &Path, error: impl std::fmt::Display) -> String {
    format!("{}: {error}", path.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn book_schedule_assigns_exact_shares_and_breaks_ties_in_cli_order() {
        let schedule = BookSchedule::new(&[50, 40, 10]);
        assert_eq!(&schedule.slots[..10], &[0, 1, 0, 1, 0, 1, 0, 1, 0, 2]);
        assert_eq!(&schedule.counts(1_000)[..3], &[500, 400, 100]);
        assert_eq!(&schedule.counts(107)[..3], &[54, 43, 10]);
        assert_eq!(
            BookSchedule::new(&[1; 100]).slots,
            std::array::from_fn(|i| i as u8)
        );
    }

    #[test]
    fn book_schedule_rounds_each_share_at_every_partial_cycle() {
        let mut small_shares = vec![1; 73];
        small_shares.extend([9, 11, 7]);
        for shares in [&[50, 40, 10][..], &small_shares] {
            let schedule = BookSchedule::new(shares);
            let mut observed = vec![0; shares.len()];
            for id in 0..250 {
                let games = id + 1;
                observed[usize::from(schedule.slots[id % SHARE_SLOTS])] += 1;
                for (&share, &count) in shares.iter().zip(&observed) {
                    let scaled = games * share;
                    assert!(
                        (scaled / SHARE_SLOTS..=scaled.div_ceil(SHARE_SLOTS)).contains(&count),
                        "{share}% of {games} games yielded {count}"
                    );
                }
                assert_eq!(&schedule.counts(games)[..shares.len()], observed);
            }
        }
    }

    #[test]
    fn game_result_uses_the_board_after_the_last_allowed_ply() {
        let move_gen = MoveGen::init();
        let zobrist = Zobrist::default();
        let mut searcher = Searcher::from(&Position::default(&move_gen, &zobrist), false);
        searcher.search_config = SearchConfig::with_d(2);
        let stop = Arc::new(AtomicBool::new(false));
        let rook = "4k3/8/8/8/8/8/R7/4K3 w - - 0 1";
        for (name, fen, repeated, expects_move, result) in [
            (
                "white_mates_on_last_ply",
                "7k/8/5KQ1/8/8/8/8/8 w - - 0 1",
                false,
                true,
                "1.0",
            ),
            (
                "black_mates_on_last_ply",
                "8/8/8/8/8/5kq1/8/7K b - - 0 1",
                false,
                true,
                "0.0",
            ),
            ("ongoing_at_cap", rook, false, true, "0.5"),
            (
                "stalemate_before_search",
                "7k/5K2/6Q1/8/8/8/8/8 b - - 0 1",
                false,
                false,
                "0.5",
            ),
            (
                "fifty_move_draw",
                "4k3/8/8/8/8/8/R7/4K3 w - - 100 1",
                false,
                false,
                "0.5",
            ),
            (
                "insufficient_material",
                "4k3/8/8/8/8/8/8/4K3 w - - 0 1",
                false,
                false,
                "0.5",
            ),
            ("threefold_before_search", rook, true, false, "0.5"),
        ] {
            let position = Position::from(fen, &move_gen, &zobrist).unwrap();
            let hash = position.zhash;
            let history = if repeated {
                vec![hash, !hash, hash, !hash, hash]
            } else {
                vec![hash]
            };
            let opening = Opening {
                position,
                fullmove: 1,
                history,
            };
            let game = play_game(opening, &mut searcher, &move_gen, &zobrist, &stop, 1)
                .unwrap()
                .unwrap();
            assert_eq!(game.result, result, "{name}");
            assert_eq!(searcher.positions[0].zhash != hash, expects_move, "{name}");
        }
    }
}

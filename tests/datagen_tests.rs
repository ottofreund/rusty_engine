use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use rusty_engine::repr::{move_gen::MoveGen, position::Position};
use rusty_engine::utils::{fen_tool::board_to_fen, zobrist::Zobrist};

const ENGINE: &str = env!("CARGO_BIN_EXE_rusty_engine");
const START: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";
const ROOK: &str = "4k3/8/8/8/8/8/R7/4K3";

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "rusty-datagen-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn failure(output: Output, message: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && stderr.contains(message),
        "Expected failure containing {message:?}. Status {} and stderr {stderr:?}",
        output.status
    );
}

fn genfens(count: usize, seed: u64, book: &str) -> Output {
    Command::new(ENGINE)
        .args([
            format!("genfens {count} seed {seed} book {book}"),
            "quit".to_owned(),
        ])
        .output()
        .unwrap()
}

fn datagen_command(dir: &Path, depth: usize, workers: usize) -> Command {
    let mut cmd = Command::new(ENGINE);
    cmd.args(["datagen", "--run-dir"])
        .arg(dir)
        .args(["--depth", &depth.to_string()])
        .args(["--workers", &workers.to_string(), "--seed", "1"]);
    cmd
}

fn datagen(dir: &Path, games: usize, depth: usize, workers: usize, book: &Path) -> Command {
    let mut cmd = datagen_command(dir, depth, workers);
    cmd.args(["--games", &games.to_string(), "--book"])
        .arg(book);
    cmd
}

fn weighted_datagen(
    dir: &Path,
    games: Option<usize>,
    workers: usize,
    books: &[(usize, &Path)],
) -> Output {
    let mut cmd = datagen_command(dir, 1, workers);
    if let Some(games) = games {
        cmd.args(["--games", &games.to_string()]);
    }
    for (share, path) in books {
        cmd.args(["--book-share", &share.to_string()]).arg(path);
    }
    cmd.output().unwrap()
}

fn file_snapshot(path: &Path) -> (Vec<u8>, std::time::SystemTime) {
    (
        fs::read(path).unwrap(),
        fs::metadata(path).unwrap().modified().unwrap(),
    )
}

#[test]
fn genfens_fixed_seed_rolls_two_legal_plies() {
    let output = success(genfens(2, 1, "None"));
    assert_eq!(
        output,
        concat!(
            "info string genfens rnbqkbnr/pp1ppppp/2p5/8/8/1P6/P1PPPPPP/RNBQKBNR w KQkq - 0 2\n",
            "info string genfens rnbqkbnr/p1pppppp/8/1p6/8/P7/1PPPPPPP/RNBQKBNR w KQkq b6 0 2\n",
        )
    );
    let move_gen = MoveGen::init();
    let zobrist = Zobrist::default();
    let start = Position::default(&move_gen, &zobrist);
    let mut legal_starts = HashSet::new();
    for &first in start.legal_moves() {
        let mut next = start.clone();
        next.make_move(first, false, false, false, &move_gen, &zobrist);
        for &second in next.legal_moves() {
            let mut end = next.clone();
            end.make_move(second, false, false, false, &move_gen, &zobrist);
            let fen = board_to_fen(&end.board);
            legal_starts.insert(fen.strip_suffix('1').unwrap().to_owned() + "2");
        }
    }
    for line in output.lines() {
        let fen = line.strip_prefix("info string genfens ").unwrap();
        assert!(legal_starts.contains(fen));
        assert!(!Position::from(fen, &move_gen, &zobrist)
            .unwrap()
            .legal_moves()
            .is_empty());
    }
}

#[test]
fn genfens_accepts_fen_and_epd_counters_and_rejects_unusable_books() {
    let dir = TestDir::new();
    let book = dir.0.join("opening book.epd");
    let path = book.to_str().unwrap();
    fs::write(&book, format!("{ROOK} b - - 26 77\r\n")).unwrap();
    let fen_result = success(genfens(1, 2, path));
    assert!(fen_result.ends_with(" b - - 28 78\n"));
    fs::write(
        &book,
        format!("{ROOK} b - - id \"test; position\"; hmvc 26; fmvn 77;\n"),
    )
    .unwrap();
    assert_eq!(success(genfens(1, 2, path)), fen_result);
    fs::write(&book, format!("{ROOK} b - -\n")).unwrap();
    assert!(success(genfens(1, 2, path)).ends_with(" b - - 2 2\n"));

    fs::write(&book, "8/8/8/8/8/8/4K3/4k3 w - - 0 1\n").unwrap();
    failure(genfens(1, 2, path), "no valid standard-chess positions");
    fs::write(&book, "4k3/8/8/8/8/8/8/4K3 w - - 0 1\n").unwrap();
    failure(genfens(1, 2, path), "generation exhausted");
}

#[test]
fn datagen_hashes_book_bytes_with_an_empty_path() {
    let dir = TestDir::new();
    let book = dir.0.join("rook.epd");
    fs::write(&book, format!("{ROOK} w - - 0 1\r\n")).unwrap();
    let run = dir.0.join("run");
    success(
        datagen(&run, 1, 1, 1, &book)
            .env("PATH", "")
            .output()
            .unwrap(),
    );

    let manifest = fs::read_to_string(run.join("manifest.txt")).unwrap();
    assert_eq!(manifest.lines().next(), Some("format=2"));
    let book_digest = manifest
        .lines()
        .find_map(|line| line.strip_prefix("book_1_sha256="));
    assert_eq!(
        book_digest,
        Some("d50d9b0a1af8e53a226ccb29efc3879f8e5453fabd0028be94f9c34c1bbf5900")
    );
    assert!(run.join("positions.txt").is_file());
    fs::write(
        run.join("manifest.txt"),
        manifest.replacen("format=2", "format=1", 1),
    )
    .unwrap();
    failure(
        datagen(&run, 1, 1, 1, &book).output().unwrap(),
        "expected format=1, got format=2",
    );
}

#[test]
fn datagen_rejects_invalid_book_shares() {
    let dir = TestDir::new();
    for (args, message) in [
        (&["--book-share"][..], "Missing value for --book-share"),
        (&["--book-share", "100"], "Missing file for --book-share"),
        (&["--book-share", "0", "A"], "Invalid --book-share"),
        (&["--book-share", "-1", "A"], "Invalid --book-share"),
        (&["--book-share", "50.5", "A"], "Invalid --book-share"),
        (&["--book-share", "101", "A"], "Invalid --book-share"),
        (&["--book-share", "99", "A"], "must sum to 100, got 99"),
        (
            &["--book-share", "60", "A", "--book-share", "50", "B"],
            "must sum to 100, got 110",
        ),
        (
            &["--book", "A", "--book-share", "100", "B"],
            "--book and --book-share are mutually exclusive",
        ),
    ] {
        failure(
            datagen_command(&dir.0, 1, 1).args(args).output().unwrap(),
            message,
        );
    }
}

#[test]
fn datagen_book_share_exhaustion_reports_the_assigned_book_and_game() {
    let dir = TestDir::new();
    let usable = dir.0.join("rook.epd");
    let terminal = dir.0.join("terminal.epd");
    fs::write(&usable, format!("{ROOK} w - - 90 1\n")).unwrap();
    fs::write(&terminal, "4k3/8/8/8/8/8/8/4K3 w - - 0 1\n").unwrap();
    let run = dir.0.join("run");
    failure(
        weighted_datagen(&run, Some(2), 1, &[(50, &usable), (50, &terminal)]),
        &format!(
            "{}: Opening generation exhausted 128 attempts for game 1",
            terminal.display()
        ),
    );
    assert!(run.join("games/0.txt").is_file());
    assert!(!run.join("games/1.txt").exists());
}

#[test]
fn datagen_resumes_and_extends_book_shares_with_overlapping_openings() {
    let dir = TestDir::new();
    let [a, b, c] = ["A.epd", "B.epd", "C.epd"].map(|name| dir.0.join(name));
    fs::write(
        &a,
        format!("{ROOK} w - - 90 11\n{ROOK} w - - 90 901\n{ROOK} b - - 90 21\n"),
    )
    .unwrap();
    fs::write(
        &b,
        format!("4k3/8/8/8/8/8/8/4K3 w - - 0 1\n{ROOK} w - - 90 101\n{ROOK} b - - 90 111\n"),
    )
    .unwrap();
    fs::write(&c, format!("{ROOK} w - - 90 201\n")).unwrap();
    let books = [(50, a.as_path()), (40, b.as_path()), (10, c.as_path())];
    let run = dir.0.join("run");
    let game_file = |id| run.join("games").join(format!("{id}.txt"));
    success(weighted_datagen(&run, Some(11), 1, &books));
    let first_manifest = fs::read_to_string(run.join("manifest.txt")).unwrap();
    let entries: Vec<_> = first_manifest.lines().collect();
    for (index, (share, _)) in books.iter().enumerate() {
        let book = index + 1;
        assert!(entries.windows(2).any(|pair| {
            pair[0].starts_with(&format!("book_{book}_sha256="))
                && pair[1] == format!("book_{book}_share={share}")
        }));
    }

    // Leave completed games on both sides of the gap so resume must replay them in order.
    fs::remove_file(game_file(1)).unwrap();
    let saved_games: Vec<_> = (0..11)
        .filter(|&id| id != 1)
        .map(|id| {
            let path = game_file(id);
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH)
                .unwrap();
            let snapshot = file_snapshot(&path);
            (path, snapshot)
        })
        .collect();
    let resume = weighted_datagen(&run, None, 2, &books);
    assert!(String::from_utf8_lossy(&resume.stderr).contains("10/11 games already complete"));
    success(resume);
    let extension = weighted_datagen(&run, Some(23), 3, &books);
    let stderr = String::from_utf8_lossy(&extension.stderr);
    assert!(stderr.contains("11/23 games already complete"));
    for ((_, path), count) in books.iter().zip([12, 9, 2]) {
        assert!(stderr.contains(&format!("{}: {count}/23 games scheduled", path.display())));
    }
    success(extension);
    for (path, saved) in saved_games {
        assert_eq!(file_snapshot(&path), saved);
    }

    let fresh = dir.0.join("fresh");
    success(weighted_datagen(&fresh, Some(23), 2, &books));
    let mut observed = [0; 3];
    for id in 0..23 {
        let game = fs::read_to_string(game_file(id)).unwrap();
        assert_eq!(
            game,
            fs::read_to_string(fresh.join(format!("games/{id}.txt"))).unwrap()
        );
        let fullmove = game.lines().next().unwrap().rsplit_once(' ').unwrap().1;
        observed[match fullmove {
            "12" | "22" => 0,
            "102" | "112" => 1,
            "202" => 2,
            _ => panic!("unexpected opening fullmove {fullmove} for game {id}"),
        }] += 1;
    }
    assert_eq!(observed, [12, 9, 2]);
    let publication = run.join("positions.txt");
    let saved_publication = file_snapshot(&publication);
    assert!(!saved_publication.0.is_empty());
    assert_eq!(
        saved_publication.0,
        fs::read(fresh.join("positions.txt")).unwrap()
    );

    let manifest = run.join("manifest.txt");
    let saved_manifest = file_snapshot(&manifest);
    let changed = [(40, a.as_path()), (50, b.as_path()), (10, c.as_path())];
    failure(
        weighted_datagen(&run, Some(24), 1, &changed),
        "expected book_1_share=50, got book_1_share=40",
    );
    assert_eq!(file_snapshot(&manifest), saved_manifest);
    assert_eq!(file_snapshot(&publication), saved_publication);
}

#[test]
fn datagen_soft_nodes_publishes_and_resumes_with_the_same_limit() {
    let dir = TestDir::new();
    let book = dir.0.join("rook.epd");
    fs::write(&book, format!("{ROOK} w - - 0 1\n")).unwrap();
    let run = dir.0.join("run");
    let generate = |flags: &[&str]| {
        Command::new(ENGINE)
            .args(["datagen", "--run-dir"])
            .arg(&run)
            .args(["--workers", "1", "--book"])
            .arg(&book)
            .args(flags)
            .output()
            .unwrap()
    };
    failure(generate(&["--soft-nodes", "0"]), "Invalid --soft-nodes");
    failure(
        generate(&["--soft-nodes", "1", "--depth", "1"]),
        "mutually exclusive",
    );
    failure(
        generate(&["--depth", "1", "--soft-nodes", "1"]),
        "mutually exclusive",
    );

    success(generate(&["--games", "1", "--soft-nodes", "1"]));
    let manifest = fs::read_to_string(run.join("manifest.txt")).unwrap();
    assert!(manifest.lines().any(|line| line == "soft_nodes=1"));
    let positions = fs::read(run.join("positions.txt")).unwrap();
    assert!(!positions.is_empty());
    let reference = dir.0.join("reference");
    success(datagen(&reference, 1, 1, 1, &book).output().unwrap());
    assert_eq!(
        positions,
        fs::read(reference.join("positions.txt")).unwrap()
    );

    // Fail quickly if resume schedules an extra game.
    fs::create_dir(run.join("games/1.tmp")).unwrap();
    let resume = generate(&["--soft-nodes", "1"]);
    assert!(String::from_utf8_lossy(&resume.stderr).contains("1/1 games already complete"));
    success(resume);
    assert_eq!(
        fs::read_to_string(run.join("manifest.txt")).unwrap(),
        manifest
    );
    failure(
        generate(&["--soft-nodes", "2"]),
        "expected soft_nodes=1, got soft_nodes=2",
    );
    failure(generate(&[]), "expected soft_nodes=1, got depth=6");
}

#[test]
fn datagen_extends_a_published_run() {
    let dir = TestDir::new();
    let book = dir.0.join("openings.epd");
    fs::write(
        &book,
        format!("{START}\n{ROOK} w - - 0 1\n{ROOK} b - - 0 1\n"),
    )
    .unwrap();
    let run = dir.0.join("run");
    success(datagen(&run, 2, 1, 1, &book).output().unwrap());

    let manifest = run.join("manifest.txt");
    let publication = run.join("positions.txt");
    let original_manifest = fs::read_to_string(&manifest).unwrap();
    let original_positions = fs::read(&publication).unwrap();
    let game_files = ["games/0.txt", "games/1.txt"].map(|name| run.join(name));
    let snapshot = file_snapshot;
    let completed = game_files.each_ref().map(|path| {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
        snapshot(path)
    });

    let unexpected = run.join("games/2.txt");
    fs::copy(&game_files[0], &unexpected).unwrap();
    failure(
        datagen(&run, 4, 1, 2, &book).output().unwrap(),
        "2.txt: unexpected game file",
    );
    assert_eq!(fs::read_to_string(&manifest).unwrap(), original_manifest);
    assert_eq!(fs::read(&publication).unwrap(), original_positions);
    fs::remove_file(unexpected).unwrap();

    success(datagen(&run, 4, 1, 2, &book).output().unwrap());
    assert_eq!(
        fs::read_to_string(&manifest).unwrap(),
        original_manifest.replace("\ngames=2\n", "\ngames=4\n")
    );
    assert_eq!(game_files.each_ref().map(|path| snapshot(path)), completed);

    let reference = dir.0.join("reference");
    success(datagen(&reference, 4, 1, 1, &book).output().unwrap());
    let saved_publication = snapshot(&publication);
    assert_ne!(saved_publication.0, original_positions);
    assert_eq!(
        saved_publication.0,
        fs::read(reference.join("positions.txt")).unwrap()
    );

    let saved_manifest = snapshot(&manifest);
    for (games, depth, message) in [
        (3, 1, "cannot decrease --games from 4 to 3"),
        (5, 2, "expected depth=1, got depth=2"),
    ] {
        failure(
            datagen(&run, games, depth, 1, &book).output().unwrap(),
            message,
        );
        assert_eq!(snapshot(&manifest), saved_manifest);
        assert_eq!(snapshot(&publication), saved_publication);
    }
}

#[test]
fn datagen_labels_favor_white_for_both_movers() {
    let dir = TestDir::new();
    let book = dir.0.join("rook.epd");
    fs::write(&book, format!("{ROOK} w - - 0 1\n")).unwrap();
    let run = dir.0.join("run");
    success(datagen(&run, 1, 1, 1, &book).output().unwrap());
    let rows = fs::read_to_string(run.join("positions.txt")).unwrap();
    let game = fs::read_to_string(run.join("games/0.txt")).unwrap();
    let results: HashSet<_> = game
        .lines()
        .skip(1)
        .map(|row| row.rsplit_once(" | ").unwrap().1)
        .collect();
    assert_eq!(results.len(), 1);
    let mut colors = HashSet::new();
    for line in rows.lines() {
        let (labels, result) = line.rsplit_once(" | ").unwrap();
        assert!(results.contains(result) && matches!(result, "0.0" | "0.5" | "1.0"));
        let (fen, score) = labels.split_once(" | ").unwrap();
        let fields = fen.split_whitespace().collect::<Vec<_>>();
        let score = score.parse::<i16>().unwrap();
        assert_eq!(fields.len(), 6);
        if fields[0].contains('R') && score != 0 {
            colors.insert(fields[1]);
            assert!(score > 0, "{line}");
        }
    }
    assert_eq!(colors, HashSet::from(["w", "b"]));
}

#[test]
fn datagen_commits_a_game_with_zero_training_rows() {
    let dir = TestDir::new();
    let book = dir.0.join("endgame.epd");
    fs::write(&book, format!("{ROOK} b - - 97 1\n")).unwrap();
    let run = dir.0.join("run");
    success(datagen(&run, 2, 1, 1, &book).output().unwrap());
    let zero_row_game = run.join("games/1.txt");
    let game = fs::read_to_string(&zero_row_game).unwrap();
    assert!(game.starts_with("start "));
    assert_eq!(game.lines().count(), 1);
    let modified = fs::metadata(&zero_row_game).unwrap().modified().unwrap();
    success(datagen(&run, 2, 1, 2, &book).output().unwrap());
    assert_eq!(
        fs::metadata(zero_row_game).unwrap().modified().unwrap(),
        modified
    );
}

#[test]
fn datagen_rebuilds_publication_after_a_malformed_game() {
    let dir = TestDir::new();
    let book = dir.0.join("rook.epd");
    fs::write(&book, format!("{ROOK} w - - 0 1\n")).unwrap();
    let run = dir.0.join("run");
    let rerun = || datagen(&run, 1, 1, 1, &book).output().unwrap();
    success(rerun());

    let input = run.join("games/0.txt");
    let output = run.join("positions.txt");
    let previous = fs::read(&output).unwrap();
    let scratch = run.join(".publish");
    for labels in ["invalid | 1.0", "10", "10 | 0.1", "10 | 0.5 | 1.0"] {
        fs::write(
            &input,
            format!("start {START}\n{START} | 10 | 1.0\n{START} | {labels}\n"),
        )
        .unwrap();
        failure(rerun(), "0.txt: invalid completed game file");
        assert_eq!(fs::read(&output).unwrap(), previous);
        assert!(!scratch.exists());
    }

    fs::create_dir(&scratch).unwrap();
    fs::write(scratch.join("0-0.run"), "stale run").unwrap();
    fs::write(scratch.join("positions.tmp"), "stale output").unwrap();
    let game = format!("start {START}\n{START} | 10 | 1.0\n");
    fs::write(&input, &game).unwrap();
    let retry = rerun();
    assert!(String::from_utf8_lossy(&retry.stderr)
        .contains("1 unique starts, 1 unique rows from 1 raw rows, 0 new games"));
    success(retry);
    assert_eq!(fs::read_to_string(input).unwrap(), game);
    assert_eq!(
        fs::read_to_string(output).unwrap(),
        format!("{START} | 10 | 1.0\n")
    );
    assert!(!scratch.exists());
}

#[cfg(unix)]
#[test]
fn datagen_resumes_only_missing_games_across_worker_counts() {
    use std::process::Stdio;
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    let dir = TestDir::new();
    let book = dir.0.join("openings.epd");
    fs::write(
        &book,
        format!("{START}\n{ROOK} w - - 0 1\n{ROOK} b - - 0 1\n"),
    )
    .unwrap();
    let reference = dir.0.join("reference");
    let resumed = dir.0.join("resumed");
    let (games, depth) = (12, 4);
    success(
        datagen(&reference, games, depth, 2, &book)
            .output()
            .unwrap(),
    );
    let mut child = datagen(&resumed, games, depth, 1, &book)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let finished = |id| resumed.join("games").join(format!("{id}.txt"));
    let started = Instant::now();
    while !finished(0).exists() {
        assert!(child.try_wait().unwrap().is_none());
        assert!(started.elapsed() < Duration::from_secs(30));
        sleep(Duration::from_millis(5));
    }
    failure(
        datagen(&resumed, games, depth, 2, &book).output().unwrap(),
        "run directory is locked",
    );
    assert!(Command::new("kill")
        .args(["-s", "TERM", &child.id().to_string()])
        .status()
        .unwrap()
        .success());
    failure(child.wait_with_output().unwrap(), "Datagen interrupted");
    assert!(!resumed.join("positions.txt").exists());
    let completed: Vec<_> = (0..games)
        .filter(|&id| finished(id).is_file())
        .map(|id| (id, fs::metadata(finished(id)).unwrap().modified().unwrap()))
        .collect();
    assert!(!completed.is_empty() && completed.len() < games);
    let missing = (0..games).find(|&id| !finished(id).exists()).unwrap();
    fs::write(finished(missing).with_extension("tmp"), "partial game").unwrap();
    fs::write(resumed.join("positions.tmp"), "partial publication").unwrap();

    success(datagen(&resumed, games, depth, 3, &book).output().unwrap());
    assert_eq!(
        fs::read(reference.join("positions.txt")).unwrap(),
        fs::read(resumed.join("positions.txt")).unwrap()
    );
    let completed_files: Vec<_> = fs::read_dir(resumed.join("games")).unwrap().collect();
    assert_eq!(completed_files.len(), games);
    for id in 0..games {
        assert_eq!(
            fs::read(reference.join("games").join(format!("{id}.txt"))).unwrap(),
            fs::read(finished(id)).unwrap()
        );
    }
    for (id, modified) in completed {
        assert_eq!(
            fs::metadata(finished(id)).unwrap().modified().unwrap(),
            modified
        );
    }

    failure(
        datagen(&resumed, games, depth + 1, 1, &book)
            .output()
            .unwrap(),
        "expected depth=4, got depth=5",
    );
    fs::write(&book, START).unwrap();
    failure(
        datagen(&resumed, games, depth, 1, &book).output().unwrap(),
        "expected book_1_sha256=",
    );
}

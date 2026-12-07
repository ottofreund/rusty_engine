use std::cmp::{Ordering, Reverse};
use std::collections::BinaryHeap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::mem::size_of;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::{atomic_write_from, disk_error, game_path};

const BATCH_BYTES: usize = 32 * 1024 * 1024;
const MERGE_FAN_IN: usize = 32;
// Includes the longest generated FEN, score and result or start prefix, and CRLF.
const MAX_LINE_BYTES: usize = 134;
const INVALID_GAME: &str = "invalid completed game file";

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Report {
    pub(super) starts: usize,
    pub(super) raw: usize,
    pub(super) unique: usize,
}

pub(super) fn publish(
    dir: &Path,
    games_dir: &Path,
    games: usize,
    seed: u64,
) -> Result<Report, String> {
    publish_with_limits(dir, games_dir, games, seed, BATCH_BYTES, MERGE_FAN_IN)
}

fn publish_with_limits(
    dir: &Path,
    games_dir: &Path,
    games: usize,
    seed: u64,
    budget: usize,
    fan_in: usize,
) -> Result<Report, String> {
    let scratch = dir.join(".publish");
    match fs::remove_dir_all(&scratch) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(disk_error(&scratch, error)),
    }
    fs::create_dir(&scratch).map_err(|error| disk_error(&scratch, error))?;
    let result = publish_batches(dir, games_dir, games, seed, &scratch, budget, fan_in);
    let cleanup = fs::remove_dir_all(&scratch).map_err(|error| disk_error(&scratch, error));
    let report = result?;
    cleanup?;
    Ok(report)
}

fn publish_batches(
    dir: &Path,
    games_dir: &Path,
    games: usize,
    seed: u64,
    scratch: &Path,
    budget: usize,
    fan_in: usize,
) -> Result<Report, String> {
    let mut report = Report::default();
    let mut batch = Vec::<Record>::new();
    let mut text_bytes = 0;
    let mut runs = 0;
    let seed = seed.to_le_bytes();
    for id in 0..games {
        read_game(&game_path(games_dir, id), |kind, text, key_end| {
            let slots = |bytes| budget.saturating_sub(bytes + text.len()) / size_of::<Record>();
            let max_slots = slots(text_bytes);
            if !batch.is_empty() && (batch.capacity() > max_slots || batch.len() >= max_slots) {
                spill(&run_path(scratch, 0, runs), &mut batch)?;
                runs += 1;
                text_bytes = 0;
            }
            if batch.len() == batch.capacity() {
                let spare = slots(text_bytes).saturating_sub(batch.len());
                batch.reserve_exact(spare.clamp(1, batch.len().max(64)));
            }

            let ordinal = match kind {
                Kind::Start => id,
                Kind::Row => {
                    let ordinal = report.raw;
                    report.raw += 1;
                    ordinal
                }
            };
            batch.push(Record::new(&seed, kind, text, key_end, ordinal));
            text_bytes += text.len();
            Ok(())
        })?;
    }
    if !batch.is_empty() {
        spill(&run_path(scratch, 0, runs), &mut batch)?;
        runs += 1;
    }
    drop(batch);

    let mut pass = 0;
    while runs > fan_in {
        let next_runs = runs.div_ceil(fan_in);
        for run in 0..next_runs {
            let first = run * fan_in;
            let end = first + (runs - first).min(fan_in);
            let inputs = || (first..end).map(|i| run_path(scratch, pass, i));
            let path = run_path(scratch, pass + 1, run);
            write_run(&path, |output| {
                merge(inputs(), |record| record.write(output))
            })?;
            for input in inputs() {
                fs::remove_file(&input).map_err(|error| disk_error(&input, error))?;
            }
        }
        runs = next_runs;
        pass += 1;
    }

    atomic_write_from(
        &dir.join("positions.txt"),
        &scratch.join("positions.tmp"),
        |output| {
            let mut previous: Option<Record> = None;
            merge((0..runs).map(|i| run_path(scratch, pass, i)), |record| {
                if previous.as_ref().is_some_and(|last| record.same_key(last)) {
                    return Ok(());
                }
                match record.kind {
                    Kind::Start => report.starts += 1,
                    Kind::Row => {
                        writeln!(output, "{}", record.text)?;
                        report.unique += 1;
                    }
                }
                previous = Some(record);
                Ok(())
            })
        },
    )?;
    Ok(report)
}

fn read_game(
    path: &Path,
    mut emit: impl FnMut(Kind, &str, usize) -> Result<(), String>,
) -> Result<(), String> {
    let file = File::open(path).map_err(|error| disk_error(path, error))?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    let corrupt = || disk_error(path, INVALID_GAME);
    read_line(&mut reader, &mut line).map_err(|error| disk_error(path, error))?;
    let start = line.strip_prefix("start ").ok_or_else(corrupt)?;
    let (_, end) = fen_key_ends(start).ok_or_else(corrupt)?;
    emit(Kind::Start, &start[..end], end)?;

    while read_line(&mut reader, &mut line).map_err(|error| disk_error(path, error))? {
        let (fen, labels) = line.split_once(" | ").ok_or_else(corrupt)?;
        let (score, result) = labels.split_once(" | ").ok_or_else(corrupt)?;
        let (end, _) = fen_key_ends(fen).ok_or_else(corrupt)?;
        score.parse::<i16>().map_err(|_| corrupt())?;
        if !matches!(result, "0.0" | "0.5" | "1.0") {
            return Err(corrupt());
        }
        emit(Kind::Row, &line, end)?;
    }
    Ok(())
}

fn read_line(reader: &mut impl BufRead, line: &mut String) -> io::Result<bool> {
    line.clear();
    let bytes = reader.take(MAX_LINE_BYTES as u64 + 1).read_line(line)?;
    if bytes > MAX_LINE_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, INVALID_GAME));
    }
    if line.ends_with('\n') {
        line.pop();
        if line.ends_with('\r') {
            line.pop();
        }
    }
    Ok(bytes != 0)
}

fn fen_key_ends(fen: &str) -> Option<(usize, usize)> {
    let mut fields = fen.split(' ');
    let placement = fields.next()?;
    let mover = fields.next()?;
    let castling = fields.next()?;
    let ep = fields.next()?;
    let halfmove = fields.next()?;
    let fullmove = fields.next()?;
    if placement.is_empty()
        || !matches!(mover, "w" | "b")
        || castling.is_empty()
        || ep.is_empty()
        || halfmove.parse::<u32>().is_err()
        || fullmove.parse::<u64>().is_err()
        || fields.next().is_some()
        || !fen
            .bytes()
            .all(|byte| byte == b' ' || byte.is_ascii_graphic())
    {
        return None;
    }
    let mover_end = placement.len() + 1 + mover.len();
    let ep_end = mover_end + 2 + castling.len() + ep.len();
    Some((mover_end, ep_end))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Start,
    Row,
}

struct Record {
    hash: [u8; 16],
    ordinal: u64,
    kind: Kind,
    key_end: u8,
    text: Box<str>,
}

impl Record {
    fn new(seed: &[u8; 8], kind: Kind, text: &str, key_end: usize, ordinal: usize) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(seed);
        hasher.update(&text.as_bytes()[..key_end]);
        Self {
            hash: hasher.finalize()[..16].try_into().unwrap(),
            ordinal: ordinal as u64,
            kind,
            key_end: key_end as u8,
            text: text.into(),
        }
    }

    fn key(&self) -> &str {
        &self.text[..self.key_end as usize]
    }

    fn same_key(&self, other: &Self) -> bool {
        self.kind == other.kind && self.hash == other.hash && self.key() == other.key()
    }

    fn write(&self, output: &mut impl Write) -> io::Result<()> {
        let mut header = [0; 27];
        header[..16].copy_from_slice(&self.hash);
        header[16..24].copy_from_slice(&self.ordinal.to_le_bytes());
        header[24] = self.kind as u8;
        header[25] = self.key_end;
        header[26] = self.text.len() as u8;
        output.write_all(&header)?;
        output.write_all(self.text.as_bytes())
    }

    fn read(input: &mut impl BufRead) -> io::Result<Option<Self>> {
        if input.fill_buf()?.is_empty() {
            return Ok(None);
        }
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid publication run");
        let mut header = [0; 27];
        input.read_exact(&mut header)?;
        let kind = match header[24] {
            0 => Kind::Start,
            1 => Kind::Row,
            _ => return Err(invalid()),
        };
        let mut bytes = [0; MAX_LINE_BYTES];
        let text = bytes.get_mut(..header[26] as usize).ok_or_else(invalid)?;
        input.read_exact(text)?;
        let text = std::str::from_utf8(text).map_err(|_| invalid())?;
        let key_end = header[25];
        if key_end == 0 || !text.is_char_boundary(key_end as usize) {
            return Err(invalid());
        }
        Ok(Some(Self {
            hash: header[..16].try_into().unwrap(),
            ordinal: u64::from_le_bytes(header[16..24].try_into().unwrap()),
            kind,
            key_end,
            text: text.into(),
        }))
    }
}

impl Ord for Record {
    fn cmp(&self, other: &Self) -> Ordering {
        self.kind
            .cmp(&other.kind)
            .then_with(|| self.hash.cmp(&other.hash))
            .then_with(|| self.key().cmp(other.key()))
            .then_with(|| self.ordinal.cmp(&other.ordinal))
    }
}

impl PartialOrd for Record {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Record {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Record {}

fn run_path(scratch: &Path, pass: usize, run: usize) -> PathBuf {
    scratch.join(format!("{pass}-{run}.run"))
}

fn spill(path: &Path, batch: &mut Vec<Record>) -> Result<(), String> {
    batch.sort_unstable();
    write_run(path, |output| {
        for record in batch.drain(..) {
            record.write(output)?;
        }
        Ok(())
    })
}

fn write_run(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
) -> Result<(), String> {
    let result = (|| {
        let mut output = BufWriter::new(File::create(path)?);
        write(&mut output)?;
        output.flush()
    })();
    result.map_err(|error| disk_error(path, error))
}

fn merge(
    paths: impl Iterator<Item = PathBuf>,
    mut emit: impl FnMut(Record) -> io::Result<()>,
) -> io::Result<()> {
    let mut readers = Vec::new();
    let mut heap = BinaryHeap::new();
    for path in paths {
        let mut input = BufReader::new(File::open(path)?);
        if let Some(record) = Record::read(&mut input)? {
            heap.push(Reverse((record, readers.len())));
        }
        readers.push(input);
    }
    while let Some(Reverse((record, index))) = heap.pop() {
        emit(record)?;
        if let Some(record) = Record::read(&mut readers[index])? {
            heap.push(Reverse((record, index)));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publication_is_stable_across_batches_and_merge_passes() {
        let dir = std::env::temp_dir().join(format!("rusty-publish-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        struct TestDir(PathBuf);
        impl Drop for TestDir {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let dir = TestDir(dir);
        let games = &dir.0;
        let output = dir.0.join("positions.txt");
        let placement = "r3k2r/8/8/8/8/8/8/R3K2R";
        let start = format!("{placement} w KQkq -");
        let white = format!("{start} 0 1 | 11 | 1.0");
        let black = format!("{placement} b KQkq - 4 8 | -10 | 1.0");
        let other = "4k3/8/8/8/8/8/R7/4K3 b - - 0 2 | 9 | 0.5";

        fs::write(
            game_path(games, 2),
            format!("start {placement} w - - 0 1\n{placement} b - - 6 8 | 99 | 0.0\n"),
        )
        .unwrap();
        fs::write(
            game_path(games, 1),
            format!("start {start} 9 44\n{placement} w KQ - 6 3 | 50 | 0.5\n{other}\n"),
        )
        .unwrap();
        fs::write(
            game_path(games, 0),
            format!("start {start} 0 1\n{white}\n{placement} w - - 15 21 | -999 | 1.0\n{black}\n"),
        )
        .unwrap();

        for (budget, fan_in) in [(1, 2), (256, 3), (BATCH_BYTES, MERGE_FAN_IN)] {
            assert_eq!(
                publish_with_limits(&dir.0, games, 3, 42, budget, fan_in).unwrap(),
                Report {
                    starts: 2,
                    raw: 6,
                    unique: 3
                }
            );
            assert_eq!(
                fs::read_to_string(&output).unwrap(),
                format!("{black}\n{other}\n{white}\n")
            );
        }

        for id in 0..3 {
            fs::write(game_path(games, id), format!("start {start} {id} 1\n")).unwrap();
        }
        assert_eq!(
            publish_with_limits(&dir.0, games, 3, 42, 1, 2).unwrap(),
            Report {
                starts: 1,
                raw: 0,
                unique: 0
            }
        );
        assert!(fs::read(output).unwrap().is_empty());
        assert!(!dir.0.join(".publish").exists());
    }

    #[test]
    fn colliding_hashes_sort_by_full_key_then_ordinal() {
        let seed = 42u64.to_le_bytes();
        let first = Record::new(&seed, Kind::Row, "placement b | 11", 11, 0);
        let later = Record::new(&seed, Kind::Row, "placement b | 99", 11, 2);
        let mut other = Record::new(&seed, Kind::Row, "placement w | 22", 11, 1);
        other.hash = first.hash;
        assert!(first.same_key(&later));
        assert!(!first.same_key(&other));
        assert!(first < later && later < other);
    }
}

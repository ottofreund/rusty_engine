mod openings;
mod run;

use std::fs;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;

use crate::{repr::move_gen::MoveGen, utils::zobrist::Zobrist};
use openings::Pool;

pub fn genfens(command: &str) -> Result<(), String> {
    let usage = "Usage: rusty_engine \"genfens N seed S book PATH\" \"quit\"";
    let (args, book) = command.split_once(" book ").ok_or(usage)?;
    let ["genfens", count, "seed", seed] = args.split_whitespace().collect::<Vec<_>>()[..] else {
        return Err(usage.to_owned());
    };
    let count: u64 = count.parse().map_err(|_| "Invalid genfens count")?;
    let seed = seed.parse().map_err(|_| "Invalid genfens seed")?;
    let book = book.trim();
    if book.is_empty() {
        return Err(usage.to_owned());
    }

    let move_gen = MoveGen::init();
    let zobrist = Zobrist::default();
    let mut pool = Pool::default();
    if book != "None" {
        let contents = fs::read_to_string(book).map_err(|error| format!("{book}: {error}"))?;
        if pool.add_book(&contents, &move_gen).valid == 0 {
            return Err(format!(
                "{book}: book has no valid standard-chess positions"
            ));
        }
    }
    let mut sampler = pool.sampler(seed);
    let stop = AtomicBool::new(false);
    let mut stdout = io::BufWriter::new(io::stdout().lock());
    for id in 0..count {
        let opening = sampler.next(id, &move_gen, &zobrist, &stop)?.unwrap();
        writeln!(stdout, "info string genfens {}", opening.fen())
            .map_err(|error| error.to_string())?;
    }
    stdout.flush().map_err(|error| error.to_string())
}

pub async fn run_cli(args: impl Iterator<Item = String>) -> Result<(), String> {
    let Some(settings) = run::Settings::parse(args)? else {
        println!("{}", run::USAGE);
        return Ok(());
    };
    let stop = Arc::new(AtomicBool::new(false));
    let signal_error = |error| format!("Could not install datagen signal handlers: {error}");
    #[cfg(unix)]
    let _handlers = UnixSignals::install(&stop).map_err(signal_error)?;
    #[cfg(windows)]
    let signal_task = {
        let mut interrupt = tokio::signal::windows::ctrl_c().map_err(signal_error)?;
        let stop = Arc::clone(&stop);
        tokio::spawn(async move {
            interrupt.recv().await;
            stop.store(true, Relaxed);
        })
    };
    let result = tokio::task::spawn_blocking(move || run::run(settings, stop)).await;
    #[cfg(windows)]
    signal_task.abort();
    result.map_err(|error| format!("Datagen failed: {error}"))?
}

#[cfg(unix)]
struct UnixSignals(Vec<signal_hook_registry::SigId>);

#[cfg(unix)]
impl UnixSignals {
    fn install(stop: &Arc<AtomicBool>) -> io::Result<Self> {
        let mut handlers = Self(Vec::new());
        for signal in [libc::SIGINT, libc::SIGTERM] {
            let stop = Arc::clone(stop);
            // The handler only stores to a lock-free atomic.
            let handler = unsafe {
                signal_hook_registry::register(signal, move || {
                    stop.store(true, Relaxed);
                })
            }?;
            handlers.0.push(handler);
        }
        Ok(handlers)
    }
}

#[cfg(unix)]
impl Drop for UnixSignals {
    fn drop(&mut self) {
        for &handler in &self.0 {
            signal_hook_registry::unregister(handler);
        }
    }
}

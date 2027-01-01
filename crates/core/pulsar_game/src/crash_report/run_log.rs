//! The log file of a released game.
//!
//! Logging starts before the game knows whether it writes a file, and where:
//! that is in its content. Until then the lines wait here ([`State::Waiting`]).
//!
//! The file is for a player to send, so it does not say who they are:
//! [`Private`] takes the folders named after them out of every line.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use engine_fs::disk_budget::{self, Budget, CappedLog};
use engine_fs::private_paths::Private;

/// The most that waits for the file. A game that logs more before it has found
/// its content keeps the first lines.
const WAITING_BYTES: usize = 1024 * 1024;
/// How much of the start and of the end of the log a crash report has.
const START_BYTES: usize = 16 * 1024;
const END_BYTES: usize = 128 * 1024;
/// The files a run's [`CappedLog`] takes: the start, the previous and the
/// current one.
const SEGMENTS: usize = 3;
/// Runs whose logs are kept, when they fit the limit.
const RUNS: usize = 10;

/// Whether lines are wanted at all: read for every event that is logged.
static WANTED: AtomicBool = AtomicBool::new(true);
static LOG: Mutex<Option<RunLog>> = Mutex::new(None);

/// What becomes of the lines.
enum State {
    /// Nobody said yet.
    Waiting(Vec<u8>),
    Open(CappedLog),
    /// Only a crash report wants them.
    Kept,
}

/// One run's log.
struct RunLog {
    state: State,
    private: Private,
    start: Vec<u8>,
    end: VecDeque<u8>,
    bytes: usize,
}

impl RunLog {
    fn new(private: Private) -> Self {
        Self {
            state: State::Waiting(Vec::new()),
            private,
            start: Vec::new(),
            end: VecDeque::new(),
            bytes: 0,
        }
    }

    fn take(&mut self, line: &[u8]) {
        let line = self.private.without(line);
        self.bytes += line.len();
        if self.start.len() + line.len() <= START_BYTES {
            self.start.extend_from_slice(&line);
        }
        let last = &line[line.len().saturating_sub(END_BYTES)..];
        let over = (self.end.len() + last.len()).saturating_sub(END_BYTES);
        self.end.drain(..over);
        self.end.extend(last);
        match &mut self.state {
            State::Waiting(waiting) => {
                if waiting.len() + line.len() <= WAITING_BYTES {
                    waiting.extend_from_slice(&line);
                }
            }
            // A full disk must not end the game, nor fill its other log.
            State::Open(file) => drop(file.write_all(&line)),
            State::Kept => {}
        }
    }

    fn open(&mut self, mut file: CappedLog) {
        if let State::Waiting(waiting) = &self.state {
            let _ = file.write_all(waiting);
        }
        self.state = State::Open(file);
    }

    /// The start of the log, unless the end has it all, and the end.
    fn ends(&self) -> (String, String) {
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        let end: Vec<u8> = self.end.iter().copied().collect();
        if self.bytes <= END_BYTES {
            return (String::new(), text(&end));
        }
        // It was cut somewhere in a line.
        let whole = end
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(0, |at| at + 1);
        (text(&self.start), text(&end[whole..]))
    }
}

fn log() -> MutexGuard<'static, Option<RunLog>> {
    LOG.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether what is logged goes anywhere from here.
pub(crate) fn wanted() -> bool {
    WANTED.load(Ordering::Relaxed)
}

/// Where the lines go: for the logging thread to write to, one line a call.
pub(crate) struct Lines;

impl Write for Lines {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        if wanted() {
            log()
                .get_or_insert_with(|| RunLog::new(Private::of_this_user()))
                .take(line);
        }
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut *log() {
            Some(RunLog {
                state: State::Open(file),
                ..
            }) => file.flush(),
            _ => Ok(()),
        }
    }
}

/// This run writes no log and no report.
pub(crate) fn off() {
    WANTED.store(false, Ordering::Relaxed);
    *log() = None;
}

/// This run writes no log, but a report has the end of it.
pub(crate) fn keep_in_memory() {
    log()
        .get_or_insert_with(|| RunLog::new(Private::of_this_user()))
        .state = State::Kept;
}

/// Write the log to `<folder>/<name>.log`, and remove old ones first, so that
/// together they take at most `limit` bytes.
pub(crate) fn open(folder: &Path, name: &str, limit: u64) -> anyhow::Result<()> {
    engine_fs::virtual_fs::create_dir_all(folder)?;
    // Half for this run, half for those before it.
    disk_budget::enforce(
        folder,
        &Budget {
            max_bytes: limit / 2,
            max_entries: (RUNS - 1) * SEGMENTS,
            keep_newest: 0,
            // Another copy of the game may be running.
            min_idle: Duration::from_secs(60),
        },
    );
    let file = CappedLog::open(
        folder.join(format!("{name}.log")),
        limit / 2 / SEGMENTS as u64,
    )?;
    log()
        .get_or_insert_with(|| RunLog::new(Private::of_this_user()))
        .open(file);
    Ok(())
}

/// The start and the end of the log so far, once the line with `last` in it
/// got here, or after `wait`: lines come from a thread of their own.
pub(crate) fn ends_with(last: &str, wait: Duration) -> (String, String) {
    let until = Instant::now() + wait;
    loop {
        let ends = log().as_ref().map(RunLog::ends).unwrap_or_default();
        if ends.1.contains(last) || Instant::now() >= until {
            return ends;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Two places to write to at once, each line.
pub(crate) struct Both<A, B>(pub A, pub B);

impl<A: Write, B: Write> Write for Both<A, B> {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        // One that is closed does not keep the line from the other.
        let _ = self.0.write_all(line);
        let _ = self.1.write_all(line);
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let _ = self.0.flush();
        self.1.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_log() -> RunLog {
        RunLog::new(Private::of([("/home/ann", "~")]))
    }

    fn read(path: &Path) -> String {
        engine_fs::virtual_fs::read_to_string(path).unwrap()
    }

    #[test]
    fn lines_from_before_the_file_are_in_it_and_name_nobody() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("run.log");
        let mut log = run_log();
        log.take(b"early /home/ann/game\n");
        log.open(CappedLog::open(&path, 1024).unwrap());
        log.take(b"late /home/ann/save\n");
        assert_eq!(read(&path), "early ~/game\nlate ~/save\n");
        let (start, end) = log.ends();
        assert_eq!((start.as_str(), end), ("", read(&path)));
    }

    #[test]
    fn a_long_log_keeps_its_start_and_its_end() {
        let mut log = run_log();
        let mut line = 0;
        while log.bytes < 4 * END_BYTES {
            log.take(format!("line {line}\n").as_bytes());
            line += 1;
        }
        let (start, end) = log.ends();
        assert!(start.starts_with("line 0\n") && start.len() <= START_BYTES);
        assert!(end.starts_with("line "), "no part of a line");
        assert!(end.ends_with(&format!("line {}\n", line - 1)));
        assert!(end.len() <= END_BYTES);
        let State::Waiting(waiting) = &log.state else {
            panic!("nobody opened it");
        };
        assert!(waiting.len() <= WAITING_BYTES);
    }
}

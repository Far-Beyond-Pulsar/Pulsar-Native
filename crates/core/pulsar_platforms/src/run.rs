//! Running a built game: what whoever ships a build asks for
//! ([`LaunchRequest`]), what the platform gives back while the game runs
//! ([`RunningGame`]), and how what the game says gets there ([`GameOutput`]).
//!
//! Starting the game, watching it and collecting its output are the platform
//! plugin's, wherever the game runs. [`follow`] is what platforms that watch it
//! through a program of this machine share.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use smol::io::{AsyncBufReadExt as _, AsyncRead, BufReader};
use smol::process::Child;

/// Most of a game's error output kept to report a failure with.
const KEPT_BYTES: usize = 256 * 1024;
/// How long an ended program's output is still read: a program it started may
/// hold the pipe open long after.
const DRAIN: Duration = Duration::from_secs(5);
/// How often a platform measures a running game.
pub const SAMPLE_EVERY: Duration = Duration::from_secs(1);

/// How a line of a game's output was meant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineLevel {
    Info,
    Warn,
    Error,
}

impl LineLevel {
    /// The level `text` names for itself, as the engine's log lines do, else
    /// `otherwise`.
    pub fn of(text: &str, otherwise: Self) -> Self {
        let mut words = text.split_whitespace().take(3);
        words
            .find_map(|word| match word {
                "ERROR" => Some(Self::Error),
                "WARN" => Some(Self::Warn),
                "INFO" | "DEBUG" | "TRACE" => Some(Self::Info),
                _ => None,
            })
            .unwrap_or(otherwise)
    }
}

/// Where the lines a running game writes go.
#[derive(Clone)]
pub struct GameOutput(Arc<dyn Fn(LineLevel, &str) + Send + Sync>);

impl GameOutput {
    pub fn new(sink: impl Fn(LineLevel, &str) + Send + Sync + 'static) -> Self {
        Self(Arc::new(sink))
    }

    pub fn line(&self, level: LineLevel, text: &str) {
        (self.0)(level, text);
    }
}

impl std::fmt::Debug for GameOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GameOutput")
    }
}

/// What a running game and the device it runs on use, at one moment. A
/// platform leaves `None` what it cannot measure.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GameSample {
    /// Bytes the game holds, in memory or swapped out.
    pub memory: Option<u64>,
    /// The game's processor use, in percent of the whole device.
    pub cpu: Option<f32>,
    pub device_memory_used: Option<u64>,
    pub device_memory_total: Option<u64>,
    /// The device's processor use, in percent.
    pub device_cpu: Option<f32>,
}

/// Where the measurements of a running game go.
#[derive(Clone)]
pub struct GameMetrics(Arc<dyn Fn(GameSample) + Send + Sync>);

impl GameMetrics {
    pub fn new(sink: impl Fn(GameSample) + Send + Sync + 'static) -> Self {
        Self(Arc::new(sink))
    }

    pub fn report(&self, sample: GameSample) {
        (self.0)(sample);
    }
}

impl std::fmt::Debug for GameMetrics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GameMetrics")
    }
}

/// How to start a shipped game.
#[derive(Clone, Debug)]
pub struct LaunchRequest {
    /// Arguments for the game.
    pub args: Vec<String>,
    /// What each copy is given on top, by its index: the role of each in a
    /// multiplayer run. A copy past the end gets nothing more.
    pub instance_args: Vec<Vec<String>>,
    /// Variables it is run with.
    pub env: Vec<(String, String)>,
    /// Variables only the first copy is run with.
    pub first_env: Vec<(String, String)>,
    /// How many copies to run, where the platform can run several.
    pub instances: u16,
    /// Files of which the first copy writes one once the others may start: they
    /// wait for any of them. None: they start at once.
    pub ready_files: Vec<std::path::PathBuf>,
    /// Where what the game says goes. Lines are given only while
    /// [`RunningGame`] is awaited.
    pub output: GameOutput,
    /// Where measurements go, when whoever ships wants them. A platform that
    /// cannot measure reports none. Given, like the lines, only while
    /// [`RunningGame`] is awaited.
    pub metrics: Option<GameMetrics>,
}

impl LaunchRequest {
    /// One copy of the game with nothing added, saying into `output`.
    pub fn new(output: GameOutput) -> Self {
        Self {
            args: Vec::new(),
            instance_args: Vec::new(),
            env: Vec::new(),
            first_env: Vec::new(),
            instances: 1,
            ready_files: Vec::new(),
            output,
            metrics: None,
        }
    }
}

/// A game that stopped on its own and did not end well.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameFailure {
    /// One line saying what happened.
    pub reason: String,
    /// The end of what the game said about it.
    pub output: String,
}

type Watching = Pin<Box<dyn Future<Output = Result<(), GameFailure>> + Send>>;

/// A started game. Awaiting [`watch`](Self::watch) passes on what it says until
/// it ends; dropping that, or this, stops the game.
pub struct RunningGame(Watching);

impl RunningGame {
    pub fn new(watch: impl Future<Output = Result<(), GameFailure>> + Send + 'static) -> Self {
        Self(Box::pin(watch))
    }

    pub fn watch(self) -> Watching {
        self.0
    }
}

impl std::fmt::Debug for RunningGame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RunningGame")
    }
}

/// The end of a stream of lines, within a bound: a game that logs without end
/// must not grow the memory of whoever watches it.
#[derive(Clone, Default)]
pub struct Tail(Arc<Mutex<String>>);

impl Tail {
    pub fn push(&self, line: &str) {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        kept.push_str(line);
        kept.push('\n');
        if kept.len() > 2 * KEPT_BYTES {
            let mut cut = kept.len() - KEPT_BYTES;
            while !kept.is_char_boundary(cut) {
                cut += 1;
            }
            kept.drain(..cut);
        }
    }

    pub fn text(&self) -> String {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .trim()
            .to_owned()
    }
}

/// Pass every line of `pipe` to `line` until it closes.
async fn read_lines(pipe: Option<impl AsyncRead + Unpin>, line: impl Fn(&str)) {
    let Some(pipe) = pipe else { return };
    let mut reader = BufReader::new(pipe);
    let mut bytes = Vec::new();
    while let Ok(read) = reader.read_until(b'\n', &mut bytes).await {
        if read == 0 {
            break;
        }
        line(String::from_utf8_lossy(&bytes).trim_end_matches(['\r', '\n']));
        bytes.clear();
    }
}

/// Pass what `child` prints to `output`, each line behind `prefix`, until it
/// ends. It fails when the program did, with the end of its error output.
/// Its standard output and error have to be pipes.
pub async fn follow(
    mut child: Child,
    output: GameOutput,
    prefix: String,
) -> Result<(), GameFailure> {
    let errors = Tail::default();
    let stdout = read_lines(child.stdout.take(), |line| {
        output.line(
            LineLevel::of(line, LineLevel::Info),
            &format!("{prefix}{line}"),
        );
    });
    let stderr = read_lines(child.stderr.take(), |line| {
        errors.push(line);
        output.line(
            LineLevel::of(line, LineLevel::Warn),
            &format!("{prefix}{line}"),
        );
    });
    let printed = async {
        smol::future::zip(stdout, stderr).await;
    };
    let ended = async {
        let status = child.status().await;
        smol::Timer::after(DRAIN).await;
        Some(status)
    };
    // The pipes close with the program, normally; `ended` bounds the rest.
    let status = smol::future::or(
        async {
            printed.await;
            None
        },
        ended,
    )
    .await;
    let status = match status {
        Some(status) => status,
        None => child.status().await,
    };
    match status {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(GameFailure {
            reason: format!("The game ended with {status}"),
            output: errors.text(),
        }),
        Err(error) => Err(GameFailure {
            reason: format!("The game could not be waited for: {error}"),
            output: errors.text(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_says_its_own_level() {
        let level = |text| LineLevel::of(text, LineLevel::Info);
        assert_eq!(level("ERROR game: no content"), LineLevel::Error);
        assert_eq!(
            level("2026-01-01T00:00:00Z  WARN game: slow"),
            LineLevel::Warn
        );
        assert_eq!(level("a plain line"), LineLevel::Info);
        assert_eq!(LineLevel::of("panicked", LineLevel::Warn), LineLevel::Warn);
    }
}

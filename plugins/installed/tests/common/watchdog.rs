//! A time limit for tests that render (include this file with `#[path]`). A
//! GPU wait that never returns, a driver deadlock or a channel nobody answers
//! can't be unwound, so a watchdog thread prints where the test stopped and
//! aborts the process. While the test runs it prints the same once a minute,
//! so a slow run reads differently from a stuck one.

use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct State {
    stage: Mutex<String>,
    ticks: AtomicU64,
    done: AtomicBool,
}

/// Watches until dropped.
pub struct Watchdog {
    state: Arc<State>,
}

impl Watchdog {
    /// Aborts when `limit` passes with neither a [`tick`](Self::tick) nor a
    /// new [`stage`](Self::stage).
    pub fn start(limit: Duration) -> Self {
        let state = Arc::new(State::default());
        let watched = Arc::clone(&state);
        std::thread::spawn(move || {
            let start = Instant::now();
            let mut last = (0, Instant::now());
            let mut reported = Instant::now();
            while !watched.done.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(500));
                let ticks = watched.ticks.load(Ordering::Relaxed);
                if ticks != last.0 {
                    last = (ticks, Instant::now());
                }
                let stalled = last.1.elapsed() > limit;
                if !stalled && reported.elapsed() < Duration::from_secs(60) {
                    continue;
                }
                reported = Instant::now();
                let stage = watched
                    .stage
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let message = format!(
                    "{}: {stage}, {ticks} steps in {} s, the last one {} s ago\n",
                    if stalled { "STALLED" } else { "running" },
                    start.elapsed().as_secs(),
                    last.1.elapsed().as_secs(),
                );
                // Past the test's output capture.
                let _ = std::io::stderr().write_all(message.as_bytes());
                if stalled {
                    // Not `exit`: it waits for locks a deadlock may hold.
                    std::process::abort();
                }
            }
        });
        Self { state }
    }

    /// What the test is doing now.
    pub fn stage(&self, stage: impl Into<String>) {
        *self.state.stage.lock().unwrap_or_else(|e| e.into_inner()) = stage.into();
        self.tick();
    }

    /// One more step done (a frame, a GPU wait).
    pub fn tick(&self) {
        self.state.ticks.fetch_add(1, Ordering::Relaxed);
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.state.done.store(true, Ordering::Relaxed);
    }
}

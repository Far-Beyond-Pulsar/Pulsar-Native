//! Tick-time breakdown of the simulation, for reading from a log.
//!
//! With `PULSAR_FRAME_STATS` set (see [`crate::frame_stats`]), the tick loop
//! logs a `TICK_STATS` line once per report interval, at info level under
//! target `pulsar_game::tick_stats`: ticks per second, the mean and worst time
//! of a tick, and the mean and worst time of each of its stages. Off, it costs
//! one branch per stage.
//!
//! A frame can be on time while the tick is not: what moves then stands still,
//! and the physics thread waits, with nothing in the frame's numbers. `between`
//! is the time from the end of one tick to the start of the next. It is long
//! when the thread overslept or did not get a processor.

use std::time::Duration;

use crate::clock::Instant;
use crate::stage_times::{interval, ms, StageTimes};

const STAGES: [&str; 8] = [
    "input",
    "level_flow",
    "systems",
    "scripts",
    "streaming",
    "assets",
    "net",
    "between",
];

/// Mouse and keyboard, delivered to what listens.
pub(crate) const INPUT: usize = 0;
/// A level that is loading or ending.
pub(crate) const LEVEL_FLOW: usize = 1;
/// Systems, components and their events.
pub(crate) const SYSTEMS: usize = 2;
/// The script phase, host requests and saves.
pub(crate) const SCRIPTS: usize = 3;
/// Cells and sublevels.
pub(crate) const STREAMING: usize = 4;
/// Removed components, late events and loaded assets.
pub(crate) const ASSETS: usize = 5;
/// The session, and what the tick changed.
pub(crate) const NET: usize = 6;
const BETWEEN: usize = 7;

/// The tick loop's accumulating report.
pub(crate) struct TickStats {
    interval: Option<Duration>,
    since: Instant,
    ticks: u32,
    total: Duration,
    worst: Duration,
    stages: StageTimes<{ STAGES.len() }>,
    began: Instant,
    mark: Instant,
    ended: Option<Instant>,
}

impl Default for TickStats {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            interval: interval(),
            since: now,
            ticks: 0,
            total: Duration::ZERO,
            worst: Duration::ZERO,
            stages: StageTimes::default(),
            began: now,
            mark: now,
            ended: None,
        }
    }
}

impl TickStats {
    pub(crate) fn begin(&mut self) {
        if self.interval.is_none() {
            return;
        }
        let now = Instant::now();
        if let Some(ended) = self.ended.take() {
            self.stages.add(BETWEEN, now - ended);
        }
        self.began = now;
        self.mark = now;
    }

    /// The stage that started at the last mark ended now.
    pub(crate) fn mark(&mut self, stage: usize) {
        if self.interval.is_some() {
            let now = Instant::now();
            self.stages.add(stage, now - self.mark);
            self.mark = now;
        }
    }

    /// The tick ended; log when the interval is over.
    pub(crate) fn end(&mut self) {
        let Some(interval) = self.interval else {
            return;
        };
        let now = Instant::now();
        let took = now - self.began;
        self.ticks += 1;
        self.total += took;
        self.worst = self.worst.max(took);
        self.ended = Some(now);
        let elapsed = now - self.since;
        if elapsed < interval {
            return;
        }
        tracing::info!(
            target: "pulsar_game::tick_stats",
            "TICK_STATS tps={:.1} tick_ms={:.2}/{:.2} | mean/worst ms:{}",
            f64::from(self.ticks) / elapsed.as_secs_f64(),
            ms(self.total) / f64::from(self.ticks),
            ms(self.worst),
            self.stages.report(&STAGES, self.ticks),
        );
        *self = Self {
            ended: Some(now),
            ..Self::default()
        };
    }
}

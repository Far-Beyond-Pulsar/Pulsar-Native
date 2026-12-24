//! Ticking at a fixed rate in real time.

use std::time::{Duration, Instant};

use crate::net::InStep;

/// How far the simulation may fall behind the clock and still catch up. Past
/// it the time is lost: the world runs late rather than ever faster.
const MOST_BEHIND: Duration = Duration::from_millis(250);

/// What ticks cost since the last [`Pace::take_load`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Load {
    pub ticks: u32,
    pub total: Duration,
    pub worst: Duration,
    /// Ticks the server never made up for.
    pub lost: u32,
}

impl Load {
    pub fn average(&self) -> Duration {
        self.total / self.ticks.max(1)
    }
}

pub(super) struct Pace {
    step: Duration,
    /// When the next tick is due.
    due: Instant,
    /// Of a zone's server.
    in_step: Option<InStep>,
    load: Load,
    /// What ticks cost since the last [`Pace::take_share`].
    recent: Load,
}

impl Pace {
    pub fn new(step: Duration, now: Instant) -> Self {
        Self {
            step,
            due: now + step,
            in_step: None,
            load: Load::default(),
            recent: Load::default(),
        }
    }

    /// Tick when the servers of the other zones do.
    pub fn in_step(mut self) -> Self {
        self.in_step = InStep::new(self.step);
        self
    }

    /// A tick ran from `started` to `now`. How long to wait for the next one;
    /// `None` when it is due already.
    pub fn ticked(&mut self, started: Instant, now: Instant) -> Option<Duration> {
        let cost = now.saturating_duration_since(started);
        for load in [&mut self.load, &mut self.recent] {
            load.ticks += 1;
            load.total += cost;
            load.worst = load.worst.max(cost);
        }
        let behind = now.saturating_duration_since(self.due);
        let wait = self.due.checked_duration_since(now);
        if behind > MOST_BEHIND {
            let lost = (behind.as_nanos() / self.step.as_nanos().max(1)) as u32;
            self.load.lost = self.load.lost.saturating_add(lost);
            self.due = now;
        }
        self.due += self.step;
        if let Some(in_step) = &self.in_step {
            self.due = in_step.steer(self.due);
        }
        wait.filter(|wait| !wait.is_zero())
    }

    /// How much of its time the server needed since the last call; more than 1:
    /// it does not keep up.
    pub fn take_share(&mut self) -> f32 {
        let load = std::mem::take(&mut self.recent);
        load.average().as_secs_f32() / self.step.as_secs_f32()
    }

    pub fn take_load(&mut self) -> Load {
        std::mem::take(&mut self.load)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEP: Duration = Duration::from_millis(20);

    /// Runs ticks that cost `costs` and returns when each began, in
    /// milliseconds.
    fn starts(pace: &mut Pace, begin: Instant, costs: &[u64]) -> Vec<u128> {
        let mut now = begin;
        costs
            .iter()
            .map(|&cost| {
                let started = now;
                now += Duration::from_millis(cost);
                now += pace.ticked(started, now).unwrap_or_default();
                (started - begin).as_millis()
            })
            .collect()
    }

    #[test]
    fn a_late_tick_is_made_up_for() {
        let begin = Instant::now();
        let mut pace = Pace::new(STEP, begin);
        // The 50 ms tick delays the next two; the fifth is on time again.
        assert_eq!(
            starts(&mut pace, begin, &[5, 50, 5, 5, 5, 5]),
            [0, 20, 70, 75, 80, 100]
        );
        let load = pace.take_load();
        assert_eq!((load.ticks, load.lost), (6, 0));
        assert_eq!(load.worst, Duration::from_millis(50));
    }

    #[test]
    fn time_far_behind_is_lost() {
        let begin = Instant::now();
        let mut pace = Pace::new(STEP, begin);
        // One second in a tick: it does not run 50 ticks at once afterwards.
        assert_eq!(
            starts(&mut pace, begin, &[1000, 5, 5, 5]),
            [0, 1000, 1020, 1040]
        );
        assert_eq!(pace.take_load().lost, 49);
    }
}

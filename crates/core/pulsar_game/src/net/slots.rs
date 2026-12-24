//! When the servers of a world in zones send: at the same time by the clock on
//! the wall, so a gateway can put what they say together without waiting.
//!
//! Time is cut into **slots**, one for each send. A zone sends with the first
//! tick in a slot. [`InStep`] moves the ticks so that they begin at the same
//! moment on all servers, and not at the edge of a slot, where one would be in
//! it and the next one not.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::NetSettings;

/// Which slot of `interval_us` it is.
pub(super) fn slot_now(interval_us: u64) -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.unwrap_or_default().as_micros() as u64 / interval_us
}

/// Keeps the ticks of a zone's server in step with the others'.
#[derive(Clone, Copy, Debug)]
pub struct InStep {
    slot: Duration,
    step: Duration,
}

impl InStep {
    /// For ticks of `step`. `None`: they do not fit the sends of the project
    /// settings a whole number of times, and stay as they are.
    pub fn new(step: Duration) -> Option<Self> {
        let slot = Duration::from_micros(NetSettings::load().send_interval_us);
        Self::of(slot, step)
    }

    fn of(slot: Duration, step: Duration) -> Option<Self> {
        let ticks = slot.as_secs_f64() / step.as_secs_f64();
        // The settings are whole numbers a second, the times are rounded.
        let fits = ticks > 0.5 && (ticks - ticks.round()).abs() < 0.01;
        fits.then_some(Self { slot, step })
    }

    /// When the tick that is `due` should begin instead: a little nearer to
    /// where it belongs, so the game does not notice.
    pub fn steer(&self, due: Instant) -> Instant {
        let now = (Instant::now(), SystemTime::now());
        let since = now.1.duration_since(UNIX_EPOCH).unwrap_or_default();
        let ahead = due.saturating_duration_since(now.0);
        self.steer_at(due, since + ahead)
    }

    /// `at`: when `due` is on the wall, since a moment all agree on.
    fn steer_at(&self, due: Instant, at: Duration) -> Instant {
        let step = self.step.as_secs_f64();
        let in_slot = (at.as_nanos() % self.slot.as_nanos()) as f64 / 1e9;
        // Ticks belong a quarter of a step into the slot, and every step on.
        let late = (in_slot - step / 4.0 + step / 2.0).rem_euclid(step) - step / 2.0;
        let most = step / 50.0;
        let by = Duration::from_secs_f64(late.abs().min(most));
        match late > 0.0 {
            true => due.checked_sub(by).unwrap_or(due),
            false => due + by,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLOT: Duration = Duration::from_micros(33_333);

    fn per_second(rate: f64) -> Duration {
        Duration::from_secs_f64(1.0 / rate)
    }

    #[test]
    fn servers_that_began_at_different_times_come_in_step() {
        for (rate, ticks) in [(30.0, 1), (60.0, 2), (120.0, 4)] {
            let step = per_second(rate);
            let clock = InStep::of(SLOT, step).unwrap();
            for began in [0, 7, 12, 21, 30] {
                let begin = Instant::now();
                let epoch = Duration::from_secs(1_800_000_000) + Duration::from_millis(began);
                let mut due = begin;
                let mut sends = Vec::new();
                for tick in 0..400 {
                    let next = clock.steer_at(due, epoch + (due - begin));
                    let moved = next.max(due) - next.min(due);
                    assert!(moved <= step / 49, "the game would notice");
                    due = next + step;
                    if tick >= 100 {
                        let at = epoch + (next - begin);
                        sends.push(at.as_nanos() / SLOT.as_nanos());
                        let into = at.as_nanos() % SLOT.as_nanos() % step.as_nanos();
                        let quarter = step.as_nanos() / 4;
                        let off = into.abs_diff(quarter);
                        assert!(off < step.as_nanos() / 20, "{rate}, {began}: {off} ns off");
                    }
                }
                // The same number of ticks in every slot, none left out.
                for ticks_of_slot in sends.chunk_by(|a, b| a == b).skip(1) {
                    assert!(ticks_of_slot.len() <= ticks);
                }
                sends.dedup();
                assert!(sends.windows(2).all(|two| two[1] == two[0] + 1));
            }
        }
    }

    #[test]
    fn a_rate_that_does_not_fit_is_left_alone() {
        assert!(InStep::of(SLOT, per_second(50.0)).is_none());
        assert!(InStep::of(SLOT, per_second(20.0)).is_none());
        assert!(InStep::of(SLOT, per_second(30.0)).is_some());
    }
}

//! When a host-driven game's fixed steps are due.
//!
//! The editor calls an embedded game once per frame it paints, and from a
//! timer while it paints none, so the calls come at any rate: the display's,
//! a few a second, irregularly. One step per call would make game time run at
//! the rate of the calls. The pacer says how many steps the wall clock owes
//! instead, as [`TickLoop::run_blocking`](crate::tick::TickLoop::run_blocking)
//! does for a loop with a thread of its own.
//!
//! A standalone game's frame cap paces its windows' frames with the same
//! deadlines ([`StepPacer::frame_drawn`]). The same window tells its renderer
//! how long a frame should take ([`frame_budget`]).

use crate::clock::Instant;
use std::time::Duration;

/// The most wall time one call makes up for. A longer gap (the machine slept,
/// the host's thread was blocked) is not game time beyond this.
const MAX_CATCH_UP: Duration = Duration::from_millis(250);

/// Step `k` is due at `first + k * step`.
#[derive(Debug, Default)]
pub(crate) struct StepPacer {
    /// When the next step is due; `None`: at the next call.
    due: Option<Instant>,
}

impl StepPacer {
    /// Whether a step is due at `now`; if so it is counted as run. Call it
    /// with the same `now` until it says no.
    ///
    /// A step counts as due a quarter step early: calls at the step's own rate
    /// (a 60 Hz display) jitter around the due times, and would otherwise
    /// alternate between no step and two.
    pub(crate) fn step_due(&mut self, step: Duration, now: Instant) -> bool {
        let mut due = self.due.unwrap_or(now);
        if now + step / 4 < due {
            return false;
        }
        if now.saturating_duration_since(due) > MAX_CATCH_UP {
            due = now - MAX_CATCH_UP;
        }
        self.due = Some(due + step);
        true
    }

    /// A frame of a window capped to one every `interval` is being drawn at
    /// `now`: when the next one is due.
    ///
    /// Deadlines are `interval` apart, so a late wake-up does not lower the
    /// rate. Frames are never repaid: a frame a whole interval late (or more
    /// than a quarter early, as a redraw the system asked for is) starts the
    /// count again from itself.
    pub(crate) fn frame_drawn(&mut self, interval: Duration, now: Instant) -> Instant {
        let due = match self.due {
            Some(due) if now + interval / 4 >= due && now < due + interval => due,
            _ => now,
        };
        let next = due + interval;
        self.due = Some(next);
        next
    }

    /// Forget what is owed: the next call runs one step and counts from there.
    pub(crate) fn restart(&mut self) {
        self.due = None;
    }
}

/// How often a window's display refresh interval is read again: the window may
/// have moved to another display, or the display changed its mode.
const REFRESH_READ_EVERY: Duration = Duration::from_secs(1);

/// The refresh interval of the display a window is on, read now and then
/// rather than each frame (asking the system is not free on every platform).
#[derive(Debug, Default)]
pub(crate) struct DisplayRefresh {
    /// When it was last read, and what the display said.
    read: Option<(Instant, Option<Duration>)>,
}

impl DisplayRefresh {
    /// The interval at `now`; `millihertz` asks the display, and answers `None`
    /// where the system does not say.
    pub(crate) fn interval(
        &mut self,
        now: Instant,
        millihertz: impl FnOnce() -> Option<u32>,
    ) -> Option<Duration> {
        match self.read {
            Some((at, interval)) if now.saturating_duration_since(at) < REFRESH_READ_EVERY => {
                interval
            }
            _ => {
                let interval = millihertz()
                    .filter(|millihertz| *millihertz > 0)
                    .map(|millihertz| Duration::from_secs(1000) / millihertz);
                self.read = Some((now, interval));
                interval
            }
        }
    }
}

/// How long a frame of a standalone game's window should take, which is what
/// dynamic resolution and streamed work are sized against
/// (`helio::Renderer::set_frame_budget`).
///
/// It is the frame cap's interval, else the display's refresh interval. With
/// `vsync` a window draws no faster than the display, so a cap above the
/// refresh rate does not shorten the budget.
pub(crate) fn frame_budget(
    cap: Option<Duration>,
    refresh: Option<Duration>,
    vsync: bool,
) -> Option<Duration> {
    match (cap, refresh) {
        (Some(cap), Some(refresh)) if vsync => Some(cap.max(refresh)),
        (Some(cap), _) => Some(cap),
        (None, refresh) => refresh,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEP: Duration = Duration::from_micros(16_667);

    fn steps_at(pacer: &mut StepPacer, now: Instant) -> u32 {
        let mut steps = 0;
        while pacer.step_due(STEP, now) {
            steps += 1;
        }
        steps
    }

    /// Ten seconds of calls `hz` times a second.
    fn steps_in_ten_seconds(hz: u32) -> u32 {
        let start = Instant::now();
        let mut pacer = StepPacer::default();
        (0..hz * 10)
            .map(|call| steps_at(&mut pacer, start + Duration::from_secs(1) * call / hz))
            .sum()
    }

    #[test]
    fn game_time_does_not_depend_on_how_often_the_host_calls() {
        for hz in [8, 20, 60, 144] {
            let steps = steps_in_ten_seconds(hz);
            assert!((590..=602).contains(&steps), "{hz} Hz ran {steps} steps");
        }
    }

    #[test]
    fn jittered_calls_at_the_step_rate_run_one_step_each() {
        let start = Instant::now();
        let mut pacer = StepPacer::default();
        assert_eq!(steps_at(&mut pacer, start), 1);
        for call in 1..100u32 {
            let at = start + STEP * call;
            let at = if call % 2 == 0 {
                at + Duration::from_millis(2)
            } else {
                at - Duration::from_millis(2)
            };
            assert_eq!(steps_at(&mut pacer, at), 1, "call {call}");
        }
    }

    #[test]
    fn a_long_gap_is_bounded() {
        let start = Instant::now();
        let mut pacer = StepPacer::default();
        steps_at(&mut pacer, start);
        let back = start + Duration::from_secs(36);
        let steps = steps_at(&mut pacer, back);
        assert!((14..=17).contains(&steps), "{steps} steps after the gap");
        assert_eq!(steps_at(&mut pacer, back + STEP), 1, "and then as before");
    }

    /// Frames drawn when due, each `late` after its deadline, for ten seconds.
    fn capped_frames_in_ten_seconds(late: Duration) -> u32 {
        let start = Instant::now();
        let mut pacer = StepPacer::default();
        let (mut now, mut frames) = (start, 0);
        while now < start + Duration::from_secs(10) {
            now = pacer.frame_drawn(STEP, now) + late;
            frames += 1;
        }
        frames
    }

    #[test]
    fn a_capped_window_keeps_its_rate_when_it_wakes_late() {
        for late in [0, 1, 3] {
            let frames = capped_frames_in_ten_seconds(Duration::from_millis(late));
            assert!((598..=601).contains(&frames), "{late} ms late: {frames}");
        }
    }

    #[test]
    fn a_slow_or_early_frame_is_not_repaid() {
        let start = Instant::now();
        let mut pacer = StepPacer::default();
        pacer.frame_drawn(STEP, start);
        let slow = start + Duration::from_millis(200);
        assert_eq!(pacer.frame_drawn(STEP, slow), slow + STEP);
        // A redraw the system asked for, right after one that was drawn.
        let early = slow + Duration::from_millis(1);
        assert_eq!(pacer.frame_drawn(STEP, early), early + STEP);
    }

    fn hz(rate: u32) -> Option<Duration> {
        Some(Duration::from_secs(1) / rate)
    }

    #[test]
    fn a_frame_budget_is_the_cap_else_the_display() {
        assert_eq!(frame_budget(None, hz(144), true), hz(144));
        assert_eq!(frame_budget(None, hz(144), false), hz(144));
        assert_eq!(frame_budget(hz(30), hz(60), true), hz(30));
        assert_eq!(frame_budget(hz(120), hz(60), false), hz(120));
        assert_eq!(frame_budget(hz(30), None, true), hz(30));
        assert_eq!(frame_budget(None, None, true), None);
    }

    #[test]
    fn vsync_keeps_the_budget_at_the_display_under_a_higher_cap() {
        assert_eq!(frame_budget(hz(500), hz(60), true), hz(60));
    }

    #[test]
    fn the_display_is_asked_again_only_after_a_while() {
        let start = Instant::now();
        let mut refresh = DisplayRefresh::default();
        assert_eq!(refresh.interval(start, || Some(60_000)), hz(60));
        let soon = start + REFRESH_READ_EVERY / 2;
        assert_eq!(refresh.interval(soon, || panic!("read again")), hz(60));
        let later = start + REFRESH_READ_EVERY;
        assert_eq!(refresh.interval(later, || Some(144_000)), hz(144));
    }

    #[test]
    fn a_display_that_does_not_say_gives_no_interval() {
        let mut refresh = DisplayRefresh::default();
        assert_eq!(refresh.interval(Instant::now(), || Some(0)), None);
    }

    #[test]
    fn a_restart_owes_nothing() {
        let start = Instant::now();
        let mut pacer = StepPacer::default();
        steps_at(&mut pacer, start);
        pacer.restart();
        assert_eq!(steps_at(&mut pacer, start + Duration::from_millis(200)), 1);
    }
}

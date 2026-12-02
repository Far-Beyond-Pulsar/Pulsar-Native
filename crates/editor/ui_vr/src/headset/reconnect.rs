//! Coming back after VR dropped out: when to enter again, and how often.
//!
//! A lost GPU takes the session with it. The window makes a new one through
//! OpenXR, and the level's viewport is built again on it; only then can the
//! headset be entered. What made VR drop out may do so again, so it is not
//! tried for ever.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine_backend::services::gpu_renderer::GpuRenderer;
use glam::DVec3;
use pulsar_vr::Pose;

/// How long everything has to stay ready before entering: pipelines are still
/// being built just after the viewport is back.
const SETTLE: Duration = Duration::from_secs(4);
/// How long the editor waits to be ready before giving up.
const PATIENCE: Duration = Duration::from_secs(45);
/// Times in a row VR is entered again.
const MOST: u32 = 3;
/// A session this long was not part of a loop of failures.
const HEALTHY: Duration = Duration::from_secs(120);

/// How often VR has been entered again without a healthy session between.
#[derive(Default)]
pub(crate) struct Retries {
    used: u32,
    entered: Option<Instant>,
}

impl Retries {
    pub fn entered(&mut self, now: Instant) {
        self.entered = Some(now);
    }

    /// The session dropped out at `now`: whether to enter again.
    pub fn allow(&mut self, now: Instant) -> bool {
        if self
            .entered
            .is_some_and(|at| now.saturating_duration_since(at) >= HEALTHY)
        {
            self.used = 0;
        }
        let allowed = self.used < MOST;
        if allowed {
            self.used += 1;
        }
        allowed
    }
}

/// What to do about coming back, this frame.
#[derive(Debug, PartialEq)]
pub(crate) enum Wait {
    Longer,
    /// Enter now, at the eye and heading the user had.
    Enter {
        eye: DVec3,
        yaw: f64,
    },
    GiveUp,
}

/// A wait to come back to `gpu`'s level.
pub(crate) struct Reconnect {
    pub gpu: Arc<Mutex<GpuRenderer>>,
    waiting: Waiting,
}

impl Reconnect {
    pub fn new(gpu: Arc<Mutex<GpuRenderer>>, head: Pose, now: Instant) -> Self {
        Self {
            gpu,
            waiting: Waiting::new(head, now),
        }
    }

    /// `ready`: `None` when it could not be told this time.
    pub fn poll(&mut self, ready: Option<bool>, now: Instant) -> Wait {
        self.waiting.poll(ready, now)
    }
}

struct Waiting {
    head: Pose,
    since: Instant,
    ready_since: Option<Instant>,
}

impl Waiting {
    fn new(head: Pose, now: Instant) -> Self {
        Self {
            head,
            since: now,
            ready_since: None,
        }
    }

    fn poll(&mut self, ready: Option<bool>, now: Instant) -> Wait {
        match ready {
            Some(true) => {
                let since = *self.ready_since.get_or_insert(now);
                if now.saturating_duration_since(since) >= SETTLE {
                    let forward = self.head.forward();
                    return Wait::Enter {
                        eye: self.head.position,
                        yaw: forward.x.atan2(-forward.z),
                    };
                }
            }
            Some(false) => self.ready_since = None,
            // A drawing viewport is often too busy to ask. Counting that as
            // not ready would start the wait over every few frames.
            None => {}
        }
        if now.saturating_duration_since(self.since) >= PATIENCE {
            Wait::GiveUp
        } else {
            Wait::Longer
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_vr::desktop::head;

    fn after(start: Instant, seconds: u64) -> Instant {
        start + Duration::from_secs(seconds)
    }

    #[test]
    fn it_enters_where_the_user_was_once_ready_has_held() {
        let start = Instant::now();
        let at = DVec3::new(3.0, 1.7, -2.0);
        let mut waiting = Waiting::new(head(at, 1.1, -0.4), start);
        assert_eq!(waiting.poll(Some(false), after(start, 1)), Wait::Longer);
        assert_eq!(waiting.poll(Some(true), after(start, 2)), Wait::Longer);
        // Not ready again for a moment: the wait for it to hold starts over.
        assert_eq!(waiting.poll(Some(false), after(start, 5)), Wait::Longer);
        assert_eq!(waiting.poll(Some(true), after(start, 6)), Wait::Longer);
        // Too busy to ask is not "not ready": the wait goes on.
        assert_eq!(waiting.poll(None, after(start, 8)), Wait::Longer);
        let Wait::Enter { eye, yaw } = waiting.poll(Some(true), after(start, 10)) else {
            panic!("did not enter");
        };
        assert_eq!(eye, at);
        assert!((yaw - 1.1).abs() < 1e-9);
    }

    #[test]
    fn it_gives_up_on_an_editor_that_never_recovers() {
        let start = Instant::now();
        let mut waiting = Waiting::new(Pose::default(), start);
        assert_eq!(waiting.poll(Some(false), after(start, 44)), Wait::Longer);
        assert_eq!(waiting.poll(None, after(start, 45)), Wait::GiveUp);
    }

    #[test]
    fn repeated_drop_outs_stop_and_a_long_session_starts_the_count_over() {
        let start = Instant::now();
        let mut retries = Retries::default();
        retries.entered(start);
        for second in 1..=u64::from(MOST) {
            assert!(retries.allow(after(start, second)));
            retries.entered(after(start, second));
        }
        assert!(!retries.allow(after(start, 10)));
        retries.entered(after(start, 20));
        assert!(retries.allow(after(start, 20) + HEALTHY));
    }
}

//! When to ask what is under the pointer.
//!
//! The question is a ray against the scene's triangles on the CPU, asked of a
//! renderer that cannot draw while it answers. It is asked only when the
//! answer can have changed, and never so often that answering takes more than
//! a small share of the renderer's time, however heavy the level.

use std::time::{Duration, Instant};

use glam::{DVec2, DVec3};

/// The soonest one question follows another.
const SOONEST: Duration = Duration::from_millis(33);
/// With nothing moved, how often it is asked again: the scene can change by
/// itself.
const IDLE: Duration = Duration::from_millis(500);
/// The renderer's time is the answers' for at most one part in this.
const SHARE: u32 = 20;
/// An answer slower than this is worth a line in the log.
const SLOW: Duration = Duration::from_millis(4);
const SLOW_LOG_EVERY: Duration = Duration::from_secs(5);

/// What the answer depends on, besides the scene.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Question {
    pub mouse: DVec2,
    pub eye: DVec3,
    pub yaw: f32,
    pub pitch: f32,
}

pub(crate) struct Hover<Q> {
    asked: Option<(Q, Instant, Duration)>,
    answer: Option<[f64; 3]>,
    logged: Option<Instant>,
}

impl<Q> Default for Hover<Q> {
    fn default() -> Self {
        Self {
            asked: None,
            answer: None,
            logged: None,
        }
    }
}

impl<Q: Copy + PartialEq> Hover<Q> {
    /// The latest answer, without asking.
    pub(crate) fn latest(&self) -> Option<[f64; 3]> {
        self.answer
    }

    /// Whether `question` is worth asking at `now`.
    fn is_due(&self, question: &Q, now: Instant) -> bool {
        let Some((last, at, cost)) = &self.asked else {
            return true;
        };
        let waited = now.saturating_duration_since(*at);
        let rest = SOONEST.max(*cost * SHARE);
        waited >= rest && (last != question || waited >= IDLE.max(rest))
    }

    /// The point under the pointer, asking `ask` when the answer is due.
    pub(crate) fn under(
        &mut self,
        question: Option<Q>,
        ask: impl FnOnce(Q) -> Option<[f64; 3]>,
    ) -> Option<[f64; 3]> {
        let Some(question) = question else {
            self.asked = None;
            self.answer = None;
            return None;
        };
        let now = Instant::now();
        if self.is_due(&question, now) {
            self.answer = ask(question);
            let cost = now.elapsed();
            self.asked = Some((question, now, cost));
            if cost >= SLOW
                && self
                    .logged
                    .is_none_or(|at| now.saturating_duration_since(at) >= SLOW_LOG_EVERY)
            {
                self.logged = Some(now);
                tracing::warn!(
                    "VR preview: finding what is under the pointer took {:.1} ms; asking at \
                     most every {:.0} ms",
                    cost.as_secs_f64() * 1000.0,
                    SOONEST.max(cost * SHARE).as_secs_f64() * 1000.0
                );
            }
        }
        self.answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(x: f64) -> Question {
        Question {
            mouse: DVec2::new(x, 0.5),
            eye: DVec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
        }
    }

    fn asked(cost: Duration, at: Instant) -> Hover<Question> {
        Hover {
            asked: Some((question(0.5), at, cost)),
            ..Default::default()
        }
    }

    #[test]
    fn it_asks_again_when_something_moved_but_not_every_frame() {
        let start = Instant::now();
        let hover = asked(Duration::from_micros(100), start);
        let after = |ms| start + Duration::from_millis(ms);
        assert!(!hover.is_due(&question(0.6), after(4)));
        assert!(hover.is_due(&question(0.6), after(40)));
        assert!(!hover.is_due(&question(0.5), after(40)));
        assert!(hover.is_due(&question(0.5), after(600)));
    }

    #[test]
    fn a_slow_answer_is_asked_for_rarely() {
        let start = Instant::now();
        // 25 ms an answer: no more than one every 500 ms, moving or not.
        let hover = asked(Duration::from_millis(25), start);
        assert!(!hover.is_due(&question(0.6), start + Duration::from_millis(400)));
        assert!(hover.is_due(&question(0.6), start + Duration::from_millis(500)));
        let heavy = asked(Duration::from_millis(200), start);
        assert!(!heavy.is_due(&question(0.6), start + Duration::from_secs(3)));
        assert!(heavy.is_due(&question(0.6), start + Duration::from_secs(4)));
    }

    #[test]
    fn off_the_viewport_there_is_nothing_under_the_pointer() {
        let mut hover = Hover::default();
        let point = Some([1.0, 2.0, 3.0]);
        assert_eq!(hover.under(Some(question(0.5)), |_| point), point);
        assert_eq!(hover.under(None, |_| point), None);
    }
}

//! How the connection to each participant is doing: the host asks each one
//! about once a second, and times the answer. Those questions go the way
//! edits go, so the time is what an edit takes there and back, waiting in a
//! full queue included.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::protocol::Person;

/// How often the host asks.
pub(crate) const ASK_EVERY: Duration = Duration::from_secs(1);
/// Silent for this long, the other end is not responding.
pub(crate) const SILENT: Duration = Duration::from_secs(5);
/// A change of the lag smaller than this, and than a quarter of it, is not
/// worth telling everyone.
const WORTH_TELLING_MS: u32 = 20;

struct Heard {
    at: Instant,
    lag_ms: Option<u32>,
}

/// The host's record of every participant.
pub(crate) struct Health {
    of: HashMap<u32, Heard>,
    started: Instant,
    asked: Instant,
}

impl Health {
    pub fn new(now: Instant) -> Self {
        Self {
            of: HashMap::new(),
            started: now,
            asked: now,
        }
    }

    pub fn joined(&mut self, id: u32, now: Instant) {
        let heard = Heard {
            at: now,
            lag_ms: None,
        };
        self.of.insert(id, heard);
    }

    pub fn left(&mut self, id: u32) {
        self.of.remove(&id);
    }

    /// What to put in a question, when it is time for one.
    pub fn ask(&mut self, now: Instant) -> Option<u64> {
        if now.duration_since(self.asked) < ASK_EVERY {
            return None;
        }
        self.asked = now;
        Some(self.stamp(now))
    }

    /// Participant `id` answered the question that carried `stamp`.
    pub fn answered(&mut self, id: u32, stamp: u64, now: Instant) {
        let lag = self.stamp(now).saturating_sub(stamp) / 1000;
        if let Some(heard) = self.of.get_mut(&id) {
            heard.at = now;
            heard.lag_ms = Some(u32::try_from(lag).unwrap_or(u32::MAX));
        }
    }

    fn stamp(&self, now: Instant) -> u64 {
        u64::try_from(now.duration_since(self.started).as_micros()).unwrap_or(u64::MAX)
    }

    /// Bring `people` up to date. `true` when it changed enough to tell.
    pub fn update(&self, people: &mut [Person], now: Instant) -> bool {
        let mut changed = false;
        for person in people {
            let Some(heard) = self.of.get(&person.id) else {
                continue;
            };
            let stalled = now.duration_since(heard.at) >= SILENT;
            let lag = match (person.lag_ms, heard.lag_ms) {
                (Some(told), Some(new)) if told.abs_diff(new) < WORTH_TELLING_MS.max(told / 4) => {
                    Some(told)
                }
                (_, new) => new,
            };
            changed |= person.stalled != stalled || person.lag_ms != lag;
            person.stalled = stalled;
            person.lag_ms = lag;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Connection;

    fn person(id: u32) -> Person {
        Person {
            id,
            name: "p".into(),
            color: 0,
            connected: true,
            view_only: false,
            lag_ms: None,
            stalled: false,
        }
    }

    #[test]
    fn lag_is_timed_and_silence_is_noticed() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut health = Health::new(start);
        let mut people = [person(0), person(1)];
        health.joined(1, start);
        assert!(!health.update(&mut people, at(10)));
        assert_eq!(people[1].connection(), Connection::Unmeasured);

        assert_eq!(health.ask(at(500)), None, "not yet");
        let stamp = health.ask(at(1000)).expect("a second on");
        health.answered(1, stamp, at(1040));
        assert!(health.update(&mut people, at(1040)));
        assert_eq!(people[1].lag_ms, Some(40));
        assert_eq!(people[1].connection(), Connection::Good);
        assert_eq!(people[0].lag_ms, None, "the host is not measured");

        // A little more is not worth telling, much more is.
        let stamp = health.ask(at(2000)).expect("asked");
        health.answered(1, stamp, at(2050));
        assert!(!health.update(&mut people, at(2050)));
        let stamp = health.ask(at(3000)).expect("asked");
        health.answered(1, stamp, at(3600));
        assert!(health.update(&mut people, at(3600)));
        assert_eq!(people[1].connection(), Connection::Slow);

        assert!(!health.update(&mut people, at(3600 + 4000)));
        assert!(health.update(&mut people, at(3600 + 5000)));
        assert_eq!(people[1].connection(), Connection::NotResponding);
        health.answered(1, stamp, at(9000));
        assert!(health.update(&mut people, at(9000)));
        assert!(!people[1].stalled);
    }
}

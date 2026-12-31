//! Parcels that came from other zones and wait until this server's logs are as
//! those of the servers it met (`crate::logs::rules`). They do not count as
//! arrived, so who sent them has them still and sends them again when the two
//! meet anew.

use std::collections::BTreeMap;

use crate::logs::rules::CATCH_UP_US;
use crate::zones::moves::Word;
use crate::zones::Zone;

#[derive(Default)]
pub(super) struct Arrivals {
    waiting: Vec<(Zone, Word)>,
    /// How long those of each zone were made to wait, in microseconds, since any
    /// of them were taken. It goes on when they are sent again, so a connection
    /// that comes and goes does not hold them for ever.
    waited: BTreeMap<Zone, u64>,
    /// When this was looked at last.
    at: u64,
}

impl Arrivals {
    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    pub fn came(&mut self, zone: Zone, parcel: Word) {
        self.waiting.push((zone, parcel));
    }

    /// The server of `zone` is met anew or lost: it sends them again.
    pub fn forget(&mut self, zone: Zone) {
        self.waiting.retain(|(from, _)| *from != zone);
    }

    /// Those that wait no longer, in the order they came. Call it every tick.
    pub fn take(&mut self, now: u64, is_behind: impl FnOnce() -> bool) -> Vec<(Zone, Word)> {
        let passed = now - std::mem::replace(&mut self.at, now);
        if self.waiting.is_empty() {
            return Vec::new();
        }
        if is_behind() {
            let mut zones: Vec<Zone> = self.waiting.iter().map(|(zone, _)| *zone).collect();
            zones.sort_unstable();
            zones.dedup();
            for zone in zones {
                *self.waited.entry(zone).or_default() += passed;
            }
        } else {
            self.waited.clear();
            return std::mem::take(&mut self.waiting);
        }
        let waited = &self.waited;
        let is_over = |zone: &Zone| waited.get(zone).is_some_and(|it| *it >= CATCH_UP_US);
        let (over, waiting) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition(|(zone, _)| is_over(zone));
        self.waiting = waiting;
        self.waited.retain(|_, waited| *waited < CATCH_UP_US);
        over
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EAST: Zone = Zone(1);
    const WEST: Zone = Zone(2);

    fn parcel(number: u64) -> Word {
        let bytes = [].into();
        Word::Parcel { number, bytes }
    }

    #[test]
    fn parcels_wait_until_the_logs_have_caught_up() {
        let mut arrivals = Arrivals::default();
        let all = [(EAST, parcel(1)), (WEST, parcel(1)), (EAST, parcel(2))];
        for (zone, parcel) in all.clone() {
            arrivals.came(zone, parcel);
        }
        assert!(arrivals.take(9, || true).is_empty());
        assert_eq!(arrivals.take(10, || false), all);
        assert!(arrivals.is_empty());
    }

    /// Its server is met again and again, and each time there is something this
    /// one lacks.
    #[test]
    fn a_connection_that_comes_and_goes_does_not_hold_a_parcel_for_ever() {
        let mut arrivals = Arrivals::default();
        let second = 1_000_000;
        // Nothing waits: that time does not count.
        let mut now = 100 * second;
        assert!(arrivals.take(now, || true).is_empty());
        let mut taken = Vec::new();
        for _ in 0..20 {
            arrivals.came(EAST, parcel(1));
            now += second;
            taken = arrivals.take(now, || true);
            if !taken.is_empty() {
                break;
            }
            arrivals.forget(EAST);
            // It is gone for long.
            now += 60 * second;
            assert!(arrivals.take(now, || false).is_empty());
        }
        assert_eq!(taken, [(EAST, parcel(1))]);
        assert_eq!(now, (100 + 4 * 61 + 1) * second);
        // Those of others wait their own time, and so does what comes next.
        arrivals.came(EAST, parcel(2));
        arrivals.came(WEST, parcel(1));
        assert!(arrivals.take(now + second, || true).is_empty());
    }
}

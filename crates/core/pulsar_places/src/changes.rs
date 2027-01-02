//! The last changes of something, for readers that each keep a cursor.

use std::collections::VecDeque;

use crate::Region;

/// What a [`ChangeLog`] keeps: something that changed.
pub trait Everything: Copy {
    /// All of it.
    const EVERYTHING: Self;
}

impl Everything for Region {
    const EVERYTHING: Self = Self::EVERYWHERE;
}

/// The last changes of something that a reader follows with a cursor: what a
/// `pulsar_solids` source answers its changes with.
#[derive(Debug)]
pub struct ChangeLog<T = Region> {
    /// How many changes there have been.
    count: u64,
    recent: VecDeque<T>,
}

impl<T> Default for ChangeLog<T> {
    fn default() -> Self {
        Self {
            count: 0,
            recent: VecDeque::new(),
        }
    }
}

impl<T: Everything> ChangeLog<T> {
    /// Changes kept. A reader that falls further behind reads everything
    /// again.
    pub const KEPT: usize = 1024;

    pub fn push(&mut self, change: T) {
        if self.recent.len() == Self::KEPT {
            self.recent.pop_front();
        }
        self.recent.push_back(change);
        self.count += 1;
    }

    /// What a source answers its changes with. Cursors are one past the change count, so 0
    /// means never read.
    pub fn since(&self, cursor: u64, out: &mut Vec<T>) -> u64 {
        let missed = cursor
            .checked_sub(1)
            .and_then(|seen| self.count.checked_sub(seen));
        match missed {
            Some(missed) if missed <= self.recent.len() as u64 => {
                out.extend(self.recent.iter().skip(self.recent.len() - missed as usize));
            }
            _ => out.push(T::EVERYTHING),
        }
        self.count + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::DVec3;

    #[test]
    fn a_reader_gets_each_change_once() {
        let region = |x: f64| Region::around(DVec3::new(x, 0.0, 0.0), DVec3::ONE);
        let mut log = ChangeLog::<Region>::default();
        let mut out = Vec::new();
        let cursor = log.since(0, &mut out);
        assert_eq!(std::mem::take(&mut out), [Region::EVERYWHERE]);
        log.push(region(1.0));
        log.push(region(2.0));
        let cursor = log.since(cursor, &mut out);
        assert_eq!(std::mem::take(&mut out), [region(1.0), region(2.0)]);
        assert_eq!(log.since(cursor, &mut out), cursor);
        assert!(out.is_empty());
        // Too far behind: everything.
        for x in 0..=ChangeLog::<Region>::KEPT {
            log.push(region(x as f64));
        }
        log.since(cursor, &mut out);
        assert_eq!(out, [Region::EVERYWHERE]);
    }
}

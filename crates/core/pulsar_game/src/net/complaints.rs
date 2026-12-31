//! How often the log says what is wrong with what a player sends: whoever sends
//! too much must not fill it.

use std::collections::BTreeMap;

/// How long nothing more is said of one player.
const QUIET_US: u64 = 10_000_000;

/// See the module doc.
#[derive(Default)]
pub(super) struct Complaints(BTreeMap<u32, Complaint>);

struct Complaint {
    said_us: u64,
    unsaid: u64,
}

impl Complaints {
    /// Something is wrong with what `player` sent. Returns whether to say so, and
    /// then how often it was since the last time, this one included.
    pub fn about(&mut self, player: u32, now: u64) -> Option<u64> {
        let Some(complaint) = self.0.get_mut(&player) else {
            let (said_us, unsaid) = (now, 0);
            self.0.insert(player, Complaint { said_us, unsaid });
            return Some(1);
        };
        complaint.unsaid += 1;
        if now < complaint.said_us + QUIET_US {
            return None;
        }
        complaint.said_us = now;
        Some(std::mem::take(&mut complaint.unsaid))
    }

    pub fn forget(&mut self, player: u32) {
        self.0.remove(&player);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flood_is_said_once_and_then_counted() {
        let mut complaints = Complaints::default();
        let said: Vec<u64> = (0..2_000)
            .filter_map(|n| complaints.about(7, n * 10_000))
            .collect();
        assert_eq!(said, [1, 1_000], "20 seconds of a hundred each");
        assert_eq!(complaints.about(8, 0), Some(1), "another player");
        complaints.forget(7);
        assert_eq!(complaints.about(7, 0), Some(1));
    }
}

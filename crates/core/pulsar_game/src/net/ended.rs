//! The objects of the level that ended, for those who come late.

use std::collections::BTreeSet;

/// Most that are remembered. The names of so many still fit what may wait for one
/// player ([`pulsar_net::reliable::MAX_QUEUED`]), beside all else they are told when
/// they join.
const MOST: usize = 65_536;

/// See the module doc.
#[derive(Default)]
pub(super) struct Ended {
    objects: BTreeSet<String>,
    said: bool,
}

impl Ended {
    pub fn insert(&mut self, stable_id: String) {
        self.insert_within(stable_id, MOST);
    }

    fn insert_within(&mut self, stable_id: String, most: usize) {
        if self.objects.len() < most || self.objects.contains(&stable_id) {
            self.objects.insert(stable_id);
        } else if !std::mem::replace(&mut self.said, true) {
            tracing::error!(
                most,
                "So many of the level's objects were destroyed that players who join from now on see those that are destroyed next"
            );
        }
    }

    /// Those of `back` are there again. Returns the ones that had ended.
    pub fn take_back(&mut self, mut back: Vec<String>) -> Vec<String> {
        back.retain(|id| self.objects.remove(id));
        back
    }

    pub fn iter(&self) -> impl Iterator<Item = &String> {
        self.objects.iter()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_ended_is_remembered_once_and_forgotten_when_it_is_back() {
        let mut ended = Ended::default();
        for id in ["door", "lamp", "door"] {
            ended.insert(id.into());
        }
        assert!(ended.iter().eq(["door", "lamp"]));
        let back = ended.take_back(vec!["lamp".into(), "wall".into()]);
        assert_eq!(back, ["lamp"]);
        assert!(ended.iter().eq(["door"]));
    }

    #[test]
    fn past_the_limit_the_first_ones_stay_and_it_is_said() {
        let mut ended = Ended::default();
        for id in ["a", "b", "c", "a"] {
            ended.insert_within(id.into(), 2);
        }
        assert!(ended.iter().eq(["a", "b"]));
        assert!(ended.said);
        // There is room again.
        ended.take_back(vec!["a".into()]);
        ended.insert_within("c".into(), 2);
        assert!(ended.iter().eq(["b", "c"]));
    }
}

//! Version vectors: whether one version of a file was made knowing another,
//! without any central order.

use std::collections::BTreeMap;

use crate::sync_plan::Hash;

/// Names one copy of the project for good.
pub type ReplicaId = u64;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VersionVector(pub BTreeMap<ReplicaId, u64>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Equal,
    Before,
    After,
    Concurrent,
}

impl VersionVector {
    pub fn compare(&self, other: &Self) -> Order {
        let above = |a: &Self, b: &Self| {
            a.0.iter()
                .any(|(id, n)| *n > b.0.get(id).copied().unwrap_or(0))
        };
        match (above(self, other), above(other, self)) {
            (false, false) => Order::Equal,
            (false, true) => Order::Before,
            (true, false) => Order::After,
            (true, true) => Order::Concurrent,
        }
    }

    /// Know everything `other` knows.
    pub fn join(&mut self, other: &Self) {
        for (id, n) in &other.0 {
            let mine = self.0.entry(*id).or_default();
            *mine = (*mine).max(*n);
        }
    }

    /// A new change by `replica`. The counter follows the clock, so a replica
    /// that lost its record of an earlier change still comes after it.
    pub fn bump(&mut self, replica: ReplicaId, now_ms: u64) {
        let n = self.0.entry(replica).or_default();
        *n = (*n + 1).max(now_ms);
    }
}

/// One version of one file. `hash: None` is a deletion.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
    pub hash: Option<Hash>,
    pub size: u64,
    /// Unix milliseconds on the authority's clock.
    pub modified: u64,
    pub version: VersionVector,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_changes_are_told_apart_from_later_ones() {
        let mut a = VersionVector::default();
        a.bump(1, 10);
        let mut b = a.clone();
        assert_eq!(a.compare(&b), Order::Equal);
        b.bump(2, 11);
        assert_eq!(a.compare(&b), Order::Before);
        assert_eq!(b.compare(&a), Order::After);
        a.bump(1, 5);
        assert_eq!(a.compare(&b), Order::Concurrent);
        a.join(&b);
        assert_eq!(a.compare(&b), Order::After);
    }
}

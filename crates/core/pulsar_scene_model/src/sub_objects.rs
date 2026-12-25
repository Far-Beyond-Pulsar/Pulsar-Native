//! Sub-objects: things an object holds by the million that are not entities (a foliage layer's
//! plants), as the world and the editor see them. The kind decides what a handle means; nothing
//! here knows (`docs/public/docs/engine-dev/geometry/instance-picking.md`, sections 3 and 5).

/// An opaque handle to one sub-object of an object: the kind decides what it is (a plant's index
/// in its file, a chunk's coordinate).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InstanceHandle(pub u64);

/// A set of handles, as sorted disjoint `(start, len)` ranges: a million plants selected in
/// clusters is thousands of ranges, never a handle each.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HandleSet {
    ranges: Vec<(u64, u64)>,
}

impl HandleSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// The set holding only `handle`.
    pub fn single(handle: InstanceHandle) -> Self {
        Self {
            ranges: vec![(handle.0, 1)],
        }
    }

    /// The set of every `(start, len)` in `ranges`, in any order, overlapping or not.
    pub fn from_ranges(mut ranges: Vec<(u64, u64)>) -> Self {
        ranges.retain(|&(_, len)| len > 0);
        ranges.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
        for (start, len) in ranges {
            let end = start.saturating_add(len);
            match merged.last_mut() {
                Some((s, l)) if start <= s.saturating_add(*l) => *l = (*l).max(end - *s),
                _ => merged.push((start, len)),
            }
        }
        Self { ranges: merged }
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    /// How many handles the set holds.
    pub fn len(&self) -> u64 {
        self.ranges.iter().map(|&(_, len)| len).sum()
    }

    /// The sorted disjoint `(start, len)` ranges.
    pub fn ranges(&self) -> &[(u64, u64)] {
        &self.ranges
    }

    pub fn contains(&self, handle: InstanceHandle) -> bool {
        let i = self.ranges.partition_point(|&(start, _)| start <= handle.0);
        i > 0 && handle.0 - self.ranges[i - 1].0 < self.ranges[i - 1].1
    }

    pub fn insert(&mut self, handle: InstanceHandle) {
        self.insert_range(handle.0, 1);
    }

    /// Adds `start..start + len`, merging with the ranges it touches.
    pub fn insert_range(&mut self, start: u64, len: u64) {
        if len == 0 {
            return;
        }
        let end = start.saturating_add(len);
        let first = self
            .ranges
            .partition_point(|&(s, l)| s.saturating_add(l) < start);
        let mut last = first;
        let (mut lo, mut hi) = (start, end);
        while last < self.ranges.len() && self.ranges[last].0 <= end {
            lo = lo.min(self.ranges[last].0);
            hi = hi.max(self.ranges[last].0.saturating_add(self.ranges[last].1));
            last += 1;
        }
        self.ranges.splice(first..last, [(lo, hi - lo)]);
    }

    /// Removes `handle`, splitting a range when it is inside one.
    pub fn remove(&mut self, handle: InstanceHandle) {
        let i = self.ranges.partition_point(|&(start, _)| start <= handle.0);
        if i == 0 {
            return;
        }
        let (start, len) = self.ranges[i - 1];
        if handle.0 - start >= len {
            return;
        }
        let (left, right) = (handle.0 - start, start + len - handle.0 - 1);
        let mut replacement = Vec::with_capacity(2);
        if left > 0 {
            replacement.push((start, left));
        }
        if right > 0 {
            replacement.push((handle.0 + 1, right));
        }
        self.ranges.splice(i - 1..i, replacement);
    }

    pub fn clear(&mut self) {
        self.ranges.clear();
    }

    /// Every handle in order. A large set is a long iteration: callers that only count use [`Self::len`].
    pub fn iter(&self) -> impl Iterator<Item = InstanceHandle> + '_ {
        self.ranges
            .iter()
            .flat_map(|&(start, len)| (start..start + len).map(InstanceHandle))
    }
}

/// The sub-objects of an object that are selected, next to its own selection ([`crate::components::Selected`]):
/// on the object that holds them (a foliage layer's entity).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstanceSelection {
    pub set: HandleSet,
    /// A box select held more sub-objects than its limit: `set` is not all of them.
    pub truncated: bool,
    /// What the handles were counted over when they were selected (the engine's
    /// `sub_object_numbering`). Once it differs, `set` names other sub-objects and the
    /// selection is not to be read or acted on.
    pub numbering: u64,
}

/// Marks an entity that exists for the editor only: never saved, not listed in the hierarchy or the
/// scene inspector (a selection proxy for sub-objects). One kind-neutral marker.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Transient;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_merge_and_split() {
        let mut set = HandleSet::new();
        for h in [5, 6, 8, 7, 20] {
            set.insert(InstanceHandle(h));
        }
        assert_eq!(set.ranges(), &[(5, 4), (20, 1)]);
        assert_eq!(set.len(), 5);
        assert!(set.contains(InstanceHandle(7)) && !set.contains(InstanceHandle(9)));
        set.remove(InstanceHandle(6));
        assert_eq!(set.ranges(), &[(5, 1), (7, 2), (20, 1)]);
        set.insert_range(0, 30);
        assert_eq!(set.ranges(), &[(0, 30)]);
        set.remove(InstanceHandle(0));
        set.remove(InstanceHandle(29));
        assert_eq!(set.ranges(), &[(1, 28)]);
        assert_eq!(set.iter().count() as u64, set.len());
    }

    #[test]
    fn unsorted_overlapping_ranges_are_merged() {
        let set = HandleSet::from_ranges(vec![(10, 5), (0, 2), (12, 10), (2, 1), (40, 0)]);
        assert_eq!(set.ranges(), &[(0, 3), (10, 12)]);
    }

    #[test]
    fn a_single_and_an_empty_set() {
        assert!(HandleSet::new().is_empty());
        let one = HandleSet::single(InstanceHandle(42));
        assert!(one.contains(InstanceHandle(42)) && one.len() == 1);
    }
}

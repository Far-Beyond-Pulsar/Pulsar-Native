//! The writing side: which segment and slot each object has.

use std::sync::Arc;

use rustc_hash::FxHashMap;

use super::{Arena, Cell, Layout, Snapshot, MAX_SEGMENTS, SLOTS};

/// Where an object is kept. Its owner holds this and passes it back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    segment: u32,
    slot: u8,
}

/// What [`Publisher::publish`] did to the segments themselves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// The segment now holds objects of `cell`. No version before `version`
    /// has to do with it.
    Opened {
        segment: u32,
        cell: Cell,
        version: u32,
    },
    /// The segment is empty and belongs to no cell.
    Closed { segment: u32 },
}

/// A segment as it will be published next.
struct Draft {
    cell: Cell,
    state: Snapshot,
    version: u32,
    changed: bool,
    open: bool,
}

/// Puts objects into segments and publishes the segments that changed.
pub struct Publisher {
    layout: Arc<Layout>,
    arena: Arc<Arena>,
    segments: Vec<Draft>,
    cells: FxHashMap<Cell, Vec<u32>>,
    free: Vec<u32>,
    changed: Vec<u32>,
    lanes: Vec<i32>,
}

impl Publisher {
    pub fn new(layout: Arc<Layout>) -> Self {
        Self {
            arena: Arc::new(Arena::new(layout.lanes())),
            lanes: vec![0; layout.lanes()],
            layout,
            segments: Vec::new(),
            cells: FxHashMap::default(),
            free: Vec::new(),
            changed: Vec::new(),
        }
    }

    /// The versions, for readers on other threads.
    pub fn arena(&self) -> Arc<Arena> {
        self.arena.clone()
    }

    /// Segments in use.
    pub fn segments(&self) -> usize {
        self.segments.len() - self.free.len()
    }

    /// Set the state of object `id` (not 0), new when `place` is `None`.
    /// `false`: the world is full, and the object has no place.
    pub fn set(&mut self, id: u32, place: &mut Option<Place>, values: &[f64]) -> bool {
        debug_assert!(id != 0, "id 0 is an empty slot");
        let mut lanes = std::mem::take(&mut self.lanes);
        let home = place.map(|place| self.segments[place.segment as usize].cell);
        let cell = self.layout.place(values, home, &mut lanes);
        if home != Some(cell) {
            if let Some(place) = place.take() {
                self.remove(place);
            }
            *place = self.take_slot(cell);
        }
        if let Some(place) = *place {
            let draft = &mut self.segments[place.segment as usize];
            let slot = usize::from(place.slot);
            let at = slot * lanes.len();
            let kept = &mut draft.state.lanes[at..at + lanes.len()];
            if draft.state.ids[slot] != id || kept != lanes.as_slice() {
                draft.state.ids[slot] = id;
                kept.copy_from_slice(&lanes);
                self.touch(place.segment);
            }
        }
        self.lanes = lanes;
        place.is_some()
    }

    /// Take an object out.
    pub fn remove(&mut self, place: Place) {
        let slot = usize::from(place.slot);
        self.segments[place.segment as usize].state.ids[slot] = 0;
        self.touch(place.segment);
    }

    fn touch(&mut self, segment: u32) {
        let draft = &mut self.segments[segment as usize];
        if !draft.changed {
            draft.changed = true;
            self.changed.push(segment);
        }
    }

    fn take_slot(&mut self, cell: Cell) -> Option<Place> {
        let known = self.cells.entry(cell).or_default();
        for &segment in known.iter() {
            let ids = &self.segments[segment as usize].state.ids;
            if let Some(slot) = ids.iter().position(|&id| id == 0) {
                return Some(Place {
                    segment,
                    slot: slot as u8,
                });
            }
        }
        let segment = match self.free.pop() {
            Some(segment) => segment,
            None if self.segments.len() == MAX_SEGMENTS => {
                if known.is_empty() {
                    self.cells.remove(&cell);
                }
                return None;
            }
            None => {
                self.segments.push(Draft {
                    cell,
                    state: Snapshot::empty(self.layout.lanes()),
                    version: 0,
                    changed: false,
                    open: false,
                });
                self.segments.len() as u32 - 1
            }
        };
        self.segments[segment as usize].cell = cell;
        known.push(segment);
        Some(Place { segment, slot: 0 })
    }

    /// Publish every segment that changed as of `tick`, which rises. The
    /// changes go to [`Fanout::begin`](super::Fanout::begin), in order.
    pub fn publish(&mut self, tick: u32) -> Vec<Change> {
        let mut changes = Vec::new();
        for segment in std::mem::take(&mut self.changed) {
            let draft = &mut self.segments[segment as usize];
            draft.changed = false;
            draft.version += 1;
            self.arena.write(segment, draft.version, tick, &draft.state);
            let empty = draft.state.ids == [0; SLOTS];
            if !draft.open && !empty {
                draft.open = true;
                changes.push(Change::Opened {
                    segment,
                    cell: draft.cell,
                    version: draft.version,
                });
            }
            if empty {
                if std::mem::take(&mut draft.open) {
                    changes.push(Change::Closed { segment });
                }
                if let Some(known) = self.cells.get_mut(&draft.cell) {
                    known.retain(|&other| other != segment);
                    if known.is_empty() {
                        self.cells.remove(&draft.cell);
                    }
                }
                self.free.push(segment);
            }
        }
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Schema;

    fn publisher() -> Publisher {
        Publisher::new(Arc::new(Layout::new(Schema::transform(), 50.0, &[])))
    }

    fn at(x: f64) -> [f64; 9] {
        [x, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0]
    }

    #[test]
    fn an_object_changes_segment_with_its_cell() {
        let mut world = publisher();
        let mut place = None;
        assert!(world.set(5, &mut place, &at(1.0)));
        let first = place.unwrap();
        assert_eq!(
            world.publish(1),
            [Change::Opened {
                segment: 0,
                cell: Cell([0, 0, 0]),
                version: 1
            }]
        );
        // Moving within the cell, or not at all, changes no segment.
        world.set(5, &mut place, &at(2.0));
        world.set(5, &mut place, &at(2.0));
        assert_eq!(place, Some(first));
        assert!(world.publish(2).is_empty());
        world.set(5, &mut place, &at(120.0));
        assert_ne!(place, Some(first));
        assert_eq!(
            world.publish(3),
            [
                Change::Closed { segment: 0 },
                Change::Opened {
                    segment: 1,
                    cell: Cell([2, 0, 0]),
                    version: 1
                }
            ]
        );
        assert_eq!(world.segments(), 1);
    }

    #[test]
    fn a_reused_segment_says_from_which_version_on() {
        let mut world = publisher();
        let mut place = None;
        world.set(5, &mut place, &at(1.0));
        world.publish(1);
        world.remove(place.take().unwrap());
        assert_eq!(world.publish(2), [Change::Closed { segment: 0 }]);
        world.set(6, &mut place, &at(500.0));
        assert_eq!(
            world.publish(3),
            [Change::Opened {
                segment: 0,
                cell: Cell([10, 0, 0]),
                version: 3
            }]
        );
    }

    #[test]
    fn a_crowded_cell_takes_as_many_segments_as_it_needs() {
        let mut world = publisher();
        let mut places = vec![None; SLOTS * 3 + 1];
        for (id, place) in (1..).zip(&mut places) {
            assert!(world.set(id, place, &at(f64::from(id) * 0.1)));
        }
        assert_eq!(world.publish(1).len(), 4);
        // A free slot is used again before a new segment is.
        world.remove(places[3].take().unwrap());
        world.set(99, &mut places[3], &at(1.0));
        assert_eq!(world.segments(), 4);
    }
}

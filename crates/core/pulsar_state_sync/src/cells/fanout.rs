//! The reading side: which segments are where, and their blocks, each made
//! once whoever needs it.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use rayon::prelude::*;
use rustc_hash::FxHashMap;

use super::block;
use super::{Arena, Cell, Change, Layout, Snapshot, HISTORY, SLOTS};
use crate::wire::put_varint;

/// Baselines this close to being overwritten are not built on.
const SPARE: u32 = 4;
/// Segments handled by one task.
const BATCH: usize = 32;

/// How far players are told about objects.
#[derive(Clone, Copy, Debug)]
pub struct Range {
    /// A cell this close to the player is entered.
    pub enter: f64,
    /// A cell further than this is left.
    pub exit: f64,
    /// Most objects of one player; the nearest cells win.
    pub max_objects: usize,
}

/// A block's bytes in its segment's buffer. Empty: nothing changed.
#[derive(Clone, Copy, Default)]
struct Span {
    from: u32,
    to: u32,
}

pub(super) struct Segment {
    pub cell: Cell,
    /// The first version that is about this cell.
    pub since: u32,
    /// The version players are brought to.
    pub version: u32,
    pub open: bool,
    pub ids: [u32; SLOTS],
    /// Counts how often `ids` changed.
    pub roster: u32,
    now: Snapshot,
    /// The ages players asked for, one bit each. Age 0 is the whole segment.
    asked: AtomicU32,
    made: u32,
    bytes: Vec<u8>,
    spans: [Span; HISTORY as usize],
}

impl Segment {
    fn new(lanes: usize) -> Self {
        Self {
            cell: Cell::default(),
            since: 0,
            version: 0,
            open: false,
            ids: [0; SLOTS],
            roster: 0,
            now: Snapshot::empty(lanes),
            asked: AtomicU32::new(0),
            made: 0,
            bytes: Vec::new(),
            spans: [Span::default(); HISTORY as usize],
        }
    }

    /// The version `acked` as an age, 0 when it cannot be built on.
    pub fn age(&self, acked: u32) -> u32 {
        let age = self.version.wrapping_sub(acked);
        if acked >= self.since && acked != 0 && age <= HISTORY - SPARE {
            age
        } else {
            0
        }
    }

    pub fn ask(&self, age: u32) {
        let bit = 1 << age;
        if self.asked.load(Ordering::Relaxed) & bit == 0 {
            self.asked.fetch_or(bit, Ordering::Relaxed);
        }
    }

    /// The block for `age`, after [`Fanout::encode`].
    pub fn block(&self, age: u32) -> &[u8] {
        let span = self.spans[age as usize];
        &self.bytes[span.from as usize..span.to as usize]
    }

    fn refresh(&mut self, id: u32, arena: &Arena, tick: u32) {
        let Some(version) = arena.read_at(id, tick, self.version, &mut self.now) else {
            return;
        };
        self.version = version;
        if self.ids != self.now.ids {
            self.ids = self.now.ids;
            self.roster = self.roster.wrapping_add(1);
        }
        self.made = 0;
        self.bytes.clear();
    }

    fn encode(&mut self, id: u32, layout: &Layout, arena: &Arena, base: &mut Snapshot) {
        let asked = std::mem::take(self.asked.get_mut()) & !self.made;
        for age in (0..HISTORY).filter(|age| asked >> age & 1 == 1) {
            let from = self.bytes.len();
            // The head of a block: the version made, and the age of the one
            // it builds on, 0 for none.
            self.bytes.push(self.version as u8);
            // A baseline overwritten since it was asked for: say it all.
            let known = age != 0 && arena.read(id, self.version - age, base);
            self.bytes.push(if known { age as u8 } else { 0 });
            if !known {
                for place in self.cell.0 {
                    put_varint(
                        &mut self.bytes,
                        u64::from(((place << 1) ^ (place >> 31)) as u32),
                    );
                }
            }
            if !block::encode(layout, &self.now, known.then_some(&*base), &mut self.bytes) {
                self.bytes.truncate(from);
            }
            self.spans[age as usize] = Span {
                from: from as u32,
                to: self.bytes.len() as u32,
            };
        }
        self.made |= asked;
    }
}

/// What every [`Viewer`](super::Viewer) of one world shares.
pub struct Fanout {
    layout: Arc<Layout>,
    arena: Arc<Arena>,
    pub(super) range: Range,
    pub(super) segments: Vec<Segment>,
    /// The open segments of each column of cells, with their height.
    columns: FxHashMap<[i32; 2], Vec<(i32, u32)>>,
    /// Cells that got a segment this tick.
    pub(super) opened: Vec<Cell>,
    pub(super) tick: u32,
}

impl Fanout {
    pub fn new(layout: Arc<Layout>, arena: Arc<Arena>, range: Range) -> Self {
        assert_eq!(arena.lanes(), layout.lanes(), "one layout for both sides");
        Self {
            layout,
            arena,
            range,
            segments: Vec::new(),
            columns: FxHashMap::default(),
            opened: Vec::new(),
            tick: 0,
        }
    }

    /// Open segments.
    pub fn segments(&self) -> usize {
        self.columns.values().map(Vec::len).sum()
    }

    /// Turn to `tick`: `changes` is everything published since the last call,
    /// in order. The publisher may already be further.
    pub fn begin(&mut self, tick: u32, changes: impl IntoIterator<Item = Change>) {
        self.tick = tick;
        self.opened.clear();
        for change in changes {
            match change {
                Change::Opened {
                    segment,
                    cell,
                    version,
                } => self.open(segment, cell, version),
                Change::Closed { segment } => self.close(segment),
            }
        }
        let arena = &*self.arena;
        self.segments
            .par_iter_mut()
            .enumerate()
            .with_min_len(BATCH)
            .filter(|(_, segment)| segment.open)
            .for_each(|(id, segment)| segment.refresh(id as u32, arena, tick));
    }

    fn open(&mut self, id: u32, cell: Cell, version: u32) {
        while self.segments.len() <= id as usize {
            self.segments.push(Segment::new(self.layout.lanes()));
        }
        let segment = &mut self.segments[id as usize];
        segment.cell = cell;
        segment.since = version;
        segment.open = true;
        let [x, y, z] = cell.0;
        self.columns.entry([x, z]).or_default().push((y, id));
        self.opened.push(cell);
    }

    fn close(&mut self, id: u32) {
        let Some(segment) = self.segments.get_mut(id as usize) else {
            return;
        };
        segment.open = false;
        segment.ids = [0; SLOTS];
        segment.roster = segment.roster.wrapping_add(1);
        let [x, _, z] = segment.cell.0;
        if let Some(column) = self.columns.get_mut(&[x, z]) {
            column.retain(|&(_, other)| other != id);
            if column.is_empty() {
                self.columns.remove(&[x, z]);
            }
        }
    }

    pub(super) fn layout(&self) -> &Layout {
        &self.layout
    }

    /// Every open segment within `radius` of `point`, with its distance.
    pub(super) fn near(&self, point: [f64; 3], radius: f64, mut each: impl FnMut(u32, f64)) {
        let limit = radius * radius;
        let span = |axis: usize| self.layout.span(point[axis] - radius, point[axis] + radius);
        let ((x0, x1), (z0, z1)) = (span(0), span(2));
        let mut column = |place: &[i32; 2], segments: &[(i32, u32)]| {
            for &(y, segment) in segments {
                let cell = Cell([place[0], y, place[1]]);
                let distance2 = self.layout.distance2(point, cell);
                if distance2 <= limit {
                    each(segment, distance2.sqrt());
                }
            }
        };
        let side = |from: i32, to: i32| i64::from(to) - i64::from(from) + 1;
        let columns = side(x0, x1).saturating_mul(side(z0, z1));
        if columns > self.columns.len() as i64 {
            for (place, segments) in &self.columns {
                column(place, segments);
            }
            return;
        }
        for x in x0..=x1 {
            for z in z0..=z1 {
                if let Some(segments) = self.columns.get(&[x, z]) {
                    column(&[x, z], segments);
                }
            }
        }
    }

    /// Make every block that was asked for and is not made yet.
    pub fn encode(&mut self) {
        let (layout, arena) = (&*self.layout, &*self.arena);
        self.segments
            .par_iter_mut()
            .enumerate()
            .with_min_len(BATCH)
            .for_each_init(
                || Snapshot::empty(layout.lanes()),
                |base, (id, segment)| segment.encode(id as u32, layout, arena, base),
            );
    }
}

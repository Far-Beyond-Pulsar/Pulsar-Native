//! The reading side: which segments are where, and their blocks, each made
//! once whoever needs it.

use std::sync::Arc;

use rayon::prelude::*;
use rustc_hash::FxHashMap;

use super::block;
use super::values::{Audience, Blocks, Value, ValueSet};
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

/// The values of an object.
#[derive(Default)]
struct Object {
    /// The segment that holds it, once one does.
    home: Option<u32>,
    values: Vec<(u16, Audience, Arc<[u8]>)>,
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
    /// Whether they changed in this tick, and what they were.
    moved: Option<[u32; SLOTS]>,
    now: Snapshot,
    pub blocks: Blocks,
    /// What its objects say of themselves to those in range.
    pub values: ValueSet,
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
            moved: None,
            now: Snapshot::empty(lanes),
            blocks: Blocks::default(),
            values: ValueSet::default(),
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

    fn refresh(&mut self, id: u32, arena: &Arena, tick: u32) {
        let Some(version) = arena.read_at(id, tick, self.version, &mut self.now) else {
            return;
        };
        self.version = version;
        if self.ids != self.now.ids {
            self.house(self.now.ids);
        }
        self.blocks.clear();
    }

    fn house(&mut self, ids: [u32; SLOTS]) {
        let before = std::mem::replace(&mut self.ids, ids);
        self.moved.get_or_insert(before);
        self.roster = self.roster.wrapping_add(1);
    }

    fn encode(&mut self, id: u32, layout: &Layout, arena: &Arena, base: &mut Snapshot) {
        self.values.encode();
        let (version, cell, now) = (self.version, self.cell, &self.now);
        self.blocks.make(|age, out| {
            let from = out.len();
            // The head of a block: the version made, and the age of the one
            // it builds on, 0 for none.
            out.push(version as u8);
            // A baseline overwritten since it was asked for: say it all.
            let known = age != 0 && arena.read(id, version - age, base);
            out.push(if known { age as u8 } else { 0 });
            if !known {
                for place in cell.0 {
                    put_varint(out, u64::from(((place << 1) ^ (place >> 31)) as u32));
                }
            }
            if !block::encode(layout, now, known.then_some(&*base), out) {
                out.truncate(from);
            }
        });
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
    objects: FxHashMap<u32, Object>,
    /// The values every player gets.
    pub(super) shared: ValueSet,
    /// The values one player alone gets.
    pub(super) own: FxHashMap<u32, ValueSet>,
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
            objects: FxHashMap::default(),
            shared: ValueSet::default(),
            own: FxHashMap::default(),
        }
    }

    /// Open segments.
    pub fn segments(&self) -> usize {
        self.columns.values().map(Vec::len).sum()
    }

    /// Turn to `tick`: `changes` is everything published since the last call,
    /// in order, `values` what objects said of themselves since, and `gone`
    /// the objects that are no more. The publisher may already be further.
    pub fn begin(
        &mut self,
        tick: u32,
        changes: impl IntoIterator<Item = Change>,
        values: impl IntoIterator<Item = Value>,
        gone: impl IntoIterator<Item = u32>,
    ) {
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
        for value in values {
            self.say(value);
        }
        self.move_values();
        for id in gone {
            self.forget(id);
        }
        self.shared.settle();
        self.own.values_mut().for_each(ValueSet::settle);
    }

    /// Everything about the objects is over (the level changed).
    pub fn clear_values(&mut self) {
        for id in self.objects.keys().copied().collect::<Vec<_>>() {
            self.forget(id);
        }
    }

    /// This player is gone.
    pub fn forget_player(&mut self, player: u32) {
        self.own.remove(&player);
    }

    fn set_of(&mut self, to: Audience, home: Option<u32>) -> Option<&mut ValueSet> {
        match to {
            Audience::Near => Some(&mut self.segments[home? as usize].values),
            Audience::Everyone => Some(&mut self.shared),
            Audience::Player(player) => Some(self.own.entry(player).or_default()),
        }
    }

    fn say(&mut self, value: Value) {
        let Value {
            object: id,
            field,
            to,
            bytes,
        } = value;
        let object = self.objects.entry(id).or_default();
        let home = object.home;
        let known = object.values.iter_mut().find(|(f, ..)| *f == field);
        if known
            .as_ref()
            .is_some_and(|(_, for_whom, b)| *for_whom == to && *b == bytes)
        {
            // Who has it need not hear it again.
            return;
        }
        let before = match known {
            Some(known) => std::mem::replace(known, (field, to, bytes.clone())).1,
            None => {
                object.values.push((field, to, bytes.clone()));
                to
            }
        };
        if before != to {
            if let Some(set) = self.set_of(before, home) {
                set.remove(id, Some(field));
            }
        }
        if let Some(set) = self.set_of(to, home) {
            set.set(id, field, bytes);
        }
    }

    /// Bring the values of the objects that changed segment along.
    fn move_values(&mut self) {
        for at in 0..self.segments.len() {
            let segment = &mut self.segments[at];
            if let Some(before) = segment.moved.take() {
                let gone = |id: &u32| *id != 0 && !segment.ids.contains(id);
                for id in before.into_iter().filter(gone) {
                    segment.values.remove(id, None);
                    // Unless another segment has it already.
                    if let Some(object) = self.objects.get_mut(&id) {
                        object.home = object.home.filter(|home| *home != at as u32);
                    }
                }
                let new = |id: &u32| *id != 0 && !before.contains(id);
                for id in segment.ids.into_iter().filter(new) {
                    let object = self.objects.entry(id).or_default();
                    object.home = Some(at as u32);
                    for (field, to, bytes) in &object.values {
                        if *to == Audience::Near {
                            segment.values.set(id, *field, bytes.clone());
                        }
                    }
                }
            }
            segment.values.settle();
        }
    }

    fn forget(&mut self, id: u32) {
        let Some(object) = self.objects.remove(&id) else {
            return;
        };
        for (_, to, _) in object.values {
            if let Some(set) = self.set_of(to, object.home) {
                set.remove(id, None);
            }
        }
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
        segment.house([0; SLOTS]);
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
        self.shared.encode();
        self.own.values_mut().for_each(ValueSet::encode);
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

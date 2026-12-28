//! Cells in and out of the world while the level plays.

use crate::clock::Instant;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::mpsc::TryRecvError;
use std::time::Duration;

use pulsar_scene::format::{SceneFile, SceneObject};
use pulsar_scene_model::attachments;
use pulsar_scene_model::components::Name;
use pulsar_scenedb::stream::{
    Body, ChunkEventKind, ChunkId, ChunkState, EventCursor, Order, Outcome,
};
use pulsar_scenedb::ChangeRead;
use pulsar_scenedb::{Entity, World};
use pulsar_solids::Region;
use pulsar_world_registry::instances::decode_record;
use pulsar_world_registry::{instance_engine_class, value_engine_class};
use std::sync::Arc;

use super::bodies::{bodies_of, set_awaited};
use super::changed::{Changed, Held};
use super::events::{CellChanges, CellId, CellInfo};
use super::grid::LevelGrid;
use super::layers::{self, LayerState};
use super::missed::Told;
use super::plan::{part_of, StreamedCells};
use super::sources::{AreaState, SourceId, StreamingSource};
use super::stand_ins::ObjectsOut;
use super::written::Written;
use super::{AsLoaded, Box3, StreamingClassRegistration, StreamingSettings};
use crate::scene::runtime_level::{
    component_records_of, persisted_components, ComponentRecord, HydrationProgress, LevelHydration,
};
use crate::scene::{RenderProps, SceneWorldExt, Transform, TransformValue, Visibility};
use glam::DVec3;

/// The seconds of a body's way on which its ground must be there, and the
/// metres around it: within what the grid brings in before all else.
const GROUND_SECONDS: f64 = 0.5;
const GROUND_AROUND: f64 = 4.0;

/// The metres around ground that is still being read where bodies wait: what
/// falls gets this much further, at most, than its speed says before it is
/// looked at again.
const HOLD_AROUND: f64 = 1.0;

/// Whether a unit is in the world.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Presence {
    Out,
    In,
    /// Its cell is out, and it leaves too once no script holds something of it
    /// ([`LevelStreaming::look_again`]).
    Waits,
    /// Play changed it, and it cannot leave as it is ([`super::changed`]), so it
    /// is the world's until the level ends.
    Stays,
}

impl Presence {
    /// Whether it is in the world although its cell may be out.
    fn outlasts_its_cell(self) -> bool {
        matches!(self, Self::Waits | Self::Stays)
    }
}

/// The seconds of game time between two looks at the units that wait. All of
/// them are due at once, so what scripts hold is asked for once.
const LOOK_AGAIN_EVERY: u64 = 5;

/// How many cells are read ahead for the units that outlasted them: as many as
/// the grid reads for a source. More would keep what a viewer needs next
/// waiting, and all of them in memory.
pub(super) const LATE_AT_ONCE: usize = 8;

/// What is left to do of a cell that is on its way in or out.
enum Work {
    Load(Box<LevelHydration>),
    Unload {
        /// Its next unit to look at.
        unit: usize,
        /// The components the level gives its objects.
        authored: HashMap<String, Vec<ComponentRecord>>,
    },
}

/// How far an order got.
enum Did {
    More(Work),
    Done,
    Failed,
}

/// The cells of the level in the world; see the module doc.
pub struct LevelStreaming {
    pub(super) plan: StreamedCells,
    /// Says which cells come and go, and when.
    grid: LevelGrid,
    pub(super) units: Vec<Presence>,
    /// The units play changed that left, as they were then.
    pub(super) changed: HashMap<usize, Changed>,
    /// Whether what play changed may leave.
    pub(super) changed_leaves: bool,
    /// `None`: nothing is held.
    pub(super) held: Option<Held>,
    /// What `held` said in this step.
    held_now: Option<HashSet<Entity>>,
    /// The units that wait ([`Presence::Waits`]) with their objects, by when to
    /// look at them again: `(time, cell, unit)`. A unit that waits no more is
    /// passed over then.
    waiting: BTreeMap<(Duration, usize, usize), Vec<Entity>>,
    /// The game time that went by ([`Self::follow_frames`]).
    played: Duration,
    /// What each layer was last set to.
    layers: Vec<LayerState>,
    /// Units of layers that are not on any more, and those that came in for a save,
    /// which their cells do not take out: `(cell, unit)`.
    leftover: Vec<(usize, usize)>,
    /// Objects play took out for good.
    pub(super) destroyed: HashSet<String>,
    /// What scripts were told of the objects they looked for ([`Self::missed`]).
    pub(super) told_missed: Told,
    /// The component instances play wrote to.
    written: Written,
    /// The cells that are partly in the world.
    work: HashMap<usize, Work>,
    /// The cells asked of the store and not read yet.
    reading: HashMap<usize, ChunkId>,
    /// The solid cells that could not be brought in, until they are tried again.
    unreadable: HashSet<usize>,
    /// The solid cells on the way of a body that are not in the world yet
    /// ([`Self::follow_bodies`]).
    lacking: Vec<ChunkId>,
    /// The ground bodies wait for, as [`Self::hold_bodies`] said last.
    awaited: Vec<(usize, Region)>,
    /// The cells asked of the store for the units that outlasted them. The grid
    /// may have asked for one too: it is read once.
    late: HashSet<usize>,
    /// The cells to ask for next for that: at most [`LATE_AT_ONCE`] are in
    /// `late` and `arrived`.
    late_next: BTreeSet<usize>,
    /// Those of `late` that were read, each with its units still to look at
    /// ([`Self::take_late`]).
    arrived: Vec<(usize, Range<usize>)>,
    /// Up to where [`Self::changes`] has read what the grid did, and the cells
    /// that are in the world as far as it said.
    read: EventCursor,
    told: HashSet<ChunkId>,
    /// The grid's time: it goes on with every step.
    started: Instant,
    now: Duration,
    /// The objects whose stand-ins are drawn; `None` for a level without any.
    out: Option<ObjectsOut>,
    /// What `out` calls the objects of each unit.
    numbers: Vec<Range<u32>>,
    /// The units play changed or destroyed something of: they have none.
    touched: HashSet<usize>,
    /// The entities that hold the stand-ins.
    holders: Vec<Entity>,
    /// The next of [`StreamedCells::above`] to look at.
    looked_at: usize,
}

/// How many of [`StreamedCells::above`] one tick looks at.
const LOOKED_AT: usize = 64;

impl LevelStreaming {
    pub fn new(plan: StreamedCells) -> Self {
        let grid = LevelGrid::new(&plan);
        let mut numbers = Vec::new();
        let out = (!plan.stand_ins.is_empty()).then(ObjectsOut::default);
        if let Some(out) = &out {
            let mut first = 0;
            for cell in &plan.cells {
                for unit in &plan.units[cell.units.clone()] {
                    let of = unit.objects();
                    numbers.push(first + of.start as u32..first + of.end as u32);
                }
                first += cell.objects as u32;
            }
            out.set(0..first, true);
        }
        Self {
            out,
            numbers,
            touched: HashSet::new(),
            holders: Vec::new(),
            looked_at: 0,
            read: grid.grid.open_events(),
            told: HashSet::new(),
            grid,
            units: vec![Presence::Out; plan.units.len()],
            changed: HashMap::new(),
            changed_leaves: false,
            held: None,
            held_now: None,
            waiting: BTreeMap::new(),
            played: Duration::ZERO,
            layers: vec![LayerState::On; plan.layers.len()],
            leftover: Vec::new(),
            destroyed: HashSet::new(),
            told_missed: Told::default(),
            written: Written::default(),
            work: HashMap::new(),
            reading: HashMap::new(),
            unreadable: HashSet::new(),
            lacking: Vec::new(),
            awaited: Vec::new(),
            late: HashSet::new(),
            late_next: BTreeSet::new(),
            arrived: Vec::new(),
            started: Instant::now(),
            now: Duration::ZERO,
            plan,
        }
    }

    pub fn settings(&self) -> StreamingSettings {
        self.plan.settings
    }

    /// `(in the world, all)` cells.
    pub fn cells(&self) -> (usize, usize) {
        let mut loaded = 0;
        self.grid.grid.visit_loaded(&mut |_, state| {
            loaded += usize::from(state == ChunkState::Active);
        });
        (loaded, self.plan.cells.len())
    }

    /// How many cells have their objects in memory: with the cells on disk
    /// ([`StreamedCells::keep_on_disk`]), those in the world and those about to
    /// be.
    pub fn cells_in_memory(&self) -> usize {
        let held = |cell: &&super::plan::Cell| cell.file.is_some();
        self.plan.cells.iter().filter(held).count()
    }

    /// Whether the object `stable_id` is not in the world because its cell is
    /// out. An object that is absent and not streamed out was destroyed by
    /// play; whoever records what play did (a save) must tell the two apart.
    pub fn is_streamed_out(&self, stable_id: &str) -> bool {
        self.plan
            .unit_of
            .get(stable_id)
            .is_some_and(|unit| self.units[*unit] == Presence::Out)
            && !self.destroyed.contains(stable_id)
    }

    /// Whether `stable_id` is one of the level's objects that stream, wherever
    /// it is now.
    pub fn is_of_level(&self, stable_id: &str) -> bool {
        self.plan.unit_of.contains_key(stable_id)
    }

    /// Whether what the source `id` of the last step wants is in the world.
    pub fn area(&self, id: SourceId) -> AreaState {
        self.grid.area(id)
    }

    /// Which cells came and went since the last call.
    pub fn changes(&mut self) -> CellChanges {
        let mut events = Vec::new();
        let grid = &self.grid.grid;
        let read = grid.read_events(&mut self.read, &mut events);
        let mut touched: Vec<ChunkId> = events.iter().map(|event| event.chunk).collect();
        if read == ChangeRead::Overflowed {
            touched.extend(&self.told);
            grid.visit_loaded(&mut |chunk, _| touched.push(chunk));
        }
        touched.sort_unstable();
        touched.dedup();
        let mut changes = CellChanges::default();
        for chunk in touched {
            let here = self.grid.grid.state(chunk) == Some(ChunkState::Active);
            if here && self.told.insert(chunk) {
                changes.loaded.push(self.info(chunk));
            } else if !here && self.told.remove(&chunk) {
                changes.unloaded.push(self.info(chunk));
            }
        }
        for event in events {
            if event.kind == ChunkEventKind::Failed {
                changes.failed.push(self.info(event.chunk));
            }
        }
        changes
    }

    /// The level ends: every cell [`Self::changes`] said is in the world, as
    /// gone. What stood in for the others goes.
    pub fn end(&mut self, world: &mut World) -> CellChanges {
        for holder in self.holders.drain(..) {
            world.despawn(holder);
        }
        let mut gone: Vec<ChunkId> = self.told.drain().collect();
        gone.sort_unstable();
        CellChanges {
            unloaded: gone.into_iter().map(|chunk| self.info(chunk)).collect(),
            ..CellChanges::default()
        }
    }

    /// The cells in the world, for a listener that comes late.
    pub fn loaded_cells(&self) -> Vec<CellInfo> {
        self.told.iter().map(|chunk| self.info(*chunk)).collect()
    }

    fn info(&self, chunk: ChunkId) -> CellInfo {
        let cell = &self.plan.cells[self.grid.cell(chunk)];
        let frame = cell.frame.checked_sub(1);
        CellInfo {
            id: CellId(chunk),
            frame: frame.map(|frame| self.plan.frames[frame].id.clone()),
            min: cell.bounds.min,
            max: cell.bounds.max,
        }
    }

    /// Whether [`Self::step`] has nothing to do for `sources`: everything near
    /// them is in and the rest is out, but for what scripts hold.
    pub fn is_settled(&mut self, sources: &[impl Copy + Into<StreamingSource>]) -> bool {
        self.grid.set_sources(sources);
        self.is_done()
    }

    fn is_done(&self) -> bool {
        self.work.is_empty()
            && !self.awaits_disk()
            && self.late_next.is_empty()
            && self.arrived.is_empty()
            && self.leftover.is_empty()
            && !self.is_look_due()
            && !self.grid.grid.has_work()
    }

    /// Whether a cell was asked of the store and is not read yet.
    fn awaits_disk(&self) -> bool {
        !self.reading.is_empty() || !self.late.is_empty()
    }

    /// Whether it is time to look at the units that wait. Until then they are
    /// no work.
    fn is_look_due(&self) -> bool {
        let first = self.waiting.first_key_value();
        first.is_some_and(|((at, ..), _)| *at <= self.played)
    }

    /// Look at what the layers are set to ([`layers`]). [`Self::step`] does it too;
    /// before [`Self::is_settled`] it says whether there is something to do.
    pub fn follow_layers(&mut self, world: &World) {
        if self.layers.is_empty() {
            return;
        }
        let now = layers::states(world, &self.plan.layers);
        let was = self.layers.clone();
        for (number, (is, was)) in now.iter().zip(self.layers.clone()).enumerate() {
            if *is == was {
                continue;
            }
            self.grid.set_layer(number + 1, *is);
            if was == LayerState::On {
                self.sweep(number + 1);
            }
        }
        self.layers = now;
        if self.out.is_some() && self.layers != was {
            for cell in 0..self.plan.cells.len() {
                if self.plan.cells[cell].layer != 0 {
                    self.tell_out(cell);
                }
            }
        }
        if self.is_done() {
            layers::settled(world);
        }
    }

    /// Which objects of `cell` stand-ins are drawn of: those that are out and
    /// that play left alone.
    fn tell_out(&self, cell: usize) {
        for unit in self.plan.cells[cell].units.clone() {
            self.tell_unit_out(cell, unit);
        }
    }

    fn tell_unit_out(&self, cell: usize, unit: usize) {
        if let Some(out) = &self.out {
            let is_out = self.units[unit] == Presence::Out
                && !self.touched.contains(&unit)
                && !self.is_off(cell);
            out.set(self.numbers[unit].clone(), is_out);
        }
    }

    /// Put the stand-ins into the world, once.
    fn place_stand_ins(&mut self, world: &mut World) {
        let Some(out) = &self.out else {
            return;
        };
        for (_, stand_ins) in std::mem::take(&mut self.plan.stand_ins) {
            let holder = world.spawn();
            stand_ins.place(world, holder, out.clone());
            self.holders.push(holder);
        }
    }

    /// What play destroyed took what was out below it along: that has no
    /// stand-in any more. A few are looked at in a tick, so it may take some.
    fn follow_above(&mut self, world: &World) {
        let Some(out) = &self.out else {
            return;
        };
        for _ in 0..LOOKED_AT.min(self.plan.above.len()) {
            self.looked_at %= self.plan.above.len();
            if world
                .entity_for(&self.plan.above[self.looked_at].0)
                .is_some()
            {
                self.looked_at += 1;
                continue;
            }
            let (_, units) = self.plan.above.swap_remove(self.looked_at);
            for unit in units {
                self.touched.insert(unit);
                out.set(self.numbers[unit].clone(), false);
            }
            if self.plan.above.is_empty() {
                return;
            }
        }
    }

    /// Those of `cell` that are in the world with their components, up to the
    /// object `last`, draw themselves from now on.
    fn tell_arrived(&self, cell: usize, last: Option<&str>) {
        let last = last.and_then(|last| self.plan.unit_of.get(last));
        if let (Some(out), Some(last)) = (&self.out, last) {
            for unit in self.plan.cells[cell].units.start..*last {
                out.set(self.numbers[unit].clone(), false);
            }
        }
    }

    /// What is in the world of `layer` while its cell is not goes too.
    fn sweep(&mut self, layer: usize) {
        for (number, cell) in self.plan.cells.iter().enumerate() {
            if cell.layer == layer {
                let units = cell.units.clone();
                let stays = units.filter(|unit| self.units[*unit].outlasts_its_cell());
                self.leftover.extend(stays.map(|unit| (number, unit)));
            }
        }
    }

    /// Bring in, with their whole units, the objects of layers that a save
    /// speaks of: it puts back what it knows of them in the world. The next
    /// step takes out what is of a layer that is not on. It waits for the disk.
    pub fn bring_what_is_kept(&mut self, world: &mut World) {
        for id in std::mem::take(&mut self.plan.kept) {
            if self.keep(world, &id) {
                let unit = self.plan.unit_of[&id];
                if let Some(cell) = self.cell_with(unit) {
                    self.leftover.push((cell, unit));
                }
            }
        }
        self.leftover.sort_unstable();
        self.leftover.dedup();
    }

    pub(super) fn cell_with(&self, unit: usize) -> Option<usize> {
        // The units of a cell follow those of the one before.
        let cells = &self.plan.cells;
        let at = cells.partition_point(|cell| cell.units.end <= unit);
        cells.get(at)?.units.contains(&unit).then_some(at)
    }

    /// Whether `cell` is in a layer that is not on.
    pub(super) fn is_off(&self, cell: usize) -> bool {
        !self.is_on(cell)
    }

    fn is_on(&self, cell: usize) -> bool {
        let layer = self.plan.cells[cell].layer;
        layer == 0 || self.layers[layer - 1] == LayerState::On
    }

    /// Take out what is left of layers that are not on.
    fn take_leftover(&mut self, world: &mut World) {
        for (cell, unit) in std::mem::take(&mut self.leftover) {
            // A cell that is still coming in takes it out itself, when it goes.
            if !self.is_off(cell)
                || !self.units[unit].outlasts_its_cell()
                || matches!(self.work.get(&cell), Some(Work::Load(_)))
            {
                continue;
            }
            self.take_out_late(world, cell, unit);
        }
    }

    /// Take out one unit that is in the world although its cell may be out: now
    /// if the objects of the cell are in memory, or once they are read
    /// ([`Self::take_late`]).
    fn take_out_late(&mut self, world: &mut World, cell: usize, unit: usize) {
        let Some(file) = &self.plan.cells[cell].file else {
            self.read_late(cell);
            return;
        };
        let authored = persisted_components(&file.components);
        self.units[unit] = self.take_out(world, cell, unit, &authored);
    }

    /// Ask for the objects of `cell`, which units that outlasted it need to
    /// leave.
    fn read_late(&mut self, cell: usize) {
        if !self.late.contains(&cell) && self.late_next.insert(cell) {
            self.ask_late();
        }
    }

    /// Ask for the next of [`Self::late_next`], as many as may be.
    fn ask_late(&mut self) {
        while self.late.len() + self.arrived.len() < LATE_AT_ONCE {
            let Some(cell) = self.late_next.pop_first() else {
                return;
            };
            let of = &self.plan.cells[cell];
            // Its layer may be on again, or the grid may have it back.
            if !of.units.clone().any(|unit| self.leaves_late(cell, unit)) {
                continue;
            }
            if of.file.is_some() {
                // The grid has brought it meanwhile.
                self.arrived.push((cell, of.units.clone()));
                continue;
            }
            let (Some(extent), Some(store)) = (of.stored, &self.plan.store) else {
                self.stay_for_good(cell);
                continue;
            };
            if !self.reading.contains_key(&cell) {
                store.ask(cell, extent);
            }
            self.late.insert(cell);
        }
    }

    /// Whether `unit` of `cell` is to go although its cell went without it.
    fn leaves_late(&self, cell: usize, unit: usize) -> bool {
        match self.units[unit] {
            Presence::Waits => true,
            Presence::Stays => self.is_off(cell),
            Presence::In | Presence::Out => false,
        }
    }

    /// `cell` cannot be read. Nothing says what play changed in it, so what
    /// waits of it stays.
    fn stay_for_good(&mut self, cell: usize) {
        for unit in self.plan.cells[cell].units.clone() {
            if self.units[unit] == Presence::Waits {
                self.units[unit] = Presence::Stays;
            }
        }
        self.waiting.retain(|(_, of, _), _| *of != cell);
    }

    /// Take out the units whose cells were read for that, until `budget` is
    /// spent (one unit at least). Much may have changed since they were asked
    /// for, so each is looked at again.
    fn take_late(&mut self, world: &mut World, started: Instant, budget: Duration) {
        self.ask_late();
        while let Some((cell, mut units)) = self.arrived.pop() {
            if self.plan.cells[cell].file.is_none() {
                // The grid had it too, and let go of it.
                self.read_late(cell);
                continue;
            }
            while self.is_free_of_grid(cell) {
                let Some(unit) = units.next() else {
                    break;
                };
                if !self.leaves_late(cell, unit) {
                    continue;
                }
                if self.units[unit] == Presence::Waits {
                    // If it is held again, it waits anew.
                    self.waiting.retain(|(_, _, of), _| *of != unit);
                }
                self.take_out_late(world, cell, unit);
                if started.elapsed() >= budget {
                    if units.is_empty() {
                        break;
                    }
                    self.arrived.push((cell, units));
                    return;
                }
            }
            self.let_go(cell);
            if started.elapsed() >= budget {
                return;
            }
            self.ask_late();
        }
    }

    /// Whether what outlasted `cell` may leave by itself. A cell that is on its
    /// way in counts on it being there; one of a layer that is off takes it out
    /// when it goes.
    fn is_free_of_grid(&self, cell: usize) -> bool {
        if self.is_off(cell) {
            !matches!(self.work.get(&cell), Some(Work::Load(_)))
        } else {
            self.grid.state(cell) == ChunkState::Out && !self.reading.contains_key(&cell)
        }
    }

    /// Forget the objects of `cell` if they are on disk and neither the grid
    /// counts on them, which asked for those of every cell that is not out, nor
    /// [`Self::take_late`].
    fn let_go(&mut self, cell: usize) {
        let is_asked_for =
            self.reading.contains_key(&cell) || self.arrived.iter().any(|(late, _)| *late == cell);
        let is_out = self.grid.state(cell) == ChunkState::Out;
        let of = &mut self.plan.cells[cell];
        if of.stored.is_some() && is_out && !is_asked_for {
            of.file = None;
        }
    }

    /// Take out what waited and is not held any more, until `budget` is spent.
    /// Only for that a cell is read: what is still held waits on.
    fn look_again(&mut self, world: &mut World, started: Instant, budget: Duration) {
        while self.is_look_due() {
            let Some(((_, cell, unit), objects)) = self.waiting.pop_first() else {
                return;
            };
            if self.units[unit] != Presence::Waits {
                continue;
            }
            // A cell that is on its way in counts on it being there.
            if self.work.contains_key(&cell)
                || !self.is_off(cell)
                    && is_held(&mut self.held, &mut self.held_now, world, &objects)
            {
                self.wait(cell, unit, objects);
                continue;
            }
            if self.plan.cells[cell].file.is_none() {
                // Until its cell is read it waits like the others.
                self.wait(cell, unit, objects);
                self.read_late(cell);
                continue;
            }
            self.take_out_late(world, cell, unit);
            if started.elapsed() >= budget {
                return;
            }
        }
    }

    /// Look at `unit` again at the next turn. `objects`: all of it that is in
    /// the world.
    fn wait(&mut self, cell: usize, unit: usize, objects: Vec<Entity>) {
        let turn = self.played.as_secs() / LOOK_AGAIN_EVERY + 1;
        let at = Duration::from_secs(turn * LOOK_AGAIN_EVERY);
        self.waiting.insert((at, cell, unit), objects);
    }

    /// Read which component values play wrote. For a tick that does not
    /// [`step`](Self::step): what is not read in time makes every instance of
    /// its class be compared when its cell leaves.
    pub fn follow(&mut self, world: &World) {
        self.written.follow(world);
        self.follow_above(world);
    }

    /// Play took the object `stable_id` and all below it out for good,
    /// although they are not in the world.
    pub fn destroy(&mut self, stable_id: &str) {
        if self.is_streamed_out(stable_id) {
            self.destroyed.insert(stable_id.to_owned());
            let unit = self.plan.unit_of[stable_id];
            self.touched.insert(unit);
            if let Some(out) = &self.out {
                out.set(self.numbers[unit].clone(), false);
            }
        }
    }

    /// Bring in the unit with the object `stable_id` if it is out, and leave
    /// it in the world until the level ends. `false` for an object that does
    /// not stream, or that play destroyed. It waits for the disk.
    pub fn keep(&mut self, world: &mut World, stable_id: &str) -> bool {
        let Some(unit) = self.plan.unit_of.get(stable_id).copied() else {
            return false;
        };
        if self.destroyed.contains(stable_id) {
            return false;
        }
        let Some(cell) = self.cell_with(unit) else {
            return false;
        };
        if !self.is_on(cell) {
            return false;
        }
        profiling::profile_scope!("level_streaming::keep");
        self.held_now = None;
        self.written.follow(world);
        self.next_moment();
        // A cell that is on its way in or out arrives first.
        while self.work.contains_key(&cell) {
            let Some(order) = self.grid.grid.next(self.now) else {
                break;
            };
            self.carry_out(world, order, Duration::MAX);
        }
        let here = self.units[unit] != Presence::Out || self.bring(world, cell, unit);
        if here {
            self.units[unit] = Presence::Stays;
            self.tell_unit_out(cell, unit);
        }
        self.written.skip(world);
        here && world.entity_for(stable_id).is_some()
    }

    /// Someone else is about to put an object with the id `stable_id` into the
    /// world, or to take over the one that is there. If its layer is off, the
    /// level's own is only there until its turn to leave comes: it leaves now,
    /// with its unit, or that would take out the other's. It waits for the disk.
    pub fn give_way(&mut self, world: &mut World, stable_id: &str) {
        // Its layer may have been turned off since the last step.
        self.follow_layers(world);
        let Some(unit) = self.plan.unit_of.get(stable_id).copied() else {
            return;
        };
        let Some(cell) = self.cell_with(unit).filter(|cell| self.is_off(*cell)) else {
            return;
        };
        profiling::profile_scope!("level_streaming::give_way");
        self.written.follow(world);
        self.next_moment();
        // A cell that is on its way in arrives first.
        while matches!(self.work.get(&cell), Some(Work::Load(_))) {
            let Some(order) = self.grid.grid.next(self.now) else {
                return;
            };
            self.carry_out(world, order, Duration::MAX);
        }
        if self.units[unit] != Presence::Out {
            if let Some(file) = self.objects_of(cell) {
                self.plan.cells[cell].file = Some(file);
                self.take_out_late(world, cell, unit);
                self.let_go(cell);
            }
        }
        self.written.skip(world);
    }

    /// Put one unit of a cell that is out into the world.
    fn bring(&mut self, world: &mut World, cell: usize, unit: usize) -> bool {
        let Some(all) = self.objects_of(cell) else {
            return false;
        };
        self.forget_orphans(world, unit, &all);
        let from = self.changed.get(&unit).map(|it| Arc::clone(&it.file));
        let from = from.as_ref().unwrap_or(&all);
        let members = self.members(unit, &all);
        let skipped = self.skipped(unit, members);
        let here = members.iter();
        let here = here.filter(|object| !skipped.contains(object.id.as_str()));
        let part = part_of(from, here.cloned().collect(), from.components.clone());
        let brought = LevelHydration::of_part(Arc::new(part))
            .and_then(|mut hydration| hydration.step(world, Duration::MAX));
        if let Err(error) = &brought {
            self.failed(cell, &error.to_string());
        }
        brought.is_ok()
    }

    /// The objects of `cell`, read now if they are not in memory.
    fn objects_of(&mut self, cell: usize) -> Option<Arc<SceneFile>> {
        if let Some(file) = &self.plan.cells[cell].file {
            return Some(Arc::clone(file));
        }
        let extent = self.plan.cells[cell].stored?;
        if !self.reading.contains_key(&cell) && !self.late.contains(&cell) {
            self.plan.store.as_ref()?.ask(cell, extent);
        }
        loop {
            let (read, objects) = self.plan.store.as_ref()?.take(true).ok()?;
            let found = (read == cell).then(|| objects.clone());
            self.was_read(read, objects);
            if let Some(found) = found {
                return found.ok();
            }
        }
    }

    /// Look at where the rigid frames of the level are: their cells go with
    /// them, and none comes or goes because its frame moved the viewer along.
    /// `step` is the game time since the last call; it also says when to look
    /// again at what a script held. Call it before [`Self::follow_bodies`].
    pub fn follow_frames(&mut self, world: &World, step: Duration) {
        self.played += step;
        self.grid.follow_frames(world, step);
    }

    /// Look at where the bodies of `world` are and go
    /// ([`super::StreamingBodiesRegistration`]): the solid cells there are
    /// wanted like those near a source, and before them. Call it before
    /// [`Self::is_settled`] and [`Self::step`].
    pub fn follow_bodies(&mut self, world: &World) {
        if self.grid.has_ground {
            let bodies = bodies_of(world).into_iter();
            let bodies: Vec<_> = bodies.map(|body| self.grid.place(body)).collect();
            self.grid.grid.set_bodies(&bodies);
            self.lacking.clear();
            // The grid does not ask for what could not be read, and a body needs it
            // all the same.
            if self.grid.grid.needs_ground() || !self.unreadable.is_empty() {
                for body in bodies {
                    let around = Body {
                        radius: body.radius.max(0.0) + GROUND_AROUND,
                        ..body
                    };
                    let grid = &self.grid.grid;
                    grid.missing_ground(&around, GROUND_SECONDS, &mut self.lacking);
                }
                self.lacking.sort_unstable();
                self.lacking.dedup();
            }
        }
    }

    /// Bring in, over any budget, the solid cells a body may touch before the
    /// next tick's have come in, as far as they are in memory. [`Self::step`]
    /// brings them in ahead of that, so there is work here only for what
    /// appeared, was put somewhere else or is faster than the budget. It does
    /// not wait for the disk: what is still being read, bodies wait for
    /// ([`Self::hold_bodies`]).
    pub fn secure_bodies(&mut self, world: &mut World) {
        if !self.can_secure() {
            return;
        }
        profiling::profile_scope!("level_streaming::secure");
        self.held_now = None;
        // What play wrote so far is play's; what comes in here is not.
        self.written.follow(world);
        self.next_moment();
        while self.can_secure() {
            // What a body needs comes first.
            let Some(order) = self.grid.grid.next(self.now) else {
                break;
            };
            self.carry_out(world, order, Duration::ZERO);
        }
        self.written.skip(world);
    }

    /// Whether a cell that a body lacks can be worked on without waiting for
    /// the disk.
    fn can_secure(&mut self) -> bool {
        if self.lacking.is_empty() {
            return false;
        }
        self.take_read(false);
        self.pass_over_what_came();
        let has_to_wait = |chunk: &ChunkId| {
            let cell = self.grid.cell(*chunk);
            self.reading.contains_key(&cell) || self.unreadable.contains(&cell)
        };
        self.grid.grid.needs_ground() && !self.lacking.iter().all(has_to_wait)
    }

    /// No body lacks what is in the world now.
    fn pass_over_what_came(&mut self) {
        let grid = &self.grid.grid;
        let is_out = |chunk: &ChunkId| grid.state(*chunk) != Some(ChunkState::Active);
        self.lacking.retain(is_out);
    }

    /// Say in `world` which ground is still to come, so that the bodies that
    /// would touch it, and no others, stay where they are until it is there
    /// ([`super::bodies`]). It is read before anything else. Over ground that
    /// cannot be read they stay for good: without it they would fall out of the
    /// level. Call it when the tick is done with the cells, [`Self::step`] or
    /// not.
    pub fn hold_bodies(&mut self, world: &World) {
        self.pass_over_what_came();
        self.awaited.clear();
        for chunk in &self.lacking {
            let cell = self.grid.cell(*chunk);
            if let (true, Some(store)) = (self.reading.contains_key(&cell), &self.plan.store) {
                store.hurry(cell);
            }
            let of = &self.plan.cells[cell];
            let place = self.grid.in_world(of.frame, of.solid).grown(HOLD_AROUND);
            let place = Region {
                min: DVec3::from_array(place.min),
                max: DVec3::from_array(place.max),
            };
            self.awaited.push((cell, place));
        }
        set_awaited(world, &self.awaited);
    }

    /// Whether [`Self::step`] would only find that the cells it needs are
    /// still being read, as the last one did.
    pub fn is_reading(&mut self) -> bool {
        self.take_read(false);
        self.awaits_disk()
            && self.arrived.is_empty()
            && self.leftover.is_empty()
            && !self.is_look_due()
            && !self.grid.grid.has_work()
    }

    /// Bring in what is near `sources` and take out what is far, until
    /// `budget` is spent (at least one step of work). `true` when nothing is
    /// left to do for where the sources are. It waits for the disk only when
    /// the budget is [`Duration::MAX`].
    pub fn step(
        &mut self,
        world: &mut World,
        sources: &[impl Copy + Into<StreamingSource>],
        budget: Duration,
    ) -> bool {
        profiling::profile_scope!("level_streaming::step");
        self.held_now = None;
        self.place_stand_ins(world);
        self.follow_above(world);
        let started = Instant::now();
        self.written.follow(world);
        self.follow_layers(world);
        self.take_leftover(world);
        self.look_again(world, started, budget);
        self.grid.set_sources(sources);
        self.next_moment();
        let settled = self.work_until(world, started, budget);
        self.written.skip(world);
        if settled && !self.layers.is_empty() {
            layers::settled(world);
        }
        settled
    }

    fn work_until(&mut self, world: &mut World, started: Instant, budget: Duration) -> bool {
        loop {
            self.take_read(false);
            self.take_late(world, started, budget);
            if let Some(order) = self.grid.grid.next(self.now) {
                let left = budget.saturating_sub(started.elapsed());
                self.carry_out(world, order, left);
                if started.elapsed() >= budget {
                    return self.is_done();
                }
            } else if self.is_done() {
                return true;
            } else if budget != Duration::MAX {
                return false;
            } else if !self.awaits_disk() {
                // What leaves is announced a moment before it goes.
                self.next_moment();
            } else {
                self.take_read(true);
            }
        }
    }

    fn next_moment(&mut self) {
        let least = self.now + Duration::from_nanos(1);
        self.now = self.started.elapsed().max(least);
    }

    /// Do what the grid says, for a load until `budget` is spent, and tell it
    /// how that went.
    fn carry_out(&mut self, world: &mut World, order: Order, budget: Duration) {
        let started = Instant::now();
        let (chunk, did) = match order {
            Order::Prepare(chunk) => {
                let cell = self.grid.cell(chunk);
                self.unreadable.remove(&cell);
                let of = &self.plan.cells[cell];
                if let (None, Some(extent), Some(store)) = (&of.file, of.stored, &self.plan.store) {
                    // Reported when it is read.
                    self.reading.insert(cell, chunk);
                    if !self.late.contains(&cell) {
                        store.ask(cell, extent);
                    }
                    return;
                }
                (chunk, Did::Done)
            }
            Order::Activate(chunk) => {
                let cell = self.grid.cell(chunk);
                self.unreadable.remove(&cell);
                (chunk, self.load(world, cell, budget))
            }
            Order::Deactivate(chunk) => {
                let cell = self.grid.cell(chunk);
                (chunk, self.unload(world, cell))
            }
            Order::Release(chunk) => {
                let of = &mut self.plan.cells[self.grid.cell(chunk)];
                if of.stored.is_some() {
                    of.file = None;
                }
                (chunk, Did::Done)
            }
        };
        let cell = self.grid.cell(chunk);
        let outcome = match did {
            Did::More(work) => {
                self.work.insert(cell, work);
                Outcome::More
            }
            Did::Done => Outcome::Done {
                bytes: self.bytes(cell),
            },
            Did::Failed => {
                self.leave_bodies_without(cell);
                Outcome::Failed
            }
        };
        self.grid.grid.report(order, outcome, started.elapsed());
    }

    /// `cell` does not come in. Bodies only miss it if something of it is solid.
    fn leave_bodies_without(&mut self, cell: usize) {
        if self.plan.cells[cell].solid != Box3::EMPTY {
            self.unreadable.insert(cell);
        }
    }

    /// What the objects of `cell` take of memory, near enough: as many bytes
    /// as on disk.
    fn bytes(&self, cell: usize) -> u64 {
        let of = &self.plan.cells[cell];
        match (&of.file, of.stored) {
            (Some(_), Some(extent)) => extent.bytes(),
            _ => 0,
        }
    }

    /// Take in the cells that were read; `wait` for one if there is none.
    fn take_read(&mut self, mut wait: bool) {
        while self.awaits_disk() {
            let Some(store) = &self.plan.store else {
                return;
            };
            match store.take(wait) {
                Ok((cell, objects)) => self.was_read(cell, objects),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    let ended = "the thread that reads the level's cells ended";
                    let asked = self.reading.keys().chain(&self.late);
                    let left: Vec<usize> = asked.copied().collect();
                    for cell in left {
                        self.was_read(cell, Err(ended.to_owned()));
                    }
                }
            }
            wait = false;
        }
    }

    /// The store has answered for `cell`. Only [`Self::objects_of`] may have
    /// asked for it: then there is nothing to do but to say what went wrong.
    fn was_read(&mut self, cell: usize, objects: Result<Arc<SceneFile>, String>) {
        if let Err(error) = &objects {
            self.failed(cell, error);
        }
        let is_late = self.late.remove(&cell);
        let chunk = self.reading.remove(&cell);
        if chunk.is_none() && !is_late {
            return;
        }
        let outcome = match objects {
            Ok(objects) => {
                self.plan.cells[cell].file = Some(objects);
                if is_late {
                    let units = self.plan.cells[cell].units.clone();
                    self.arrived.push((cell, units));
                }
                Outcome::Done {
                    bytes: self.bytes(cell),
                }
            }
            Err(_) => {
                if is_late {
                    self.stay_for_good(cell);
                }
                if chunk.is_some() {
                    self.leave_bodies_without(cell);
                }
                Outcome::Failed
            }
        };
        if let Some(chunk) = chunk {
            let order = Order::Prepare(chunk);
            self.grid.grid.report(order, outcome, Duration::ZERO);
        }
    }

    /// Of a unit that is out: what hung under an object that is gone went with
    /// it.
    fn forget_orphans(&mut self, world: &World, unit: usize, cell: &SceneFile) {
        if self.units[unit] != Presence::Out {
            return;
        }
        for tree in &self.plan.units[unit].trees {
            let members = &cell.objects[tree.clone()];
            let parent = members[0].parent.as_deref();
            if parent.is_some_and(|parent| world.entity_for(parent).is_none()) {
                let ids = members.iter().map(|object| object.id.clone());
                self.destroyed.extend(ids);
            }
        }
    }

    /// The objects of `unit` that do not come in: what play destroyed, with
    /// all below it, and everything of a unit that is in the world already.
    fn skipped<'a>(&self, unit: usize, members: &'a [SceneObject]) -> HashSet<&'a str> {
        let mut skipped: HashSet<&str> = HashSet::new();
        for object in members {
            let parent = object.parent.as_deref();
            if parent.is_some_and(|parent| skipped.contains(parent))
                || self.units[unit].outlasts_its_cell()
                || self.destroyed.contains(&object.id)
            {
                skipped.insert(&object.id);
            }
        }
        skipped
    }

    /// The objects of `unit` as they come in: as play left them, or as `cell`
    /// has them.
    fn members<'a>(&'a self, unit: usize, cell: &'a SceneFile) -> &'a [SceneObject] {
        match self.changed.get(&unit) {
            Some(changed) => &changed.file.objects,
            None => &cell.objects[self.plan.units[unit].objects()],
        }
    }

    /// The cell's objects that play has not destroyed or kept.
    fn begin_load(
        &mut self,
        world: &World,
        cell: usize,
        all: Arc<SceneFile>,
    ) -> Option<Box<LevelHydration>> {
        let units = self.plan.cells[cell].units.clone();
        let start = self.plan.units[units.start].objects().start;
        let mut objects: Option<Vec<SceneObject>> = None;
        for unit in units {
            self.forget_orphans(world, unit, &all);
            let range = self.plan.units[unit].objects();
            let members = self.members(unit, &all);
            let skipped = self.skipped(unit, members);
            let is_other = !skipped.is_empty() || self.changed.contains_key(&unit);
            if is_other && objects.is_none() {
                objects = Some(all.objects[start..range.start].to_vec());
            }
            if let Some(objects) = &mut objects {
                let kept = members
                    .iter()
                    .filter(|object| !skipped.contains(object.id.as_str()));
                objects.extend(kept.cloned());
            }
        }
        let file = match objects {
            None => all,
            Some(objects) => {
                let mut components = all.components.clone();
                if let serde_json::Value::Object(all) = &mut components {
                    let units = self.plan.cells[cell].units.clone();
                    for changed in units.filter_map(|unit| self.changed.get(&unit)) {
                        let of = changed.file.components.as_object();
                        let of = of.into_iter().flatten();
                        all.extend(of.map(|(id, records)| (id.clone(), records.clone())));
                    }
                }
                Arc::new(part_of(&all, objects, components))
            }
        };
        match LevelHydration::of_part(file) {
            Ok(mut hydration) => {
                // What play changed may show something else.
                let is_as_authored = |id: &String| {
                    let unit = self.plan.unit_of.get(id);
                    unit.is_some_and(|unit| !self.changed.contains_key(unit))
                };
                let reaches = self.plan.cells[cell].reaches.iter();
                let reaches = reaches.filter(|(id, _)| is_as_authored(id));
                hydration.reaches = reaches.cloned().collect();
                Some(Box::new(hydration))
            }
            Err(error) => {
                self.failed(cell, &error.to_string());
                None
            }
        }
    }

    fn load(&mut self, world: &mut World, cell: usize, budget: Duration) -> Did {
        let begun = match self.work.remove(&cell) {
            Some(Work::Load(hydration)) => Some(hydration),
            _ => {
                let file = self.plan.cells[cell].file.clone();
                file.and_then(|file| self.begin_load(world, cell, file))
            }
        };
        let Some(mut hydration) = begun else {
            return Did::Failed;
        };
        match hydration.step(world, budget) {
            Ok(HydrationProgress::More) => {
                self.tell_arrived(cell, hydration.last_with_components());
                Did::More(Work::Load(hydration))
            }
            Ok(HydrationProgress::Done(_)) => {
                for unit in self.plan.cells[cell].units.clone() {
                    if self.units[unit] != Presence::Stays {
                        self.units[unit] = Presence::In;
                    }
                }
                self.tell_out(cell);
                self.waiting.retain(|(_, of, _), _| *of != cell);
                Did::Done
            }
            Err(error) => {
                for entity in hydration.spawned().iter().rev() {
                    world.despawn_tree(*entity);
                }
                self.tell_out(cell);
                self.failed(cell, &error.to_string());
                Did::Failed
            }
        }
    }

    fn failed(&self, cell: usize, error: &str) {
        tracing::error!(
            objects = self.plan.cells[cell].objects,
            at = ?self.plan.cells[cell].bounds.centre(),
            "A part of the level could not be streamed in: {error}"
        );
    }

    /// Take one unit out, if it may leave.
    fn unload(&mut self, world: &mut World, cell: usize) -> Did {
        let of = &self.plan.cells[cell];
        let (unit, authored) = match self.work.remove(&cell) {
            Some(Work::Unload { unit, authored }) => (unit, authored),
            _ => {
                let file = of.file.as_ref();
                let authored = file.map(|file| persisted_components(&file.components));
                (of.units.start, authored.unwrap_or_default())
            }
        };
        let end = of.units.end;
        let leaves = match self.units.get(unit) {
            Some(Presence::In) => true,
            Some(Presence::Waits | Presence::Stays) => self.is_off(cell),
            Some(Presence::Out) | None => false,
        };
        if unit < end && leaves {
            self.leave(world, cell, unit, &authored);
        }
        if unit + 1 >= end {
            return Did::Done;
        }
        Did::More(Work::Unload {
            unit: unit + 1,
            authored,
        })
    }

    /// [`Self::take_out`], and say what stands in for it from now on.
    fn leave(
        &mut self,
        world: &mut World,
        cell: usize,
        unit: usize,
        authored: &HashMap<String, Vec<ComponentRecord>>,
    ) {
        self.units[unit] = self.take_out(world, cell, unit, authored);
        if self.out.is_none() {
            return;
        }
        let of = &self.plan.cells[cell].file;
        let members = of.iter().flat_map(|file| {
            let of_unit = self.plan.units[unit].objects();
            &file.objects[of_unit]
        });
        let is_less = members
            .into_iter()
            .any(|object| self.destroyed.contains(&object.id));
        if is_less || self.changed.contains_key(&unit) {
            self.touched.insert(unit);
        }
        self.tell_unit_out(cell, unit);
    }

    fn take_out(
        &mut self,
        world: &mut World,
        cell: usize,
        unit: usize,
        authored: &HashMap<String, Vec<ComponentRecord>>,
    ) -> Presence {
        let Some(level) = self.plan.cells[cell].file.clone() else {
            return Presence::In;
        };
        // It is compared with what it came in as.
        let came = self.changed.get(&unit).cloned();
        let came_with = came
            .as_ref()
            .map(|came| persisted_components(&came.file.components));
        let authored = came_with.as_ref().unwrap_or(authored);
        let (file, trees) = match &came {
            Some(came) => (&came.file, &came.trees),
            None => (&level, &self.plan.units[unit].trees),
        };
        let mut tops = Vec::new();
        let mut all = Vec::with_capacity(trees.len());
        let mut as_authored = true;
        // Nothing but what the level put there, and whole.
        let mut is_whole = true;
        for tree in trees {
            let members = &file.objects[tree.clone()];
            let mut here = Vec::with_capacity(members.len());
            for object in members {
                match world.entity_for(&object.id) {
                    Some(entity) => here.push((object, entity)),
                    None => {
                        self.destroyed.insert(object.id.clone());
                    }
                }
            }
            let Some((top, entity)) = here.first().copied() else {
                all.push(here);
                continue;
            };
            tops.push(entity);
            is_whole = is_whole
                && top.id == members[0].id
                && world.descendants_of(Some(entity)).len() + 1 == here.len();
            as_authored = as_authored
                && is_whole
                && here.iter().all(|(object, entity)| {
                    let records = component_records_of(authored, object);
                    is_as_authored(world, *entity, object, records, &self.written)
                });
            all.push(here);
        }
        // A layer that is turned off goes, whoever holds what is in it.
        let is_off = self.is_off(cell);
        if !is_whole || !as_authored && !is_off && !self.changed_leaves {
            return Presence::Stays;
        }
        if !is_off {
            let objects: Vec<Entity> = all.iter().flatten().map(|(_, entity)| *entity).collect();
            if is_held(&mut self.held, &mut self.held_now, world, &objects) {
                self.wait(cell, unit, objects);
                return Presence::Waits;
            }
        }
        if !as_authored {
            let range = self.plan.units[unit].objects();
            let members = level.objects[range].to_vec();
            let as_level_has_it = part_of(&level, members, level.components.clone());
            let settings = self.plan.settings;
            match super::changed::record(world, &all, &level, as_level_has_it, settings, is_off) {
                Some(changed) => self.changed.insert(unit, changed),
                None => return Presence::Stays,
            };
        }
        if tops.is_empty() {
            return Presence::Out;
        }
        for top in tops {
            world.despawn_tree(top);
        }
        // Unloading does not read all of them, and the next load would pay. A
        // load does this itself, in each of its steps.
        pulsar_scene_model::follow_indexes(world);
        Presence::Out
    }
}

/// Whether a script holds something of `objects`.
fn is_held(
    held: &mut Option<Held>,
    now: &mut Option<HashSet<Entity>>,
    world: &World,
    objects: &[Entity],
) -> bool {
    let Some(held) = held else {
        return false;
    };
    let held = now.get_or_insert_with(|| held(world));
    !held.is_empty()
        && objects.iter().any(|entity| {
            let mut instances = attachments::instances(world, *entity).into_iter();
            held.contains(entity) || instances.any(|instance| held.contains(&instance))
        })
}

/// Whether `entity` is what the level says `object` is, as far as the scene
/// model goes: place, parent, name, visibility, props, which components it has
/// and their values. Only the values play wrote to are compared.
fn is_as_authored(
    world: &World,
    entity: Entity,
    object: &SceneObject,
    records: Vec<ComponentRecord>,
    written: &Written,
) -> bool {
    let transform = TransformValue {
        position: object.world_position(),
        rotation: object.world_rotation(),
        scale: object.world_scale(),
    };
    let parent = world.parent_of(entity);
    world.get::<Transform>(entity).map(|t| t.load()) == Some(transform)
        && parent.and_then(|parent| world.stable_id_of(parent)) == object.parent.as_deref()
        && world
            .get::<Name>(entity)
            .is_some_and(|name| name.0 == object.name)
        && world
            .get::<Visibility>(entity)
            .is_some_and(|v| v.visible == object.visible && v.locked == object.locked)
        && world
            .get::<RenderProps>(entity)
            .is_some_and(|props| props.props == object.props)
        && has_authored_components(world, entity, records, written)
}

fn has_authored_components(
    world: &World,
    entity: Entity,
    records: Vec<ComponentRecord>,
    written: &Written,
) -> bool {
    let instances = attachments::instances(world, entity);
    instances.len() == records.len()
        && instances
            .into_iter()
            .zip(records)
            .all(|(instance, record)| {
                attachments::is_enabled(world, instance) == record.enabled
                    && attachments::meta(world, instance)
                        .is_some_and(|meta| meta.class_name == record.class_name)
                    && (!written.contains(instance) || has_authored_value(world, instance, record))
            })
}

/// Whether the value of `instance` is what a load makes of `record`, as far as
/// a level or a save can say it. A system may have written to it and changed
/// nothing of that, or no more than loading does ([`AsLoaded`]).
fn has_authored_value(world: &World, instance: Entity, record: ComponentRecord) -> bool {
    profiling::profile_scope!("level_streaming::compare_value");
    let record = record.into_instance();
    let Some(value) = instance_engine_class(world, instance) else {
        return false;
    };
    let now = value.to_json().ok();
    let authored = decode_record(&record)
        .ok()
        .flatten()
        .and_then(|mut authored| {
            if let Some(as_loaded) = as_loaded_of(&record.class_name) {
                as_loaded(value.as_any(), authored.as_mut());
            }
            value_engine_class(&record.class_name, authored.as_ref())?
                .to_json()
                .ok()
        });
    now.is_some() && now == authored
}

fn as_loaded_of(class_name: &str) -> Option<AsLoaded> {
    pulsar_plugins::registered::<StreamingClassRegistration>()
        .find(|class| class.class_name == class_name)?
        .as_loaded
}

//! Cells in and out of the world while the level plays.

use crate::clock::Instant;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::mpsc::TryRecvError;
use std::task::Poll;
use std::time::Duration;

use pulsar_scene::format::{SceneFile, SceneObject};
use pulsar_scene_model::attachments;
use pulsar_scene_model::components::Name;
use pulsar_scenedb::stream::{
    Body, ChunkEventKind, ChunkId, ChunkState, EventCursor, Keep, Order, Outcome,
};
use pulsar_scenedb::ChangeRead;
use pulsar_scenedb::{Entity, World};
use pulsar_solids::Region;
use pulsar_world_registry::component_id_for_class;
use pulsar_world_registry::instances::decode_record;
use pulsar_world_registry::{instance_engine_class, value_engine_class};
use std::sync::Arc;

use super::bodies::{bodies_of, set_awaited, Awaits};
use super::changed::{Before, Changed, Held, Leaving};
use super::events::{CellChanges, CellId, CellInfo};
use super::grid::LevelGrid;
use super::layers::{self, LayerState};
use super::measured::Measuring;
use super::missed::Told;
use super::plan::{components_of, part_of, StreamedCells};
use super::scripted::LevelScripts;
use super::share::Sharing;
use super::sources::{AreaState, SourceId, StreamingSource};
use super::squares::Far;
use super::unload::Unloads;
use super::written::Written;
use super::{
    AsLoaded, Box3, HowFar, SolidClassRegistration, StreamingClassRegistration, StreamingSettings,
};
use crate::scene::content::{is_arriving, set_incomplete};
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
    /// Its cell is out, and it leaves too once no script holds something of it,
    /// its own scripts can go ([`super::LevelScripts`]) and it is known how far it
    /// goes ([`LevelStreaming::look_again`]).
    Waits,
    /// It does not leave with its cell: play changed it in a way that cannot be
    /// written down ([`super::changed`]), or [`LevelStreaming::keep`] was asked.
    /// Only its layer takes it out.
    Stays,
}

impl Presence {
    /// Whether it is in the world although its cell may be out.
    pub(super) fn outlasts_its_cell(self) -> bool {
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

/// The objects of a cell that are on their way in.
pub(super) struct Loading {
    /// Those that come in, in the order they are spawned: without what play
    /// destroyed or kept.
    file: Arc<SceneFile>,
    hydration: LevelHydration,
}

impl Loading {
    /// Those that were put into the world so far.
    pub(super) fn spawned(&self) -> impl Iterator<Item = (&SceneObject, Entity)> {
        // They come in the order of the file.
        let spawned = self.hydration.spawned().iter().copied();
        self.file.objects.iter().zip(spawned)
    }
}

/// What is left to do of a cell that is on its way in or out.
pub(super) enum Work {
    Load(Box<Loading>),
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
    pub(super) grid: LevelGrid,
    /// What stands for the far places of the level; `None`: nothing does.
    pub(super) far: Option<Far>,
    pub(super) units: Vec<Presence>,
    /// The units play changed that left, as they were then.
    pub(super) changed: HashMap<usize, Changed>,
    /// How far units go that wait for that, by unit.
    measuring: HashMap<usize, Measuring>,
    /// Whether what play changed may leave.
    pub(super) changed_leaves: bool,
    /// `None`: nothing is held.
    pub(super) held: Option<Held>,
    /// What `held` said in this step.
    pub(super) held_now: Option<HashSet<Entity>>,
    /// `None`: what has a script stays.
    pub(super) scripts: Option<Box<dyn LevelScripts>>,
    /// The units that wait ([`Presence::Waits`]) with their objects, by when to
    /// look at them again: `(time, cell, unit)`. A unit that waits no more is
    /// passed over then.
    waiting: BTreeMap<(Duration, usize, usize), Vec<Entity>>,
    /// The game time that went by ([`Self::follow_frames`]).
    played: Duration,
    /// What each layer is now: one that is being unloaded is off until all of
    /// it is out.
    pub(super) layers: Vec<LayerState>,
    pub(super) unloads: Unloads,
    /// Units of layers that are not on any more, and those that came in for a save,
    /// which their cells do not take out: `(cell, unit)`.
    pub(super) leftover: Vec<(usize, usize)>,
    /// Objects play took out for good.
    pub(super) destroyed: HashSet<String>,
    /// What scripts were told of the objects they looked for ([`Self::missed`]).
    pub(super) told_missed: Told,
    /// Cells of scenery that play changed. Once out, they come and go as far as
    /// what is no scenery.
    pub(super) changed_scenery: BTreeSet<usize>,
    /// The component instances play wrote to.
    pub(super) written: Written,
    /// What the other machines are told ([`Self::share`]); `None` until someone
    /// asks.
    pub(super) sharing: Option<Sharing>,
    /// The units a saved game speaks of: the level here has them as they were
    /// saved.
    pub(super) saved_units: HashSet<usize>,
    /// The cells whose objects [`Self::keep`] or [`Self::give_way`] has read.
    /// Many of a cell are asked for at once, so they are let go of only in the
    /// next step.
    pub(super) lent: Vec<usize>,
    /// The cells that are partly in the world.
    pub(super) work: HashMap<usize, Work>,
    /// The cells asked of the store and not read yet.
    reading: HashMap<usize, ChunkId>,
    /// The solid cells that could not be brought in, until they are tried again.
    unreadable: HashSet<usize>,
    /// The solid cells on the way of a body that are not in the world yet
    /// ([`Self::follow_bodies`]).
    lacking: Vec<ChunkId>,
    /// The ground bodies wait for, as [`Self::hold_bodies`] said last.
    awaited: Vec<Awaits>,
    /// The solid objects of cells that are in, by cell, which are made of what
    /// they show, while that is still loading.
    unshown: Vec<(usize, Entity)>,
    /// The cells asked of the store for the units that outlasted them. The grid
    /// may have asked for one too: it is read once.
    pub(super) late: HashSet<usize>,
    /// The cells asked for by who looks at them in a later call, so that no
    /// tick waits for the disk ([`Self::poll_objects_of`]); `true`: it cannot
    /// be read.
    asked_ahead: HashMap<usize, bool>,
    /// The cells to ask for next for that: at most [`LATE_AT_ONCE`] are in
    /// `late` and `arrived`.
    pub(super) late_next: BTreeSet<usize>,
    /// Those of `late` that were read, each with its units still to look at
    /// ([`Self::take_late`]).
    pub(super) arrived: Vec<(usize, Range<usize>)>,
    /// Up to where [`Self::changes`] has read what the grid did, and the cells
    /// that are in the world as far as it said.
    read: EventCursor,
    told: HashSet<ChunkId>,
    /// The grid's time: it goes on with every step.
    started: Instant,
    now: Duration,
}

impl LevelStreaming {
    pub fn new(mut plan: StreamedCells) -> Self {
        let mut far = Far::of(&plan);
        if let (Some(far), Some(missing)) = (&mut far, plan.missing.take()) {
            far.make(missing);
        }
        let grid = LevelGrid::new(&plan, far.as_ref());
        let gone = plan.gone.iter().filter_map(|id| plan.unit_of.get(id));
        let kept = plan.kept.iter().map(|(unit, _)| unit);
        let saved_units = kept.chain(gone).copied().collect();
        Self {
            sharing: None,
            saved_units,
            read: grid.grid.open_events(),
            told: HashSet::new(),
            grid,
            far,
            units: vec![Presence::Out; plan.units.len()],
            changed: HashMap::new(),
            measuring: HashMap::new(),
            changed_leaves: false,
            held: None,
            held_now: None,
            scripts: None,
            waiting: BTreeMap::new(),
            played: Duration::ZERO,
            layers: vec![LayerState::On; plan.layers.len()],
            unloads: Unloads::new(plan.layers.len()),
            leftover: Vec::new(),
            destroyed: std::mem::take(&mut plan.gone),
            told_missed: Told::default(),
            changed_scenery: BTreeSet::new(),
            written: Written::default(),
            lent: Vec::new(),
            work: HashMap::new(),
            reading: HashMap::new(),
            unreadable: HashSet::new(),
            lacking: Vec::new(),
            awaited: Vec::new(),
            unshown: Vec::new(),
            late: HashSet::new(),
            asked_ahead: HashMap::new(),
            late_next: BTreeSet::new(),
            arrived: Vec::new(),
            started: Instant::now(),
            now: Duration::ZERO,
            plan,
        }
    }

    /// The sizes the level's cells were made with.
    pub fn settings(&self) -> StreamingSettings {
        self.plan.settings
    }

    /// Bring in what is only there to be seen
    /// ([`crate::scene::ClassSpec::scenery`]) from `part` of the level's range,
    /// a tenth to four times. A level starts with all of it, 1. Nothing else comes or
    /// goes for it. A cell of scenery that play changed leaves once and is no scenery
    /// after that: what play did is there from as far on every machine.
    pub fn set_scenery_distance(&mut self, part: f64) {
        let part = if part.is_finite() { part } else { 1.0 };
        let part = part.clamp(0.1, 4.0);
        self.grid.set_scenery_distance(self.plan.settings, part);
        if let Some(far) = &mut self.far {
            far.scenery = part;
        }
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
        let unit = self.plan.unit_of.get(stable_id);
        // What is unloaded comes back, whatever play did to it.
        unit.is_some_and(|unit| self.units[*unit] == Presence::Out || self.unloads.has(*unit))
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

    /// Every cell [`Self::changes`] said is in the world, as gone: the level
    /// ends.
    pub fn end(&mut self) -> CellChanges {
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

    pub(super) fn info(&self, chunk: ChunkId) -> CellInfo {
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

    pub(super) fn is_done(&self) -> bool {
        self.is_idle() && !self.unloads.any()
    }

    /// Whether nothing is left to do for how the layers are now.
    fn is_idle(&self) -> bool {
        self.work.is_empty()
            && !self.awaits_disk()
            && self.late_next.is_empty()
            && self.arrived.is_empty()
            && self.leftover.is_empty()
            && !self.is_look_due()
            && !self.changed_scenery.iter().any(|cell| self.is_out(*cell))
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

    fn is_out(&self, cell: usize) -> bool {
        self.grid.state(cell) == ChunkState::Out
            && !self.reading.contains_key(&cell)
            && !self.work.contains_key(&cell)
            && !self.is_held(cell)
    }

    /// What play changed is no scenery any more, as soon as its cell is out.
    fn follow_changed_scenery(&mut self) {
        for cell in std::mem::take(&mut self.changed_scenery) {
            if self.is_out(cell) {
                self.grid.make_ordinary(cell);
                self.plan.cells[cell].scenery = false;
            } else {
                self.changed_scenery.insert(cell);
            }
        }
    }

    /// Look at what the layers are set to ([`layers`]). [`Self::step`] does it too;
    /// before [`Self::is_settled`] it says whether there is something to do.
    pub fn follow_layers(&mut self, world: &World) {
        self.follow_unloads(world);
        for (number, asked) in layers::asked(world, &self.plan.layers)
            .into_iter()
            .enumerate()
        {
            let layer = number + 1;
            if self.is_unloading(layer, asked.state) {
                continue;
            }
            let was = std::mem::replace(&mut self.layers[number], asked.state);
            if asked.state == was {
                continue;
            }
            self.grid.set_layer(layer, asked.state, Keep::Changes);
            if was == LayerState::On {
                self.sweep(layer);
            }
        }
        // Also for the layers nothing here is in: another server may have it.
        if self.is_done() {
            layers::settled(world);
        }
    }

    /// What is in the world of `layer` while its cell is not goes too.
    pub(super) fn sweep(&mut self, layer: usize) {
        for (number, cell) in self.plan.cells.iter().enumerate() {
            if cell.layer == layer {
                let units = cell.units.clone();
                let stays = units.filter(|unit| self.units[*unit].outlasts_its_cell());
                self.leftover.extend(stays.map(|unit| (number, unit)));
            }
        }
    }

    /// Bring in, with their whole units, the objects that a save speaks of: it
    /// puts back what it knows of them in the world. Call it until it is `true`,
    /// before the first [`Self::step`], which takes out what is of a layer that
    /// is not on. The others leave like what waited for a script, once it is time
    /// to look at those. It works until `budget` is spent, on one unit at
    /// least, and waits for the disk once for each cell.
    pub fn bring_what_is_kept(&mut self, world: &mut World, budget: Duration) -> bool {
        profiling::profile_scope!("level_streaming::bring_what_is_kept");
        let started = Instant::now();
        self.written.follow(world);
        while let Some((unit, stays)) = self.plan.kept.pop() {
            let Some(cell) = self.cell_with(unit) else {
                continue;
            };
            if self.stay(world, cell, unit) {
                self.leftover.push((cell, unit));
                if !stays {
                    self.leave_when_free(world, cell, unit);
                }
            } else if self.plan.cells[cell].file.is_none() {
                // It cannot be read: do not try again for each unit of it.
                let units = self.plan.cells[cell].units.clone();
                self.plan.kept.retain(|(unit, _)| !units.contains(unit));
            }
            let next = self.plan.kept.last();
            if next.is_none_or(|(next, _)| !self.plan.cells[cell].units.contains(next)) {
                self.let_go(cell);
            }
            if started.elapsed() >= budget {
                break;
            }
        }
        self.written.skip(world);
        self.plan.kept.is_empty()
    }

    /// `unit` of `cell`, whose objects are in memory, is in the world and leaves
    /// once nothing holds it there.
    pub(super) fn leave_when_free(&mut self, world: &World, cell: usize, unit: usize) {
        let Some(file) = &self.plan.cells[cell].file else {
            return;
        };
        let members = file.objects[self.plan.units[unit].objects()].iter();
        let here = members.filter_map(|object| world.entity_for(&object.id));
        let here = here.collect();
        self.units[unit] = Presence::Waits;
        self.wait(cell, unit, here);
    }

    pub(super) fn cell_with(&self, unit: usize) -> Option<usize> {
        // The units of a cell follow those of the one before.
        let cells = &self.plan.cells;
        let at = cells.partition_point(|cell| cell.units.end <= unit);
        cells.get(at)?.units.contains(&unit).then_some(at)
    }

    pub(super) fn is_on(&self, cell: usize) -> bool {
        let layer = self.plan.cells[cell].layer;
        layer == 0 || self.layers[layer - 1] == LayerState::On
    }

    /// Whether `cell` is in the world, or on its way in.
    pub(super) fn is_in(&self, cell: usize) -> bool {
        self.grid.state(cell) == ChunkState::Active
            || matches!(self.work.get(&cell), Some(Work::Load(_)))
    }

    /// Whether `unit` of `cell`, which [outlasts](Presence::outlasts_its_cell) it,
    /// goes with its layer.
    fn goes_with_layer(&self, cell: usize, unit: usize) -> bool {
        // While a layer is unloaded, one that is not to be forgotten any more was
        // brought in again since.
        !self.is_on(cell)
            && (!self.unloads.is_in(self.plan.cells[cell].layer) || self.unloads.has(unit))
    }

    /// Take out what is left of layers that are not on, until `budget` is spent.
    fn take_leftover(&mut self, world: &mut World, started: Instant, budget: Duration) {
        // Cell by cell: each is read once, and let go of after its last unit.
        self.leftover.sort_unstable();
        self.leftover.dedup();
        while let Some((cell, unit)) = self.leftover.pop() {
            // A cell that is in, or on its way in, takes it out when it goes. The
            // layer may be on again before that, and then nobody would bring it
            // back.
            let leaves = self.units[unit].outlasts_its_cell()
                && self.goes_with_layer(cell, unit)
                && !self.is_in(cell);
            if leaves {
                self.take_out_late(world, cell, unit);
                if self.plan.cells[cell].file.is_none() {
                    // All of its units are looked at once it is read.
                    self.leftover.retain(|(other, _)| *other != cell);
                    continue;
                }
            }
            if self.leftover.last().is_none_or(|(next, _)| *next != cell) {
                self.let_go(cell);
            }
            if leaves && started.elapsed() >= budget {
                return;
            }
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
        let members = &file.objects[self.plan.units[unit].objects()];
        let authored = persisted_components(&components_of(&file.components, members));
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
            if !self.reading.contains_key(&cell) && self.asked_ahead.get(&cell) != Some(&false) {
                store.ask(cell, extent);
            }
            self.late.insert(cell);
        }
    }

    /// Whether `unit` of `cell` is to go although its cell went without it.
    fn leaves_late(&self, cell: usize, unit: usize) -> bool {
        match self.units[unit] {
            Presence::Waits => true,
            Presence::Stays => self.goes_with_layer(cell, unit),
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
        self.far_is_old();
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
    /// way in counts on it being there; one of a layer that is not on takes it
    /// out when it goes.
    fn is_free_of_grid(&self, cell: usize) -> bool {
        if !self.is_on(cell) {
            !self.is_in(cell)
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
        let is_asked_for =
            is_asked_for || self.is_held(cell) || self.asked_ahead.contains_key(&cell);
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
            let is_off = !self.is_on(cell);
            if self.work.contains_key(&cell) || self.has_to_wait(world, &objects, is_off) {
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
        self.let_go_of_lent();
        self.written.follow(world);
    }

    /// Play took the object `stable_id` and all below it out for good,
    /// although they are not in the world.
    pub fn destroy(&mut self, world: &World, stable_id: &str) {
        self.follow_unloads(world);
        if self.is_streamed_out(stable_id) {
            self.destroyed.insert(stable_id.to_owned());
            self.far_is_old();
            self.forget_scripts(&HashSet::from([stable_id.to_owned()]));
        }
    }

    /// Bring in the unit with the object `stable_id` if it is out, and leave
    /// it in the world until the level ends or its layer is turned off. `false`
    /// for an object that does not stream, that play destroyed, or whose layer
    /// is off. It waits for the disk.
    pub fn keep(&mut self, world: &mut World, stable_id: &str) -> bool {
        // Its layer may have been turned on since the last step.
        self.follow_layers(world);
        let Some(unit) = self.plan.unit_of.get(stable_id).copied() else {
            return false;
        };
        if self.destroyed.contains(stable_id) {
            return false;
        }
        let Some(cell) = self.cell_with(unit) else {
            return false;
        };
        if !self.is_on(cell) && !self.comes_back(world, cell) {
            return false;
        }
        profiling::profile_scope!("level_streaming::keep");
        self.look_anew();
        self.written.follow(world);
        self.next_moment();
        // A cell that is on its way in or out arrives first.
        while self.work.contains_key(&cell) {
            let Some(order) = self.grid.grid.next(self.now) else {
                break;
            };
            self.carry_out(world, order, Duration::MAX);
        }
        // What is still to be forgotten goes first, and comes in anew.
        if self.unloads.has(unit)
            && self.units[unit] != Presence::Out
            && self.objects_of(cell).is_some()
        {
            self.take_out_late(world, cell, unit);
        }
        let here = self.stay(world, cell, unit);
        self.lent.push(cell);
        self.written.skip(world);
        here && world.entity_for(stable_id).is_some()
    }

    /// Leave `unit` in the world from here on, and bring it in if it is out. Let
    /// go of the cell after its last unit.
    fn stay(&mut self, world: &mut World, cell: usize, unit: usize) -> bool {
        let here = self.units[unit] != Presence::Out || self.bring(world, cell, unit);
        if here {
            self.units[unit] = Presence::Stays;
            self.far_is_old();
        }
        here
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
        let cell = self.cell_with(unit);
        let Some(cell) = cell.filter(|cell| self.goes_with_layer(*cell, unit)) else {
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
        if self.units[unit] != Presence::Out && self.objects_of(cell).is_some() {
            self.take_out_late(world, cell, unit);
            self.lent.push(cell);
        }
        self.written.skip(world);
    }

    /// Put one unit of a cell that is out into the world.
    pub(super) fn bring(&mut self, world: &mut World, cell: usize, unit: usize) -> bool {
        let Some(all) = self.objects_of(cell) else {
            return false;
        };
        self.forget_orphans(world, unit, &all);
        let from = self.changed.get(&unit).map(|it| Arc::clone(&it.file));
        let from = from.as_ref().unwrap_or(&all);
        let members = self.members(unit, &all);
        let mut skipped = self.skipped(unit, members);
        skipped.extend(self.there(world, unit, members));
        let here = members.iter();
        let here = here.filter(|object| !skipped.contains(object.id.as_str()));
        let here: Vec<SceneObject> = here.cloned().collect();
        let components = components_of(&from.components, &here);
        let part = part_of(from, here, components);
        let brought = LevelHydration::of_part(Arc::new(part)).and_then(|mut hydration| {
            match hydration.step(world, Duration::MAX) {
                Ok(_) => Ok(hydration),
                Err(error) => {
                    despawn(world, hydration.spawned());
                    Err(error)
                }
            }
        });
        match &brought {
            Ok(hydration) => {
                self.note_arrived(world, hydration.spawned());
                self.begin_scripts(world, hydration.spawned());
            }
            Err(error) => self.failed(cell, &error.to_string()),
        }
        brought.is_ok()
    }

    /// The objects of `cell`, read now if they are not in memory. They stay
    /// there for the next that asks, until [`Self::let_go`].
    pub(super) fn objects_of(&mut self, cell: usize) -> Option<Arc<SceneFile>> {
        if let Some(file) = &self.plan.cells[cell].file {
            return Some(Arc::clone(file));
        }
        let extent = self.plan.cells[cell].stored?;
        if !self.is_asked(cell) {
            self.plan.store.as_ref()?.ask(cell, extent);
        }
        loop {
            let (read, objects) = self.plan.store.as_ref()?.take(true).ok()?;
            let found = (read == cell).then(|| objects.clone());
            self.was_read(read, objects);
            if let Some(found) = found {
                let found = found.ok();
                self.plan.cells[cell].file.clone_from(&found);
                return found;
            }
        }
    }

    /// [`Self::objects_of`] without waiting for the disk: `Pending` while the
    /// cell is read, `None` for one that cannot be. Ask again in a later call;
    /// what was read stays until then.
    pub(super) fn poll_objects_of(&mut self, cell: usize) -> Poll<Option<Arc<SceneFile>>> {
        self.take_read(false);
        if let Some(file) = &self.plan.cells[cell].file {
            let file = Arc::clone(file);
            self.asked_ahead.remove(&cell);
            self.lent.push(cell);
            return Poll::Ready(Some(file));
        }
        if self.asked_ahead.get(&cell) == Some(&true) {
            self.asked_ahead.remove(&cell);
            return Poll::Ready(None);
        }
        let (Some(extent), Some(store)) = (self.plan.cells[cell].stored, &self.plan.store) else {
            return Poll::Ready(None);
        };
        if !self.is_asked(cell) {
            store.ask(cell, extent);
        }
        self.asked_ahead.insert(cell, false);
        Poll::Pending
    }

    /// Whether the store is still to answer for `cell`.
    fn is_asked(&self, cell: usize) -> bool {
        self.reading.contains_key(&cell)
            || self.late.contains(&cell)
            || self.asked_ahead.get(&cell) == Some(&false)
    }

    fn let_go_of_lent(&mut self) {
        for cell in std::mem::take(&mut self.lent) {
            self.let_go(cell);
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
        self.look_anew();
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

    /// Of the `objects` that `cell` just brought, those that are made of what
    /// they show are not solid before that is loaded.
    fn watch_shown(&mut self, world: &World, cell: usize, objects: &[Entity]) {
        if self.plan.cells[cell].solid == Box3::EMPTY {
            return;
        }
        let classes = pulsar_plugins::registered::<SolidClassRegistration>();
        let classes: Vec<_> = classes
            .filter_map(|class| Some((component_id_for_class(class.class_name)?, class.reach)))
            .collect();
        let is_shown = |object: Entity| {
            attachments::instances(world, object)
                .into_iter()
                .any(|instance| {
                    classes.iter().any(|(component, reach)| {
                        let value = world.get_dyn(instance, *component);
                        value.is_some_and(|value| reach(value) == Some(HowFar::Shown))
                    })
                })
        };
        let shown = objects.iter().copied().filter(|&object| is_shown(object));
        self.unshown.extend(shown.map(|object| (cell, object)));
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
        self.unshown
            .retain(|(_, object)| world.is_alive(*object) && is_arriving(world, *object));
        let lacking: Vec<usize> = self.lacking.iter().map(|it| self.grid.cell(*it)).collect();
        // Whether or not a body is there: it costs nothing, and lasts only as
        // long as they load.
        let mut unshown: Vec<usize> = self.unshown.iter().map(|(cell, _)| *cell).collect();
        unshown.retain(|cell| !lacking.contains(cell));
        unshown.dedup();
        for cell in lacking.into_iter().chain(unshown) {
            if let (true, Some(store)) = (self.reading.contains_key(&cell), &self.plan.store) {
                store.hurry(cell);
            }
            let of = &self.plan.cells[cell];
            let place = self.grid.in_world(of.frame, of.solid).grown(HOLD_AROUND);
            let place = Region {
                min: DVec3::from_array(place.min),
                max: DVec3::from_array(place.max),
            };
            let with = self.grid.space(of.frame);
            self.awaited.push(Awaits { cell, place, with });
        }
        set_awaited(world, &self.awaited, &self.grid.spaces());
    }

    /// Bring in what bodies need now. The grid sees what a layer that was just
    /// turned on has for them only when it is asked for an order, so it is asked
    /// at least once.
    fn bring_ground(&mut self, world: &mut World) {
        loop {
            self.take_read(false);
            match self.grid.grid.next(self.now) {
                // What a body needs comes first; others get one step of work
                // while its cell is read.
                Some(order) => self.carry_out(world, order, Duration::ZERO),
                None if self.reading.is_empty() => break,
                None => self.take_read(true),
            }
            if !self.grid.grid.needs_ground() {
                break;
            }
        }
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
    /// the budget is [`Duration::MAX`], or for a layer that is unloaded and turned
    /// on again under a body: that goes out, and the ground of bodies comes back,
    /// in one step, whatever the budget. What scripts let go of and is due, and what
    /// is left over of other layers that are off, goes out in that step too.
    pub fn step(
        &mut self,
        world: &mut World,
        sources: &[impl Copy + Into<StreamingSource>],
        budget: Duration,
    ) -> bool {
        profiling::profile_scope!("level_streaming::step");
        self.look_anew();
        let started = Instant::now();
        self.written.follow(world);
        self.follow_layers(world);
        self.let_layers_leave(world);
        // Physics must not step a body while the ground under it is only out to
        // come back: then both are done now, over the budget.
        let under_a_body = self.layers_to_reset_now(world);
        let until_out = if under_a_body.is_empty() {
            budget
        } else {
            Duration::MAX
        };
        self.take_leftover(world, started, until_out);
        self.look_again(world, started, until_out);
        self.let_go_of_lent();
        self.grid.set_sources(sources);
        self.next_moment();
        if !under_a_body.is_empty() {
            let put_off = self.take_layers_out(world, &under_a_body);
            self.follow_layers(world);
            self.bring_ground(world);
            for order in put_off {
                match order {
                    Order::Prepare(_) => self.carry_out(world, order, Duration::ZERO),
                    // The grid gives it again.
                    _ => self.grid.grid.report(order, Outcome::More, Duration::ZERO),
                }
            }
            self.take_leftover(world, started, budget);
        }
        let mut settled = self.work_until(world, started, budget);
        if settled && self.unloads.any() {
            // All of it is out: it is what was asked for since.
            self.follow_layers(world);
            self.take_leftover(world, started, budget);
            settled = self.work_until(world, started, budget) && !self.unloads.any();
        }
        self.follow_far(world);
        self.carry_out_far(world, started, budget);
        self.written.skip(world);
        if settled {
            layers::settled(world);
        }
        settled
    }

    /// Take all of `layers`, which are being unloaded, out of the world, whatever
    /// it takes. Gives the orders for cells of others that are to come in or go out:
    /// nothing was done for them.
    fn take_layers_out(&mut self, world: &mut World, layers: &[usize]) -> Vec<Order> {
        let started = Instant::now();
        let mut put_off = Vec::new();
        let is_left = |it: &Self| layers.iter().any(|layer| it.is_partly_in(*layer));
        let mut goes_on = is_left(self);
        while goes_on {
            // What leaves is announced a moment before it goes.
            self.next_moment();
            self.take_read(false);
            self.take_late(world, started, Duration::ZERO);
            let Some(order) = self.grid.grid.next(self.now) else {
                let mut late = self.late.iter().chain(&self.late_next);
                if late.any(|cell| layers.contains(&self.plan.cells[*cell].layer)) {
                    self.take_read(true);
                }
                goes_on = is_left(self);
                continue;
            };
            let (Order::Prepare(chunk)
            | Order::Activate(chunk)
            | Order::Deactivate(chunk)
            | Order::Release(chunk)) = order;
            let cell = self.grid.cell(chunk);
            if layers.contains(&self.plan.cells[cell].layer) {
                self.carry_out(world, order, Duration::ZERO);
                // It looks at every cell that is in, so not after each unit.
                if !self.work.contains_key(&cell) {
                    goes_on = is_left(self);
                }
                continue;
            }
            match order {
                Order::Release(_) => self.carry_out(world, order, Duration::ZERO),
                Order::Deactivate(_) => {
                    // For the grid it is not in any more: this says that it is.
                    if !self.work.contains_key(&cell) {
                        let work = self.begin_unload(cell);
                        self.work.insert(cell, work);
                    }
                    put_off.push(order);
                }
                Order::Prepare(_) | Order::Activate(_) => put_off.push(order),
            }
        }
        put_off
    }

    fn work_until(&mut self, world: &mut World, started: Instant, budget: Duration) -> bool {
        loop {
            self.follow_changed_scenery();
            self.take_read(false);
            self.take_late(world, started, budget);
            if let Some(order) = self.grid.grid.next(self.now) {
                let left = budget.saturating_sub(started.elapsed());
                self.carry_out(world, order, left);
                if started.elapsed() >= budget {
                    return self.is_idle();
                }
            } else if self.is_idle() {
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

    /// Scripts may hold other things now than when they were asked last.
    fn look_anew(&mut self) {
        self.held_now = None;
        if let Some(scripts) = &mut self.scripts {
            scripts.look_anew();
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
                if let (None, Some(extent), true) = (&of.file, of.stored, self.plan.store.is_some())
                {
                    // Reported when it is read.
                    if let (false, Some(store)) = (self.is_asked(cell), &self.plan.store) {
                        store.ask(cell, extent);
                    }
                    self.reading.insert(cell, chunk);
                    return;
                }
                (chunk, Did::Done)
            }
            Order::Activate(chunk) => {
                let cell = self.grid.cell(chunk);
                self.unreadable.remove(&cell);
                let did = match self.came_again(cell) {
                    true => Did::Done,
                    false => self.load(world, cell, budget),
                };
                (chunk, did)
            }
            Order::Deactivate(chunk) => {
                let cell = self.grid.cell(chunk);
                let did = match self.hold(cell) {
                    true => Did::Done,
                    false => self.unload(world, cell),
                };
                (chunk, did)
            }
            Order::Release(chunk) => {
                let cell = self.grid.cell(chunk);
                let is_held = self.is_held(cell) || self.asked_ahead.contains_key(&cell);
                let of = &mut self.plan.cells[cell];
                if of.stored.is_some() && !is_held {
                    of.file = None;
                }
                (chunk, Did::Done)
            }
        };
        let cell = self.grid.cell(chunk);
        let objects = match &did {
            Did::More(Work::Load(loading)) => Some(loading.hydration.spawned()),
            _ => None,
        };
        set_incomplete(world, cell, objects);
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

    /// Take `cell`, which is out for the grid, out of the world.
    pub(super) fn unload_all(&mut self, world: &mut World, cell: usize) {
        while let Did::More(work) = self.unload(world, cell) {
            self.work.insert(cell, work);
        }
        self.let_go(cell);
    }

    /// `cell` does not come in. Bodies only miss it if something of it is solid.
    fn leave_bodies_without(&mut self, cell: usize) {
        self.did_not_come(cell);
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
        while self.awaits_disk() || self.asked_ahead.values().any(|failed| !failed) {
            let Some(store) = &self.plan.store else {
                return;
            };
            match store.take(wait) {
                Ok((cell, objects)) => self.was_read(cell, objects),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    let ended = "the thread that reads the level's cells ended";
                    let ahead = self.asked_ahead.iter().filter(|(_, failed)| !**failed);
                    let asked = self.reading.keys().chain(&self.late);
                    let asked = asked.chain(ahead.map(|(cell, _)| cell));
                    let left: HashSet<usize> = asked.copied().collect();
                    for cell in left {
                        self.was_read(cell, Err(ended.to_owned()));
                    }
                }
            }
            wait = false;
        }
    }

    /// The store has answered for `cell`. Only [`Self::objects_of`] and
    /// [`Self::poll_objects_of`] may have asked for it: then there is nothing to
    /// do but to keep it for the latter and to say what went wrong.
    fn was_read(&mut self, cell: usize, objects: Result<Arc<SceneFile>, String>) {
        if let Err(error) = &objects {
            self.failed(cell, error);
        }
        let is_late = self.late.remove(&cell);
        let chunk = self.reading.remove(&cell);
        if let Some(failed) = self.asked_ahead.get_mut(&cell) {
            *failed = objects.is_err();
            self.plan.cells[cell].file = objects.as_ref().ok().cloned();
        }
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
        let mut orphans = HashSet::new();
        for tree in &self.plan.units[unit].trees {
            let members = &cell.objects[tree.clone()];
            let parent = members[0].parent.as_deref();
            if parent.is_some_and(|parent| world.entity_for(parent).is_none()) {
                orphans.extend(members.iter().map(|object| object.id.clone()));
            }
        }
        if !orphans.is_empty() {
            self.forget_scripts(&orphans);
            self.destroyed.extend(orphans);
            self.far_is_old();
        }
    }

    /// Of a unit that is out: those of `members` that are in the world all the
    /// same, such as a server's copy, made while their layer was off here. The
    /// level's own do not come in: a second one would keep the whole cell out.
    /// What hangs under them does.
    fn there<'a>(&self, world: &World, unit: usize, members: &'a [SceneObject]) -> Vec<&'a str> {
        if self.units[unit] != Presence::Out {
            return Vec::new();
        }
        let ids = members.iter().map(|object| object.id.as_str());
        ids.filter(|id| world.entity_for(id).is_some()).collect()
    }

    /// The objects of `unit` that do not come in: what play destroyed, with
    /// all below it, and everything of a unit that is in the world already.
    pub(super) fn skipped<'a>(&self, unit: usize, members: &'a [SceneObject]) -> HashSet<&'a str> {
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
    pub(super) fn members<'a>(&'a self, unit: usize, cell: &'a SceneFile) -> &'a [SceneObject] {
        match self.changed.get(&unit) {
            Some(changed) => &changed.file.objects,
            None => &cell.objects[self.plan.units[unit].objects()],
        }
    }

    /// The cell's objects that play has not destroyed or kept.
    fn begin_load(&mut self, world: &World, cell: usize) -> Option<Box<Loading>> {
        let all = self.plan.cells[cell].file.clone()?;
        let units = self.plan.cells[cell].units.clone();
        let start = self.plan.units[units.start].objects().start;
        let mut objects: Option<Vec<SceneObject>> = None;
        for unit in units {
            self.forget_orphans(world, unit, &all);
            let range = self.plan.units[unit].objects();
            let members = self.members(unit, &all);
            let mut skipped = self.skipped(unit, members);
            skipped.extend(self.there(world, unit, members));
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
        match LevelHydration::of_part(Arc::clone(&file)) {
            Ok(hydration) => Some(Box::new(Loading { file, hydration })),
            Err(error) => {
                self.failed(cell, &error.to_string());
                None
            }
        }
    }

    fn load(&mut self, world: &mut World, cell: usize, budget: Duration) -> Did {
        let begun = match self.work.remove(&cell) {
            Some(Work::Load(loading)) => Some(loading),
            _ => self.begin_load(world, cell),
        };
        let Some(mut loading) = begun else {
            return Did::Failed;
        };
        match loading.hydration.step(world, budget) {
            Ok(HydrationProgress::More) => Did::More(Work::Load(loading)),
            Ok(HydrationProgress::Done(_)) => {
                self.take_out_destroyed(world, &loading);
                self.watch_shown(world, cell, loading.hydration.spawned());
                self.note_arrived(world, loading.hydration.spawned());
                self.begin_scripts(world, loading.hydration.spawned());
                for unit in self.plan.cells[cell].units.clone() {
                    if self.units[unit] != Presence::Stays {
                        self.units[unit] = Presence::In;
                    }
                }
                self.waiting.retain(|(_, of, _), _| *of != cell);
                Did::Done
            }
            // All of it was to go, and what play destroyed of it is to be
            // forgotten: it is out.
            Err(_) if self.unloads.is_in(self.plan.cells[cell].layer) => {
                despawn(world, loading.hydration.spawned());
                Did::Done
            }
            Err(error) => {
                // What play destroyed since the load began may be what the rest
                // hangs under. The rest comes in without it.
                let gone = loading.spawned();
                let gone = gone.filter(|(_, entity)| !world.is_alive(*entity));
                self.destroyed.extend(gone.map(|(it, _)| it.id.clone()));
                self.far_is_old();
                despawn(world, loading.hydration.spawned());
                let again = self.begin_load(world, cell);
                // Each new start has fewer objects, so it ends.
                let fewer = |again: &Loading| again.file.objects.len() < loading.file.objects.len();
                match again {
                    Some(again) if fewer(&again) => Did::More(Work::Load(again)),
                    _ => {
                        self.failed(cell, &error.to_string());
                        self.take_out_with_layer(world, cell);
                        Did::Failed
                    }
                }
            }
        }
    }

    /// Of a cell that failed to come in, and so never leaves: what stayed of it
    /// goes if its layer was turned off meanwhile.
    fn take_out_with_layer(&mut self, world: &mut World, cell: usize) {
        for unit in self.plan.cells[cell].units.clone() {
            if self.units[unit].outlasts_its_cell() && self.goes_with_layer(cell, unit) {
                self.take_out_late(world, cell, unit);
            }
        }
    }

    /// What was destroyed for good ([`Self::destroy`]) after the load of its
    /// cell had begun came in with the others.
    fn take_out_destroyed(&self, world: &mut World, loading: &Loading) {
        let all = loading.spawned();
        let gone = all.filter(|(object, _)| self.destroyed.contains(&object.id));
        let gone: Vec<Entity> = gone.map(|(_, entity)| entity).collect();
        if !gone.is_empty() {
            despawn(world, &gone);
            pulsar_scene_model::follow_indexes(world);
        }
    }

    fn failed(&self, cell: usize, error: &str) {
        tracing::error!(
            objects = self.plan.cells[cell].objects,
            at = ?self.plan.cells[cell].bounds.centre(),
            "A part of the level could not be streamed in: {error}"
        );
    }

    fn begin_unload(&self, cell: usize) -> Work {
        let of = &self.plan.cells[cell];
        let file = of.file.as_ref();
        let authored = file.map(|file| persisted_components(&file.components));
        Work::Unload {
            unit: of.units.start,
            authored: authored.unwrap_or_default(),
        }
    }

    /// Take one unit out, if it may leave.
    fn unload(&mut self, world: &mut World, cell: usize) -> Did {
        let begun = self.work.remove(&cell);
        let begun = begun.filter(|work| matches!(work, Work::Unload { .. }));
        let work = begun.unwrap_or_else(|| self.begin_unload(cell));
        let Work::Unload { unit, authored } = work else {
            return Did::Failed;
        };
        let end = self.plan.cells[cell].units.end;
        let leaves = match self.units.get(unit) {
            Some(Presence::In) => true,
            Some(Presence::Waits | Presence::Stays) => self.goes_with_layer(cell, unit),
            Some(Presence::Out) | None => false,
        };
        if unit < end && leaves {
            self.units[unit] = self.take_out(world, cell, unit, &authored);
        }
        if unit + 1 >= end {
            return Did::Done;
        }
        Did::More(Work::Unload {
            unit: unit + 1,
            authored,
        })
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
        let forget = self.unloads.forgot(unit);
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
        let destroyed = self.destroyed.len();
        let mut tops = Vec::new();
        let mut all = Vec::with_capacity(trees.len());
        // One that left with its layer is asked for more when it is to leave by
        // distance.
        let mut as_authored = came.as_ref().is_none_or(|came| !came.is_unasked);
        // Nothing but what the level put there, and whole.
        let mut is_whole = true;
        for tree in trees {
            let members = &file.objects[tree.clone()];
            let mut here = Vec::with_capacity(members.len());
            for object in members {
                // One that is here all the same did not come with the cell.
                if self.destroyed.contains(&object.id) {
                    continue;
                }
                match world.entity_for(&object.id) {
                    Some(entity) => here.push((object, entity)),
                    None if forget => {}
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
                && (forget
                    || here.iter().all(|(object, entity)| {
                        let records = component_records_of(authored, object);
                        is_as_authored(world, *entity, object, records, &self.written)
                    }));
            all.push(here);
        }
        if self.destroyed.len() > destroyed {
            self.far_is_old();
        }
        // A layer that is turned off goes, whoever holds what is in it.
        let is_off = !self.is_on(cell);
        if !is_whole || !as_authored && !is_off && !self.changed_leaves {
            self.far_is_old();
            return Presence::Stays;
        }
        let objects: Vec<Entity> = all.iter().flatten().map(|(_, entity)| *entity).collect();
        // What is to be forgotten ends like anything play destroys.
        if !forget && self.has_to_wait(world, &objects, is_off) {
            self.wait(cell, unit, objects);
            return Presence::Waits;
        }
        if !as_authored {
            let range = self.plan.units[unit].objects();
            let members = level.objects[range].to_vec();
            let components = components_of(&level.components, &members);
            let as_level_has_it = part_of(&level, members, components);
            let before = Before {
                level: &level,
                unit: as_level_has_it,
                came_with: authored,
                written: &self.written,
                measuring: self.measuring.remove(&unit),
            };
            let settings = self.plan.settings;
            match super::changed::record(world, &all, before, settings, is_off) {
                Leaving::As(changed) => {
                    self.changed.insert(unit, changed);
                    self.note_changed_looks(unit, &level);
                }
                Leaving::Stays => {
                    self.far_is_old();
                    return Presence::Stays;
                }
                Leaving::Unknown(measuring) => {
                    self.measuring.insert(unit, measuring);
                    self.wait(cell, unit, objects);
                    return Presence::Waits;
                }
            };
            if self.plan.cells[cell].scenery {
                self.changed_scenery.insert(cell);
            }
            // The changes since it was last looked at go with it.
            if let Some(sharing) = &mut self.sharing {
                sharing.touch(unit);
            }
        }
        if tops.is_empty() {
            return Presence::Out;
        }
        if !forget {
            self.put_scripts_away(world, &objects);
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

/// Take `objects`, parents before children, out of the world with all below
/// them.
pub(super) fn despawn(world: &mut World, objects: &[Entity]) {
    for entity in objects.iter().rev() {
        if world.is_alive(*entity) {
            world.despawn_tree(*entity);
        }
    }
}

/// Whether a script holds something of `objects`.
pub(super) fn is_held(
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

/// Whether the objects `here` of a unit are what `records` and the level say.
pub(super) fn are_as_authored(
    world: &World,
    here: &[Vec<(&SceneObject, Entity)>],
    records: &HashMap<String, Vec<ComponentRecord>>,
    written: &Written,
) -> bool {
    here.iter().flatten().all(|(object, entity)| {
        let records = component_records_of(records, object);
        is_as_authored(world, *entity, object, records, written)
    })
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
                    && has_value_of(world, instance, &record, written)
            })
}

/// Whether `instance` still has the value it came in with, which `record` says.
pub(super) fn has_value_of(
    world: &World,
    instance: Entity,
    record: &ComponentRecord,
    written: &Written,
) -> bool {
    !written.contains(instance) || has_authored_value(world, instance, record.clone())
}

/// Whether the value of `instance` is what a load makes of `record`, as far as
/// a level or a save can say it. A system may have written to it and changed
/// nothing of that, or no more than loading does ([`AsLoaded`]).
pub(super) fn has_authored_value(world: &World, instance: Entity, record: ComponentRecord) -> bool {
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

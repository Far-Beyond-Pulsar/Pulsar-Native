//! Cells in and out of the world while the level plays.

use crate::clock::Instant;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use pulsar_scene::format::SceneObject;
use pulsar_scene_model::attachments;
use pulsar_scene_model::components::Name;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::instances::decode_record;
use pulsar_world_registry::{instance_engine_class, value_engine_class};
use std::sync::Arc;

use super::bodies::{Need, Needed};
use super::plan::{part_of, StreamedCells};
use super::written::Written;
use super::{length, StreamingSettings};
use crate::scene::runtime_level::{
    component_records_of, persisted_components, ComponentRecord, HydrationProgress, LevelHydration,
    RuntimeLevelError,
};
use crate::scene::{RenderProps, SceneWorldExt, Transform, TransformValue, Visibility};

/// A cell in the world leaves when every source is this many times its range
/// away, so one at the edge does not come and go.
const LEAVE_BEYOND: f64 = 1.15;
/// A source that moved less than this share of a cell changes nothing.
const NOTICE_MOVES: f64 = 1.0 / 16.0;

/// Whether a unit is in the world.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Presence {
    Out,
    In,
    /// Play changed it, so it is the world's until the level ends.
    Stays,
}

/// The cell being worked on.
enum Work {
    Load {
        cell: usize,
        hydration: Box<LevelHydration>,
    },
    Unload {
        cell: usize,
        /// Its next unit to look at.
        unit: usize,
        /// The components the level gives its objects.
        authored: HashMap<String, Vec<ComponentRecord>>,
    },
}

impl Work {
    fn cell(&self) -> usize {
        match self {
            Self::Load { cell, .. } | Self::Unload { cell, .. } => *cell,
        }
    }
}

/// The cells of the level in the world; see the module doc.
pub struct LevelStreaming {
    plan: StreamedCells,
    /// Which cells are in the world.
    loaded: Vec<bool>,
    units: Vec<Presence>,
    /// Each streaming object's unit.
    unit_of: HashMap<String, usize>,
    /// Objects play took out for good.
    destroyed: HashSet<String>,
    /// The component instances play wrote to.
    written: Written,
    work: Option<Work>,
    /// Where the sources were when everything near them was in and the rest
    /// was out.
    settled_at: Option<Vec<[f64; 3]>>,
    /// What the bodies of the world need.
    needed: Needed,
}

impl LevelStreaming {
    pub fn new(plan: StreamedCells) -> Self {
        let mut unit_of = HashMap::with_capacity(plan.objects());
        for cell in &plan.cells {
            for unit in cell.units.clone() {
                for object in &cell.file.objects[plan.units[unit].objects.clone()] {
                    unit_of.insert(object.id.clone(), unit);
                }
            }
        }
        Self {
            loaded: vec![false; plan.cells.len()],
            units: vec![Presence::Out; plan.units.len()],
            unit_of,
            destroyed: HashSet::new(),
            written: Written::default(),
            work: None,
            settled_at: None,
            needed: Needed::new(&plan),
            plan,
        }
    }

    pub fn settings(&self) -> StreamingSettings {
        self.plan.settings
    }

    /// `(in the world, all)` cells.
    pub fn cells(&self) -> (usize, usize) {
        let loaded = self.loaded.iter().filter(|loaded| **loaded).count();
        (loaded, self.loaded.len())
    }

    /// Whether the object `stable_id` is not in the world because its cell is
    /// out. An object that is absent and not streamed out was destroyed by
    /// play; whoever records what play did (a save) must tell the two apart.
    pub fn is_streamed_out(&self, stable_id: &str) -> bool {
        self.unit_of
            .get(stable_id)
            .is_some_and(|unit| self.units[*unit] == Presence::Out)
            && !self.destroyed.contains(stable_id)
    }

    /// Whether [`Self::step`] has nothing to do for `sources`: they are where
    /// they were when everything near them was in and the rest was out, or
    /// next to it.
    pub fn is_settled(&self, sources: &[[f64; 3]]) -> bool {
        let notice = self.plan.settings.cell_size * NOTICE_MOVES;
        let near = |(was, now): (&[f64; 3], &[f64; 3])| {
            length([0, 1, 2].map(|axis| was[axis] - now[axis])) <= notice
        };
        let there =
            |at: &Vec<[f64; 3]>| at.len() == sources.len() && at.iter().zip(sources).all(near);
        self.work.is_none() && (sources.is_empty() || self.settled_at.as_ref().is_some_and(there))
    }

    /// Read which component values play wrote. For a tick that does not
    /// [`step`](Self::step): what is not read in time makes every instance of
    /// its class be compared when its cell leaves.
    pub fn follow(&mut self, world: &World) {
        self.written.follow(world);
    }

    /// Look at where the bodies of `world` are and go
    /// ([`super::StreamingBodiesRegistration`]): the solid cells there are
    /// wanted like those near a source, and before them. Call it before
    /// [`Self::is_settled`] and [`Self::step`].
    pub fn follow_bodies(&mut self, world: &World) {
        if self.needed.follow(world, &self.plan, &self.loaded) {
            self.settled_at = None;
        }
    }

    /// Bring in, whatever it takes, the solid cells a body may touch before
    /// the next tick's have come in. [`Self::step`] brings them in ahead of
    /// that, so there is work here only for what appeared, was put somewhere
    /// else or is faster than the budget.
    pub fn secure_bodies(&mut self, world: &mut World) {
        let now = self.needed.now();
        if now.iter().all(|cell| self.is_in(*cell)) {
            return;
        }
        // What play wrote so far is play's; what comes in here is not.
        self.written.follow(world);
        for cell in now {
            if self.work.as_ref().is_some_and(|work| work.cell() == cell) {
                let work = self.work.take();
                self.finish(world, work);
            }
            if !self.loaded[cell] {
                profiling::profile_scope!("level_streaming::secure");
                self.loaded[cell] = true;
                let work = self.begin_load(world, cell);
                self.finish(world, work);
            }
        }
        self.written.skip(world);
    }

    /// Whether `cell` is in the world and not on its way in or out.
    fn is_in(&self, cell: usize) -> bool {
        self.loaded[cell] && self.work.as_ref().is_none_or(|work| work.cell() != cell)
    }

    fn finish(&mut self, world: &mut World, mut work: Option<Work>) {
        while let Some(at) = work {
            work = self.advance(world, at, Duration::MAX);
        }
    }

    fn advance(&mut self, world: &mut World, work: Work, budget: Duration) -> Option<Work> {
        match work {
            Work::Load { cell, hydration } => self.load(world, cell, hydration, budget),
            Work::Unload {
                cell,
                unit,
                authored,
            } => self.unload(world, cell, unit, authored),
        }
    }

    /// Bring in what is near `sources` and take out what is far, until
    /// `budget` is spent (at least one step of work). `true` when nothing is
    /// left to do for where the sources are.
    pub fn step(&mut self, world: &mut World, sources: &[[f64; 3]], budget: Duration) -> bool {
        profiling::profile_scope!("level_streaming::step");
        let started = Instant::now();
        self.written.follow(world);
        let settled = self.work_until(world, sources, started, budget);
        self.written.skip(world);
        settled
    }

    fn work_until(
        &mut self,
        world: &mut World,
        sources: &[[f64; 3]],
        started: Instant,
        budget: Duration,
    ) -> bool {
        loop {
            let Some(work) = self.work.take().or_else(|| self.next_work(world, sources)) else {
                return true;
            };
            let left = budget.saturating_sub(started.elapsed());
            self.work = self.advance(world, work, left);
            if started.elapsed() >= budget {
                return false;
            }
        }
    }

    /// A cell a body needs, the nearest that is wanted and out, or else the
    /// furthest that is in and not wanted.
    fn next_work(&mut self, world: &World, sources: &[[f64; 3]]) -> Option<Work> {
        if self.is_settled(sources) {
            return None;
        }
        self.settled_at = None;
        profiling::profile_scope!("level_streaming::search");
        let mut nearest = (1.0, None);
        let mut furthest = (LEAVE_BEYOND, None);
        for (index, cell) in self.plan.cells.iter().enumerate() {
            // In units of the cell's own range: a large cell's 500 m is as
            // near as a small one's 250 m.
            let distance = sources
                .iter()
                .map(|source| cell.bounds.distance_to(*source) / cell.range)
                .fold(f64::INFINITY, f64::min);
            let needed = self.needed.of(index);
            if !self.loaded[index] {
                let distance = match needed {
                    Some(Need::Now) => -2.0,
                    Some(Need::Soon) => -1.0,
                    Some(Need::Stay) | None => distance,
                };
                if distance <= nearest.0 {
                    nearest = (distance, Some(index));
                }
            } else if needed.is_none() && distance > furthest.0 {
                furthest = (distance, Some(index));
            }
        }
        if let Some(cell) = nearest.1 {
            // Out of the search whatever comes of it: a cell that fails is
            // not tried every tick.
            self.loaded[cell] = true;
            return self.begin_load(world, cell);
        }
        if let Some(cell) = furthest.1 {
            let of = &self.plan.cells[cell];
            return Some(Work::Unload {
                cell,
                unit: of.units.start,
                authored: persisted_components(&of.file.components),
            });
        }
        self.settled_at = Some(sources.to_vec());
        None
    }

    /// The cell's objects that play has not destroyed or kept.
    fn begin_load(&mut self, world: &World, cell: usize) -> Option<Work> {
        let of = &self.plan.cells[cell];
        let mut objects: Option<Vec<SceneObject>> = None;
        for unit in of.units.clone() {
            let range = self.plan.units[unit].objects.clone();
            let members = &of.file.objects[range.clone()];
            // The object it hangs under went, and everything below with it.
            let orphan = members[0]
                .parent
                .as_deref()
                .is_some_and(|parent| world.entity_for(parent).is_none());
            if orphan && self.units[unit] == Presence::Out {
                self.destroyed
                    .extend(members.iter().map(|object| object.id.clone()));
            }
            let mut skipped: HashSet<&str> = HashSet::new();
            for object in members {
                let under_skipped = object
                    .parent
                    .as_deref()
                    .is_some_and(|parent| skipped.contains(parent));
                if under_skipped
                    || self.units[unit] == Presence::Stays
                    || self.destroyed.contains(&object.id)
                {
                    skipped.insert(&object.id);
                }
            }
            if !skipped.is_empty() && objects.is_none() {
                objects = Some(of.file.objects[of_start(of, &self.plan)..range.start].to_vec());
            }
            if let Some(objects) = &mut objects {
                let kept = members
                    .iter()
                    .filter(|object| !skipped.contains(object.id.as_str()));
                objects.extend(kept.cloned());
            }
        }
        let file = match objects {
            None => Arc::clone(&of.file),
            Some(objects) => {
                let components = of.file.components.clone();
                Arc::new(part_of(&of.file, objects, components))
            }
        };
        match LevelHydration::of_part(file) {
            Ok(hydration) => Some(Work::Load {
                cell,
                hydration: Box::new(hydration),
            }),
            Err(error) => {
                self.failed(cell, &error);
                None
            }
        }
    }

    fn load(
        &mut self,
        world: &mut World,
        cell: usize,
        mut hydration: Box<LevelHydration>,
        budget: Duration,
    ) -> Option<Work> {
        match hydration.step(world, budget) {
            Ok(HydrationProgress::More) => Some(Work::Load { cell, hydration }),
            Ok(HydrationProgress::Done(_)) => {
                for unit in self.plan.cells[cell].units.clone() {
                    if self.units[unit] == Presence::Out {
                        self.units[unit] = Presence::In;
                    }
                }
                None
            }
            Err(error) => {
                for entity in hydration.spawned().iter().rev() {
                    world.despawn_tree(*entity);
                }
                self.failed(cell, &error);
                None
            }
        }
    }

    fn failed(&self, cell: usize, error: &RuntimeLevelError) {
        tracing::error!(
            objects = self.plan.cells[cell].file.objects.len(),
            at = ?self.plan.cells[cell].bounds.centre(),
            "A part of the level could not be streamed in: {error}"
        );
    }

    /// Take one unit out, if it is as the level has it.
    fn unload(
        &mut self,
        world: &mut World,
        cell: usize,
        unit: usize,
        authored: HashMap<String, Vec<ComponentRecord>>,
    ) -> Option<Work> {
        if unit >= self.plan.cells[cell].units.end {
            self.loaded[cell] = false;
            return None;
        }
        if self.units[unit] == Presence::In {
            self.units[unit] = self.take_out(world, cell, unit, &authored);
        }
        Some(Work::Unload {
            cell,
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
        let file = &self.plan.cells[cell].file;
        let members = &file.objects[self.plan.units[unit].objects.clone()];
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
            return Presence::Out;
        };
        let as_authored = top.id == members[0].id
            && world.descendants_of(Some(entity)).len() + 1 == here.len()
            && here.iter().all(|(object, entity)| {
                let records = component_records_of(authored, object);
                is_as_authored(world, *entity, object, records, &self.written)
            });
        if !as_authored {
            return Presence::Stays;
        }
        world.despawn_tree(entity);
        Presence::Out
    }
}

fn of_start(cell: &super::plan::Cell, plan: &StreamedCells) -> usize {
    plan.units[cell.units.start].objects.start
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
/// nothing of that.
fn has_authored_value(world: &World, instance: Entity, record: ComponentRecord) -> bool {
    profiling::profile_scope!("level_streaming::compare_value");
    let record = record.into_instance();
    let now = instance_engine_class(world, instance).and_then(|value| value.to_json().ok());
    let authored = decode_record(&record).ok().flatten().and_then(|value| {
        value_engine_class(&record.class_name, value.as_ref())?
            .to_json()
            .ok()
    });
    now.is_some() && now == authored
}

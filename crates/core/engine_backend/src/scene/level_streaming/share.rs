//! What play changed here, for the same level on another machine.
//!
//! Each machine of a session streams its own copy of the level, and a server
//! replicates only what a designer says. The rest is scenery: a player would
//! not see that a script on the server opened a gate or moved a stone. So the
//! server says what became of each unit that play changed, with everything it
//! has now ([`UnitNow`]), and the other machine takes it over ([`super::heard`]).
//!
//! Only the newest of a unit counts. Who missed the ones before needs just that
//! one, so it is the same for a player who comes late, is slow or was far away.
//!
//! What counts as changed is what a unit is written down for when it leaves
//! ([`super::changed`]). A unit is looked at when something in it was written,
//! so one that nobody touches costs nothing.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::task::Poll;

use pulsar_scene::format::{SceneFile, SceneObject};
use pulsar_scenedb::{Entity, World};
use serde::{Deserialize, Serialize};

use super::changed::{as_left, Before, Leaving};
use super::plan::{components_of, part_of};
use super::run::{are_as_authored, Presence};
use super::LevelStreaming;
use crate::scene::runtime_level::persisted_components;
use crate::scene::SceneWorldExt as _;

/// From how much further than its cell comes in a unit is told of: it should be
/// known before it is seen, also where scenery is seen from furthest. A guess.
const TOLD_EARLY: f64 = 2.0;

/// All of a unit that play changed, as it is now.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UnitNow {
    /// Its objects that are there, tree after tree, parents before children. Play
    /// destroyed the others.
    #[serde(with = "super::store::part")]
    pub(super) file: SceneFile,
    /// How many of them each of its trees has.
    pub(super) trees: Vec<usize>,
    /// It is not where its cell is any more: it stays in the world.
    pub(super) is_far: bool,
}

/// What became of a unit, for the other machines.
#[derive(Clone, Debug)]
pub struct Shared {
    /// The unit, by its first object in the level.
    pub unit: String,
    /// `None`: it is as the level has it again.
    pub now: Option<UnitNow>,
    /// Who needs it: whoever is this close to this place in the world. `None`
    /// for everyone, as for what is on something that moves.
    pub near: Option<([f64; 3], f64)>,
}

/// What is known of the units that are shared.
pub(super) struct Sharing {
    /// The units to look at.
    touched: BTreeSet<usize>,
    /// Those the others were told of.
    told: HashSet<usize>,
    /// The unit of each object that is in the world. An object that is gone
    /// has no name to find it by.
    units: HashMap<Entity, usize>,
}

impl Sharing {
    /// `unit` changed, or may have.
    pub(super) fn touch(&mut self, unit: usize) {
        self.touched.insert(unit);
    }

    pub(super) fn came(&mut self, object: Entity, unit: usize) {
        self.units.insert(object, unit);
    }
}

/// How a unit is, next to the level.
enum Looked {
    Same,
    Changed(Box<UnitNow>),
    /// It cannot be written down, or not now.
    Unknown,
}

impl LevelStreaming {
    /// What became of the units that play changed since the last call, at most
    /// `most` of them: the others come with the next calls. With `anew` nothing
    /// that was said before counts. `is_told_of` says of an object whether the
    /// others hear of it in another way.
    ///
    /// The first call looks at the whole level. Each unit that was written to is
    /// compared with the level. It never waits for the disk: a unit whose cell
    /// has to be read comes with a later call.
    pub fn share(
        &mut self,
        world: &World,
        anew: bool,
        most: usize,
        is_told_of: &dyn Fn(&str) -> bool,
    ) -> Vec<Shared> {
        profiling::profile_scope!("level_streaming::share");
        self.follow_unloads(world);
        self.written.follow(world);
        let mut sharing = match self.sharing.take() {
            Some(sharing) => sharing,
            None => self.begin_sharing(world),
        };
        if anew {
            sharing.touched.extend(sharing.told.drain());
        }
        for object in self.written.take_objects(world) {
            sharing.touched.extend(sharing.units.get(&object).copied());
            if !world.is_alive(object) {
                sharing.units.remove(&object);
            }
        }
        if self.written.take_overflow() {
            sharing.touched.extend(sharing.units.values().copied());
        }
        let mut news = Vec::new();
        let mut later = Vec::new();
        for _ in 0..most {
            let Some(unit) = sharing.touched.pop_first() else {
                break;
            };
            let Some(cell) = self.cell_with(unit) else {
                continue;
            };
            if self.work.contains_key(&cell) || self.unloads.has(unit) {
                // Half of it may be here.
                later.push(unit);
                continue;
            }
            let level = match self.poll_objects_of(cell) {
                Poll::Ready(Some(level)) => level,
                // Its error is logged.
                Poll::Ready(None) => continue,
                Poll::Pending => {
                    later.push(unit);
                    continue;
                }
            };
            let now = match self.look_at(world, &level, unit, is_told_of) {
                Looked::Same if sharing.told.remove(&unit) => None,
                Looked::Same | Looked::Unknown => continue,
                Looked::Changed(now) => {
                    sharing.told.insert(unit);
                    Some(*now)
                }
            };
            let Some(name) = self.name_of(&level, unit) else {
                continue;
            };
            let near = self.told_from(cell, now.as_ref());
            news.push(Shared {
                unit: name,
                now,
                near,
            });
        }
        sharing.touched.extend(later);
        self.sharing = Some(sharing);
        news
    }

    /// Whether the last [`Self::share`] left units for the next one.
    pub fn has_more_to_share(&self) -> bool {
        let sharing = self.sharing.as_ref();
        sharing.is_some_and(|sharing| !sharing.touched.is_empty())
    }

    /// Everything that is not as the level has it, or may not be.
    fn begin_sharing(&mut self, world: &World) -> Sharing {
        self.written.follow_objects(world);
        let mut sharing = Sharing {
            touched: self.saved_units.iter().copied().collect(),
            told: HashSet::new(),
            units: HashMap::new(),
        };
        for (id, unit) in &self.plan.unit_of {
            if let Some(object) = world.entity_for(id) {
                sharing.came(object, *unit);
            }
            if self.units[*unit] != Presence::Out {
                sharing.touch(*unit);
            }
        }
        sharing.touched.extend(self.changed.keys());
        let destroyed = self.destroyed.iter();
        let destroyed = destroyed.filter_map(|id| self.plan.unit_of.get(id));
        sharing.touched.extend(destroyed);
        sharing
    }

    /// `objects` of the level came in.
    pub(super) fn note_arrived(&mut self, world: &World, objects: &[Entity]) {
        let Some(sharing) = &mut self.sharing else {
            return;
        };
        for object in objects {
            let id = world.stable_id_of(*object);
            if let Some(unit) = id.and_then(|id| self.plan.unit_of.get(id)) {
                sharing.came(*object, *unit);
            }
        }
    }

    fn name_of(&self, level: &SceneFile, unit: usize) -> Option<String> {
        let first = self.plan.units[unit].objects().start;
        Some(level.objects.get(first)?.id.clone())
    }

    /// Who needs to know of a unit of `cell` that is as `now` says.
    fn told_from(&self, cell: usize, now: Option<&UnitNow>) -> Option<([f64; 3], f64)> {
        let of = &self.plan.cells[cell];
        if of.frame != 0 || now.is_none_or(|now| now.is_far) {
            return None;
        }
        let range = self.plan.settings.load_range * f64::from(of.place.0).exp2();
        let around = of.bounds;
        Some((
            around.centre(),
            around.diagonal() * 0.5 + range.max(self.plan.settings.load_range) * TOLD_EARLY,
        ))
    }

    fn look_at(
        &self,
        world: &World,
        level: &SceneFile,
        unit: usize,
        is_told_of: &dyn Fn(&str) -> bool,
    ) -> Looked {
        let members = level.objects[self.plan.units[unit].objects()].to_vec();
        if members.iter().any(|object| is_told_of(&object.id)) {
            return Looked::Unknown;
        }
        let components = components_of(&level.components, &members);
        let authored = part_of(level, members, components);
        match self.units[unit] {
            Presence::Out => self.left(unit, &authored),
            _ => self.here(world, unit, &authored),
        }
    }

    /// `unit`, which is out, as it will come in.
    fn left(&self, unit: usize, authored: &SceneFile) -> Looked {
        let changed = self.changed.get(&unit);
        let (file, trees) = match changed {
            Some(changed) => (&*changed.file, changed.trees.clone()),
            None => (authored, self.plan.units[unit].trees_from_zero()),
        };
        let skipped = self.skipped(unit, &file.objects);
        let is_there = |object: &&SceneObject| !skipped.contains(object.id.as_str());
        let kept = trees.iter().map(|tree| {
            let members = file.objects[tree.clone()].iter();
            members.filter(is_there).cloned().collect::<Vec<_>>()
        });
        let kept: Vec<Vec<SceneObject>> = kept.collect();
        let trees = kept.iter().map(Vec::len).collect();
        let objects = kept.concat();
        let is_whole = objects.len() == authored.objects.len();
        if changed.is_none() && is_whole && !self.saved_units.contains(&unit) {
            return Looked::Same;
        }
        let components = components_of(&file.components, &objects);
        Looked::Changed(Box::new(UnitNow {
            file: part_of(file, objects, components),
            trees,
            is_far: false,
        }))
    }

    /// `unit`, which is in the world.
    fn here(&self, world: &World, unit: usize, authored: &SceneFile) -> Looked {
        let came = self.changed.get(&unit);
        let (file, trees) = match came {
            Some(came) => (&*came.file, came.trees.clone()),
            None => (authored, self.plan.units[unit].trees_from_zero()),
        };
        let mut here = Vec::with_capacity(trees.len());
        for tree in trees {
            let members = &file.objects[tree];
            let there = members.iter();
            let there = there.filter(|object| !self.destroyed.contains(&object.id));
            let there = there.filter_map(|it| Some((it, world.entity_for(&it.id)?)));
            let there: Vec<(&SceneObject, Entity)> = there.collect();
            if let Some((top, entity)) = there.first() {
                let is_whole = top.id == members[0].id
                    && world.descendants_of(Some(*entity)).len() + 1 == there.len();
                if !is_whole {
                    return Looked::Unknown;
                }
            }
            here.push(there);
        }
        let is_all_here = here.iter().map(Vec::len).sum::<usize>() == authored.objects.len();
        let records = persisted_components(&authored.components);
        if came.is_none()
            && is_all_here
            && !self.saved_units.contains(&unit)
            && are_as_authored(world, &here, &records, &self.written)
        {
            return Looked::Same;
        }
        let came_with = persisted_components(&file.components);
        let before = Before {
            level: authored,
            unit: authored.clone(),
            came_with: &came_with,
            written: &self.written,
            measuring: None,
        };
        match as_left(world, &here, before, self.plan.settings) {
            (Leaving::As(now), is_far) => {
                let trees = now.trees.iter().map(ExactSizeIterator::len).collect();
                Looked::Changed(Box::new(UnitNow {
                    file: (*now.file).clone(),
                    trees,
                    is_far,
                }))
            }
            _ => Looked::Unknown,
        }
    }
}

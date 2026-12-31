//! What a stand-in does not show of the objects it was made of: those that play
//! destroyed or changed, and those that stay in the world and are seen as
//! themselves.
//!
//! A stand-in knows an object by its number in it ([`super::FarSquare::objects`]).
//! An object is in the square of its own size and in all above that one, so what
//! play does to it concerns one square of each size. Which objects are gone is
//! looked up only when play did something, and only the squares it concerns are
//! made anew.
//!
//! Where a changed object went is not shown from far away: only that it is not
//! there any more.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use pulsar_scene::format::{SceneFile, SceneObject};
use pulsar_scenedb::stream::ChunkId;
use pulsar_scenedb::World;
use pulsar_world_registry::instances::decode_record;
use pulsar_world_registry::value_engine_class;
use serde_json::Value;

use super::super::plan::StreamedCells;
use super::super::run::Presence;
use super::super::LevelStreaming;
use super::{parent_of, Far, FarSquares};
use crate::scene::runtime_level::{component_records_of, persisted_components, ComponentRecord};
use crate::scene::{SceneWorldExt, Transform, TransformValue, Visibility};

/// How many cells that may soon be shown by a stand-in are looked at in a step.
const LOOKED_AT_ONCE: usize = 4;

/// The numbers of objects in a square.
pub(super) type Numbers = Arc<BTreeSet<u32>>;

/// Which objects are gone, of one level.
#[derive(Default)]
pub(in super::super) struct Gone {
    /// The square of its own size that an object is in, and its number there.
    number_of: HashMap<String, (ChunkId, u32)>,
    /// Those of [`Self::number_of`] and of what is above them that are directly
    /// under an object.
    under: HashMap<String, Vec<String>>,
    /// The numbered objects of each unit.
    of_unit: HashMap<usize, Vec<String>>,
    /// The number that the first object of a square has in the one above it.
    first: HashMap<ChunkId, u32>,
    /// As [`FarSquares::classes`].
    classes: HashSet<String>,
    /// Those that the level has in no cell: a saved game was without them, or has
    /// them where they always are in the world.
    never: Vec<String>,
    /// Of the units that play changed, by unit, the objects that look different.
    changed: HashMap<usize, Vec<String>>,
    /// Of the cells in the world that a stand-in may take over from, the objects
    /// that it must not show, by cell.
    leaving: HashMap<usize, Vec<String>>,
    /// The last cell that was looked at for that.
    looked: usize,
    is_old: bool,
    of: HashMap<ChunkId, Numbers>,
}

impl Gone {
    /// `ids` are the squares of `all` that the level has here.
    pub(super) fn new(plan: &StreamedCells, all: &FarSquares, ids: &[Option<ChunkId>]) -> Self {
        let mut gone = Self {
            classes: all.classes.iter().cloned().collect(),
            is_old: true,
            ..Self::default()
        };
        for (square, id) in all.squares.iter().zip(ids) {
            let Some(id) = id else {
                continue;
            };
            gone.first.insert(*id, square.first);
            for (number, object) in square.objects.iter().enumerate() {
                match plan.unit_of.get(object) {
                    Some(unit) => {
                        let of_unit = gone.of_unit.entry(*unit).or_default();
                        of_unit.push(object.clone());
                    }
                    None => gone.never.push(object.clone()),
                }
                let number = (*id, number as u32);
                gone.number_of.insert(object.clone(), number);
            }
        }
        for (object, parent) in &all.parents {
            let under = gone.under.entry(parent.clone()).or_default();
            under.push(object.clone());
        }
        gone
    }

    /// What is gone of `square`.
    pub(super) fn of(&self, square: ChunkId) -> Numbers {
        self.of.get(&square).cloned().unwrap_or_default()
    }

    /// Whether anything of `object` is in a stand-in.
    fn concerns(&self, object: &str) -> bool {
        self.number_of.contains_key(object) || self.under.contains_key(object)
    }

    /// Add the number of `object`, and of all below it, to the squares they are in.
    fn add(&self, object: &str, out: &mut HashMap<ChunkId, BTreeSet<u32>>) {
        let mut next = vec![object];
        while let Some(object) = next.pop() {
            next.extend(
                self.under
                    .get(object)
                    .into_iter()
                    .flatten()
                    .map(String::as_str),
            );
            let Some((mut square, mut number)) = self.number_of.get(object).copied() else {
                continue;
            };
            while out.entry(square).or_default().insert(number) {
                let above = parent_of(square);
                if !self.first.contains_key(&above) {
                    break;
                }
                number += self.first[&square];
                square = above;
            }
        }
    }
}

impl LevelStreaming {
    /// Play did something to objects that a stand-in may show.
    pub(in super::super) fn far_is_old(&mut self) {
        if let Some(far) = &mut self.far {
            far.gone.is_old = true;
        }
    }

    /// `unit` left as [`Self::changed`] has it: note what of it looks different
    /// from `level`, the file of its cell.
    pub(in super::super) fn note_changed_looks(&mut self, unit: usize, level: &SceneFile) {
        let (Some(far), Some(changed)) = (&mut self.far, self.changed.get(&unit)) else {
            return;
        };
        let members = &level.objects[self.plan.units[unit].objects()];
        let concerned = members.iter().filter(|it| far.gone.concerns(&it.id));
        let before = persisted_components(&level.components);
        let after = persisted_components(&changed.file.components);
        let now = changed.file.objects.iter();
        let now: HashMap<&str, &SceneObject> = now.map(|it| (it.id.as_str(), it)).collect();
        let classes = &far.gone.classes;
        let differs = |object: &&SceneObject| {
            now.get(object.id.as_str()).is_none_or(|now| {
                place_of(object) != place_of(now)
                    || object.visible != now.visible
                    || object.parent != now.parent
                    || !are_equal(
                        component_records_of(&before, object),
                        component_records_of(&after, now),
                        classes,
                    )
            })
        };
        let differ = concerned.filter(differs).map(|it| it.id.clone());
        let differ = differ.collect();
        far.gone.changed.insert(unit, differ);
        far.gone.is_old = true;
    }

    /// Bring what is known of the objects that are gone up to date.
    pub(super) fn look_at_gone(&self, world: &World, far: &mut Far) {
        self.look_at_leaving(world, far);
        if !std::mem::take(&mut far.gone.is_old) {
            return;
        }
        profiling::profile_scope!("level_streaming::look_at_gone");
        let gone = &mut far.gone;
        gone.changed
            .retain(|unit, _| self.changed.contains_key(unit));
        let stays = gone.of_unit.iter();
        let stays = stays.filter(|(unit, _)| self.units[**unit] == Presence::Stays);
        let objects = (self.destroyed.iter())
            .chain(&gone.never)
            .chain(gone.changed.values().flatten())
            .chain(gone.leaving.values().flatten())
            .chain(stays.flat_map(|(_, objects)| objects));
        let mut of: HashMap<ChunkId, BTreeSet<u32>> = HashMap::new();
        for object in objects {
            gone.add(object, &mut of);
        }
        gone.of = of
            .into_iter()
            .map(|(square, numbers)| (square, Arc::new(numbers)))
            .collect();
    }

    /// See which objects are not as the level has them any more in the cells that
    /// a stand-in is about to take over from: it is to be there without them
    /// before it is shown. A few cells at a time.
    fn look_at_leaving(&self, world: &World, far: &mut Far) {
        let is_here = |cell: &usize| {
            self.is_in(*cell) || far.held.contains(cell) || self.work.contains_key(cell)
        };
        far.gone.leaving.retain(|cell, _| is_here(cell));
        let cells = far.cells_with_stand_in();
        let is_whole = |cell: &usize| is_here(cell) && !self.work.contains_key(cell);
        let mut cells: BTreeSet<usize> = cells.filter(is_whole).collect();
        let next = cells.split_off(&(far.gone.looked + 1));
        for cell in next.into_iter().chain(cells).take(LOOKED_AT_ONCE) {
            let gone = &mut far.gone;
            gone.looked = cell;
            let objects = self.not_as_authored(world, cell, gone);
            if gone.leaving.get(&cell).map_or(&[][..], Vec::as_slice) != objects {
                gone.is_old = true;
                gone.leaving.insert(cell, objects);
            }
        }
    }

    /// The objects of `cell`, which is in the world, that are not there or that
    /// are somewhere else than the level has them.
    fn not_as_authored(&self, world: &World, cell: usize, gone: &Gone) -> Vec<String> {
        let Some(level) = &self.plan.cells[cell].file else {
            return Vec::new();
        };
        let units = self.plan.cells[cell].units.clone();
        let units = units.filter(|unit| self.units[*unit] == Presence::In);
        let objects = units.flat_map(|unit| &level.objects[self.plan.units[unit].objects()]);
        let is_other = |object: &&SceneObject| {
            world.entity_for(&object.id).is_none_or(|entity| {
                let at = world.get::<Transform>(entity).map(|it| it.load());
                let visible = world.get::<Visibility>(entity).map(|it| it.visible);
                at != Some(place_of(object)) || visible != Some(object.visible)
            })
        };
        let objects = objects.filter(|it| gone.concerns(&it.id)).filter(is_other);
        objects.map(|it| it.id.clone()).collect()
    }
}

fn place_of(object: &SceneObject) -> TransformValue {
    TransformValue {
        position: object.world_position(),
        rotation: object.world_rotation(),
        scale: object.world_scale(),
    }
}

/// Whether the components of `classes` are the same.
fn are_equal(
    before: Vec<ComponentRecord>,
    after: Vec<ComponentRecord>,
    classes: &HashSet<String>,
) -> bool {
    let shown = |records: Vec<ComponentRecord>| {
        let shown = records.into_iter();
        let shown = shown.filter(|it| it.enabled && classes.contains(&it.class_name));
        shown.collect::<Vec<_>>()
    };
    let (before, after) = (shown(before), shown(after));
    before.len() == after.len()
        && before.into_iter().zip(after).all(|(before, after)| {
            before.class_name == after.class_name
                && (before.data == after.data || whole_value(before) == whole_value(after))
        })
}

/// The value of a component with every field, also those its record leaves out.
fn whole_value(record: ComponentRecord) -> Option<Value> {
    let record = record.into_instance();
    let value = decode_record(&record).ok()??;
    let class = value_engine_class(&record.class_name, value.as_ref())?;
    class.to_json().ok()
}

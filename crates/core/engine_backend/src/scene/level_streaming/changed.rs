//! Units that play changed, while they are out.
//!
//! What a unit has when it leaves is written down as its part of a level: its
//! objects with the places, names and component values they have now. It comes
//! back from that instead of from the level's file, and a save compares it with
//! the level as it does the objects in the world ([`ChangedPart`]).
//!
//! Only a unit of which that is all there is to know may leave: everything in
//! it is of classes that stream, it is about where the level has it, and nothing
//! else was put into it ([`LevelStreaming::let_changed_leave`]). Any other stays
//! until the level ends or its layer is turned off. That takes a unit out
//! wherever it is and whoever holds it; only one that is not whole stays.
//!
//! How far a unit goes may have to be read from files, and a tick reads none.
//! What the level's split read counts for every component that still has its
//! value. Another one is measured in the background ([`super::measured`]), and
//! the unit stays until that is done. One that changes before every look stays
//! as long as it does.
//!
//! A unit that a script holds something of stays too, changed or not, until no
//! script does ([`LevelStreaming::ask_what_is_held`]).

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use pulsar_scene::format::{SceneFile, SceneObject, SceneTransform};
use pulsar_scene_model::ComponentInstance;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::component_id_for_class;
use pulsar_world_registry::instances::component_records;
use serde_json::{json, Value};

use super::measured::{reach_assets, Measuring, REACH_KEY};
use super::plan::{
    decoded, measure, own_reaches, part_of, reach_of, StreamingSettings, Tree, BUILT_KEY,
};
use super::run::has_value_of;
use super::written::Written;
use super::{Box3, HowFar, LevelStreaming, ReachAssets};
use crate::scene::runtime_level::{
    component_records_of, persisted_components, records_in, ComponentRecord,
};
use crate::scene::{attachments, Name, RenderProps, SceneWorldExt as _, Transform, Visibility};

/// How far a changed unit may be outside its place in the level and still
/// leave, in smallest cells. A guess: from further away, its cell would come in
/// too late.
const MOVED_AT_MOST: f64 = 0.25;

/// What scripts hold now: objects and component instances.
pub(super) type Held = Box<dyn FnMut(&World) -> HashSet<Entity> + Send>;

/// One unit as it was when it left.
#[derive(Clone)]
pub(super) struct Changed {
    pub(super) file: Arc<SceneFile>,
    /// As [`super::plan::Unit::trees`], in `file`.
    pub(super) trees: Vec<Range<usize>>,
    /// It left with its layer, so no one asked whether it may leave by distance.
    pub(super) is_unasked: bool,
}

/// Objects of the level that play changed and that are out.
pub struct ChangedPart(Arc<SceneFile>);

impl ChangedPart {
    /// Each object with its components, as they were when they left.
    pub fn objects(&self) -> impl Iterator<Item = (&SceneObject, Vec<ComponentInstance>)> {
        let components = persisted_components(&self.0.components);
        self.0.objects.iter().map(move |object| {
            let records = component_records_of(&components, object).into_iter();
            (
                object,
                records.map(ComponentRecord::into_instance).collect(),
            )
        })
    }
}

impl LevelStreaming {
    /// Let units that play changed leave the world and come back as they were.
    /// Without this they stay.
    pub fn let_changed_leave(&mut self) {
        self.changed_leaves = true;
    }

    /// `held` says what scripts refer to, which stays in the world while they
    /// do. It is asked at most once in a step, and only when something is to
    /// leave. Without this nothing is held.
    pub fn ask_what_is_held(
        &mut self,
        held: impl FnMut(&World) -> HashSet<Entity> + Send + 'static,
    ) {
        self.held = Some(Box::new(held));
    }

    /// Whether play changed the unit of the object `stable_id`, and it has been
    /// out since.
    pub fn has_come_back_changed(&self, stable_id: &str) -> bool {
        let unit = self.plan.unit_of.get(stable_id);
        unit.is_some_and(|unit| self.changed.contains_key(unit))
    }

    /// What play changed and is out now.
    pub fn changed_out(&self) -> Vec<ChangedPart> {
        let mut units: Vec<usize> = self.changed.keys().copied().collect();
        units.sort_unstable();
        units.retain(|unit| self.units[*unit] == super::run::Presence::Out);
        let part = |unit| ChangedPart(Arc::clone(&self.changed[&unit].file));
        units.into_iter().map(part).collect()
    }
}

/// What becomes of a unit that play changed.
pub(super) enum Leaving {
    /// It may leave, and this is what it was.
    As(Changed),
    /// It has to stay; see the module doc.
    Stays,
    /// It is not known yet how far it goes: it stays until this is.
    Unknown(Measuring),
}

/// What the level has of a unit, and what is known of it since.
pub(super) struct Before<'a> {
    pub(super) level: &'a SceneFile,
    /// The unit as `level` has it.
    pub(super) unit: SceneFile,
    /// Its components as they came in, which play may have changed before.
    pub(super) came_with: &'a HashMap<String, Vec<ComponentRecord>>,
    pub(super) written: &'a Written,
    /// What was measured of it since its cell left.
    pub(super) measuring: Option<Measuring>,
}

/// The objects `here` of each tree of a unit, as they are in `world`. With
/// `from_anywhere` it need not be near where the level has it, nor does anyone
/// ask how far it goes. That is for a layer that is turned off: it takes its
/// units out wherever they are.
pub(super) fn record(
    world: &World,
    here: &[Vec<(&SceneObject, Entity)>],
    before: Before,
    settings: StreamingSettings,
    from_anywhere: bool,
) -> Leaving {
    profiling::profile_scope!("level_streaming::record_changed");
    let from_files = reach_assets();
    let mut objects = Vec::new();
    let mut components = serde_json::Map::new();
    let mut trees = Vec::with_capacity(here.len());
    // The components of which only files say how far they go now.
    let mut missing: Vec<(String, usize)> = Vec::new();
    for tree in here {
        let start = objects.len();
        for (object, entity) in tree {
            let parent = world.parent_of(*entity);
            let parent = parent.and_then(|parent| world.stable_id_of(parent));
            if parent != object.parent.as_deref() {
                return Leaving::Stays;
            }
            let Some(now) = as_it_is(world, *entity, object) else {
                return Leaving::Stays;
            };
            objects.push(now);
            let records = component_records(world, *entity);
            let instances = attachments::instances(world, *entity);
            // One that has no record would be lost.
            if records.len() != instances.len() {
                return Leaving::Stays;
            }
            let came_with = component_records_of(before.came_with, object);
            let mut came_with = came_with.into_iter();
            let all = records.into_iter().zip(instances).enumerate();
            let all = all.map(|(index, (record, instance))| {
                let mut entry = json!({
                    "index": index,
                    "class_name": record.class_name,
                    "enabled": record.enabled,
                    "data": record.data,
                });
                if record.class_name == pulsar_class::CLASS_INSTANCE {
                    // What it is made of is written down with it.
                    entry[BUILT_KEY] = json!(true);
                }
                let came = came_with.next();
                let assets = from_files.get(record.class_name.as_str());
                if assets.is_some_and(|assets| names_any(world, instance, &record, *assets)) {
                    let same = came.filter(|came| {
                        came.reach.is_some()
                            && came.class_name == record.class_name
                            && has_value_of(world, instance, came, before.written)
                    });
                    match same.and_then(|came| came.reach) {
                        Some(reach) => entry[REACH_KEY] = json!(reach),
                        None => missing.push((object.id.clone(), index)),
                    }
                }
                entry
            });
            components.insert(object.id.clone(), Value::Array(all.collect()));
        }
        // Its top is in it, or nothing is.
        trees.push(start..objects.len());
    }

    let missing_now: Vec<ComponentRecord> = missing
        .iter()
        .flat_map(|(id, index)| records_in(std::slice::from_ref(&components[id][*index])))
        .collect();
    let measuring = before.measuring.filter(|it| it.is_of(&missing_now));
    let found = measuring.as_ref().and_then(Measuring::found);
    for ((id, index), reach) in missing.iter().zip(found.unwrap_or_default()) {
        let Some(reach) = reach else {
            return Leaving::Stays;
        };
        components[id][*index][REACH_KEY] = json!(reach);
    }
    let is_known = missing.is_empty() || found.is_some();

    let file = part_of(before.level, objects, Value::Object(components));
    let (is_near, streams) = is_near(&file, &before.unit, &from_files, settings);
    if !streams || !(from_anywhere || is_near) {
        return Leaving::Stays;
    }
    if !is_known && !from_anywhere {
        return Leaving::Unknown(measuring.unwrap_or_else(|| Measuring::start(missing_now)));
    }
    Leaving::As(Changed {
        file: Arc::new(file),
        trees,
        is_unasked: from_anywhere,
    })
}

/// [`record`] from anywhere, and whether the unit is too far from where the
/// level has it to leave with its cell.
pub(super) fn as_left(
    world: &World,
    here: &[Vec<(&SceneObject, Entity)>],
    before: Before,
    settings: StreamingSettings,
) -> (Leaving, bool) {
    let unit = before.unit.clone();
    let left = record(world, here, before, settings, true);
    let is_far = match &left {
        Leaving::As(now) if !now.file.objects.is_empty() => {
            !is_near(&now.file, &unit, &reach_assets(), settings).0
        }
        _ => false,
    };
    (left, is_far)
}

/// Whether `now` is about where the unit is that the level has as `then`, and
/// whether all of it streams.
fn is_near(
    now: &SceneFile,
    then: &SceneFile,
    from_files: &HashMap<&str, ReachAssets>,
    settings: StreamingSettings,
) -> (bool, bool) {
    let (now, streams) = extent(now, from_files);
    let (then, _) = extent(then, from_files);
    let near = then.grown(settings.cell_size * MOVED_AT_MOST);
    (near.has(now), streams)
}

/// Whether how far the component `instance` goes is read from files.
fn names_any(
    world: &World,
    instance: Entity,
    record: &ComponentInstance,
    assets: ReachAssets,
) -> bool {
    let component = component_id_for_class(&record.class_name);
    let value = component.and_then(|component| world.get_dyn(instance, component));
    value.is_none_or(|value| !assets(value).is_empty())
}

/// Around all of `part`, and whether all of it streams. No file is read for a
/// component of the classes `from_files`: one of which it is not known how far
/// it goes counts as a point.
fn extent(part: &SceneFile, from_files: &HashMap<&str, ReachAssets>) -> (Box3, bool) {
    let tree = Tree::measured_by(part, &own_reaches(), &mut |_, record, declared| {
        let Some(assets) = from_files.get(record.class_name.as_str()) else {
            return measure(record, declared);
        };
        record.reach.or_else(|| {
            // Its cell could not come back with what cannot be decoded.
            let value = decoded(record)?;
            if assets(value.as_ref()).is_empty() {
                return reach_of(value.as_ref(), declared);
            }
            Some(HowFar::Metres(0.0))
        })
    });
    let mut around = Box3::EMPTY;
    let mut streams = true;
    for top in &tree.roots {
        around = around.with(tree.subtree[*top].bounds);
        streams &= tree.subtree[*top].streams;
    }
    (around, streams)
}

fn as_it_is(world: &World, entity: Entity, object: &SceneObject) -> Option<SceneObject> {
    let at = world.get::<Transform>(entity)?.load();
    let shown = world.get::<Visibility>(entity)?;
    Some(SceneObject {
        id: object.id.clone(),
        name: world.get::<Name>(entity)?.0.clone(),
        object_type: object.object_type,
        parent: object.parent.clone(),
        transform: SceneTransform {
            position: at.position,
            rotation: at.rotation,
            scale: at.scale,
        },
        visible: shown.visible,
        locked: shown.locked,
        props: world.get::<RenderProps>(entity)?.props.clone(),
        ..SceneObject::default()
    })
}

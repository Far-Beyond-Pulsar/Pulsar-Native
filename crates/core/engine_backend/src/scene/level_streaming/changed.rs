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
//! until the level ends. For how far it goes now, files may have to be read:
//! until that is done in the background, it waits in the world
//! ([`super::looked_up`]).
//!
//! A layer that is turned off takes a unit out wherever it is, at once: no file
//! is asked how far it goes. That is done after it came back, before it leaves
//! by distance ([`Changed::unchecked`]).
//!
//! A unit that a script holds something of stays too, changed or not, until no
//! script does ([`LevelStreaming::ask_what_is_held`]).

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use pulsar_scene::format::{SceneFile, SceneObject, SceneTransform};
use pulsar_scene_model::ComponentInstance;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::instances::component_records;
use serde_json::{json, Value};

use super::looked_up::{Found, Look};
use super::plan::{decodes, own_reaches, part_of, Known, StreamingSettings, Tree};
use super::{Box3, LevelStreaming};
use crate::scene::runtime_level::{component_records_of, persisted_components, ComponentRecord};
use crate::scene::{attachments, Name, RenderProps, SceneWorldExt as _, Transform, Visibility};

/// What scripts hold now: objects and component instances.
pub(super) type Held = Box<dyn FnMut(&World) -> HashSet<Entity> + Send>;

/// One unit as it was when it left.
#[derive(Clone)]
pub(super) struct Changed {
    pub(super) file: Arc<SceneFile>,
    /// As [`super::plan::Unit::trees`], in `file`.
    pub(super) trees: Vec<Range<usize>>,
    /// It left without it being known that it is about where the level has it.
    /// Once back, it does not leave as what it came in as, but only if it is.
    pub(super) unchecked: bool,
}

/// What a changed unit that may leave does.
pub(super) enum Leaving {
    /// It leaves now, as this.
    As(Changed),
    /// How far it goes is being looked up: ask again later.
    NotYet,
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

/// The objects `here` of each tree of a unit, as they are in `world`. `None`
/// for one that has to stay; see the module doc. `authored` is the unit as the
/// level has it; with `from_anywhere` it need not be near there, and the answer
/// is never [`Leaving::NotYet`]. `look`: at the reaches that are read from files.
pub(super) fn record(
    world: &World,
    here: &[Vec<(&SceneObject, Entity)>],
    level: &SceneFile,
    authored: SceneFile,
    settings: StreamingSettings,
    from_anywhere: bool,
    mut look: Look<'_>,
) -> Option<Leaving> {
    profiling::profile_scope!("level_streaming::record_changed");
    let mut objects = Vec::new();
    let mut components = serde_json::Map::new();
    let mut trees = Vec::with_capacity(here.len());
    for tree in here {
        let start = objects.len();
        for (object, entity) in tree {
            let parent = world.parent_of(*entity);
            let parent = parent.and_then(|parent| world.stable_id_of(parent));
            if parent != object.parent.as_deref() {
                return None;
            }
            objects.push(as_it_is(world, *entity, object)?);
            let records = component_records(world, *entity);
            // One that has no record would be lost.
            if records.len() != attachments::instances(world, *entity).len() {
                return None;
            }
            let records = records.into_iter().enumerate().map(|(index, record)| {
                json!({
                    "index": index,
                    "class_name": record.class_name,
                    "enabled": record.enabled,
                    "data": record.data,
                })
            });
            components.insert(object.id.clone(), Value::Array(records.collect()));
        }
        // Its top is in it, or nothing is.
        trees.push(start..objects.len());
    }
    let file = part_of(level, objects, Value::Object(components));
    let (leaves, unchecked) = if from_anywhere {
        // How far they go changes nothing, but what a load cannot read back
        // would keep its whole cell out.
        let mut any = |record: &ComponentRecord| {
            let is_from_files = look.is_from_files(record);
            is_from_files.then(|| decodes(record).then_some(0.0))
        };
        (extent(&file, &mut any).1, true)
    } else {
        let mut known = |record: &ComponentRecord| look.reach_of(record);
        let (now, streams) = extent(&file, &mut known);
        if !streams {
            return None;
        }
        let (then, _) = extent(&authored, &mut known);
        let near = then.grown(settings.cell_size * 0.25);
        match look.finish(near.has(now)) {
            Found::NotYet => return Some(Leaving::NotYet),
            Found::Stays => return None,
            Found::Leaves => (true, false),
            Found::LeavesUnchecked => (true, true),
        }
    };
    leaves.then(|| {
        Leaving::As(Changed {
            file: Arc::new(file),
            trees,
            unchecked,
        })
    })
}

/// Around all of `part`, and whether all of it streams.
fn extent(part: &SceneFile, known: &mut Known) -> (Box3, bool) {
    let tree = Tree::with_known(part, &own_reaches(), &HashSet::new(), known);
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

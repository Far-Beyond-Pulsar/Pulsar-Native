//! What of the open level a look at its files needs, copied so that the scene is
//! locked no longer than that takes.

use std::collections::{BTreeMap, HashMap, HashSet};

use engine_backend::scene::level_instances::is_member;
use engine_backend::scene::level_streaming::heads;
use engine_backend::scene::{SceneWorldExt as _, StableId};
use level_files::{ClosedRegions, Region, SplitLevel, Unsaved};
use pulsar_class::world::{collect_overrides, is_generated_child};
use pulsar_class::ClassRegistry;
use pulsar_scenedb::{Entity, World};
use serde_json::Value;

use super::super::classes::{built_template, current_overrides};
use super::super::components::get_components;
use super::super::level_io::contents_of;
use super::super::objects::get_object;
use super::super::split_files::{lock, places, ClosedObject, Places};
use super::super::{ComponentInstance, ObjectId, SceneObjectData};
use super::Scan;

/// What [`super::plan`] needs of the open level.
pub(crate) struct Here {
    /// `None` when nothing is unsaved.
    edited: Option<Edited>,
    pub(super) ids: HashSet<ObjectId>,
    /// The objects of the scan that are here, to tell whether one is edited
    /// before the plan is carried out.
    pub(super) states: HashMap<ObjectId, Value>,
    /// Objects that are under another one than their files say, with that one.
    pub(super) moved: HashMap<ObjectId, Option<ObjectId>>,
    came_in: HashSet<ObjectId>,
    pub(super) regions: HashMap<ObjectId, Region>,
    pub(super) closed: ClosedRegions,
    pub(super) closed_objects: BTreeMap<ObjectId, ClosedObject>,
}

/// The objects of a scan as a save would write them, with what their files say
/// of objects around them.
struct Edited {
    objects: Vec<SceneObjectData>,
    components: HashMap<ObjectId, Vec<ComponentInstance>>,
    /// Of every object in the world.
    places: Places,
}

/// Copy what [`super::plan`] needs of `world`. `unsaved`: it has edits that are
/// in no file. `None` when the level was saved, or a region opened, since the
/// scan.
pub(crate) fn look_here(
    world: &World,
    scan: &Scan,
    unsaved: bool,
    registry: &ClassRegistry,
) -> Option<Here> {
    profiling::profile_scope!("scene_edit::look_here");
    let states = scan.ids().map(|id| (id.clone(), state_of(world, id)));
    let states = states.filter_map(|(id, state)| Some((id, state?)));
    let states = states.collect();
    let (mut edited, mut moved) = (None, HashMap::new());
    if unsaved {
        edited = Some(Edited::of(world, scan, registry));
        moved = moved_here(world, &scan.level);
    }
    let all = world.query::<&StableId>();
    let ids = all.map(|(_, id)| id.0.clone()).collect();
    let files = lock(&scan.files);
    if files.revision != scan.revision {
        return None;
    }
    Some(Here {
        edited,
        ids,
        states,
        moved,
        came_in: files.came_in.clone(),
        regions: files.regions.clone(),
        closed: files.closed.clone(),
        closed_objects: files.closed_objects.clone(),
    })
}

/// All that a followed change of the object `id` replaces, to tell whether it
/// was edited meanwhile. `None`: it is not in `world`.
pub(super) fn state_of(world: &World, id: &str) -> Option<Value> {
    let object = get_object(world, id)?;
    serde_json::to_value((object, get_components(world, id))).ok()
}

/// Whether no file has `entity`: a class or a placed level made it.
pub(super) fn is_made(world: &World, entity: Entity) -> bool {
    is_generated_child(world, entity) || is_member(world, entity)
}

/// The object that `entity` is under in the files: what was made is in none, so
/// one under it is under the next object above.
pub(super) fn saved_parent(world: &World, entity: Entity) -> Option<Entity> {
    let mut above = world.parent_of(entity);
    while let Some(made) = above.filter(|it| is_made(world, *it)) {
        above = world.parent_of(made);
    }
    above
}

fn saved_parent_id(world: &World, entity: Entity) -> Option<&str> {
    saved_parent(world, entity).and_then(|it| world.stable_id_of(it))
}

fn moved_here(world: &World, level: &SplitLevel) -> HashMap<ObjectId, Option<ObjectId>> {
    let mut moved = HashMap::new();
    for (entity, StableId(id)) in world.query::<&StableId>() {
        if is_made(world, entity) {
            continue;
        }
        let parent = saved_parent_id(world, entity);
        if parent != level.parent_of(id) {
            moved.insert(id.clone(), parent.map(str::to_owned));
        }
    }
    moved
}

impl Edited {
    fn of(world: &World, scan: &Scan, registry: &ClassRegistry) -> Self {
        let changed = scan.ids().filter_map(|id| world.entity_for(id));
        let (tops, others): (Vec<_>, Vec<_>) =
            changed.partition(|it| saved_parent(world, *it).is_none());
        // Whether a topmost object has a place depends on what is under it. It
        // comes first: `heads` wants parents before their children.
        let mut entities = Vec::new();
        for top in tops {
            entities.push(top);
            entities.extend(world.descendants_of(Some(top)));
        }
        entities.extend(others);
        let mut seen = HashSet::new();
        entities.retain(|it| !is_made(world, *it) && seen.insert(*it));
        let objects = entities.into_iter().filter_map(|entity| {
            let mut object = get_object(world, world.stable_id_of(entity)?)?;
            object.parent = saved_parent_id(world, entity).map(str::to_owned);
            Some(object)
        });
        let (objects, components) = contents_of(world, objects.collect(), |id| {
            // What it was built from is in memory; the disk may be slow.
            let root = world.entity_for(id)?;
            match built_template(world, root) {
                Some(class) => Some(collect_overrides(world, root, &class.def)),
                None => current_overrides(world, id, registry),
            }
        });
        Self {
            objects,
            components,
            places: places(world),
        }
    }
}

impl Here {
    /// The names that the edited objects of the scan have here.
    pub(super) fn names(&self) -> HashMap<&str, &String> {
        let objects = self.edited.iter().flat_map(|it| &it.objects);
        objects.map(|it| (it.id.as_str(), &it.name)).collect()
    }

    /// What a save would change in the files of the scan's objects. `None` when
    /// nothing is unsaved.
    pub(super) fn unsaved(&self, level: &SplitLevel) -> Result<Option<Unsaved>, String> {
        #[derive(serde::Serialize)]
        struct Contents<'a> {
            objects: &'a [SceneObjectData],
            components: &'a HashMap<ObjectId, Vec<ComponentInstance>>,
        }
        let Some(edited) = &self.edited else {
            return Ok(None);
        };
        let failed =
            |error: &dyn std::fmt::Display| format!("Failed to compare the level: {error:#}");
        let contents = Contents {
            objects: &edited.objects,
            components: &edited.components,
        };
        // Through its text, as a save does it: numbers read as they do from a file.
        let text = serde_json::to_vec(&contents).map_err(|e| failed(&e))?;
        let contents: Value = serde_json::from_slice(&text).map_err(|e| failed(&e))?;
        let mut places = edited.places.clone();
        let closed = self.closed_objects.iter();
        places.extend(closed.map(|(id, object)| (id.clone(), object.place)));

        let shown: HashSet<&str> = edited.objects.iter().map(|it| it.id.as_str()).collect();
        let deleted = self.came_in.iter().filter(|id| !self.ids.contains(*id));
        // One that was moved is no sibling any more where its file has it.
        let moved = self.moved.keys().filter(|id| !shown.contains(id.as_str()));
        let gone: HashSet<ObjectId> = deleted.chain(moved).cloned().collect();
        let mut heads = heads(&contents);
        // One that is here without its parent is not at the top.
        let tops = edited.objects.iter().filter(|it| it.parent.is_none());
        let tops: HashSet<&str> = tops.map(|it| it.id.as_str()).collect();
        heads.placeless.retain(|id| tops.contains(id.as_str()));
        let unsaved = level.unsaved(&contents, &gone, &places, &heads);
        unsaved.map(Some).map_err(|e| failed(&e))
    }
}

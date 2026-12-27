//! Carrying out a [`Plan`]: the changes to the world.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, TryLockError};

use engine_backend::scene::{SceneWorldExt as _, SiblingIndex};
use level_files::SplitLevel;
use pulsar_class::world::{generated_children, is_class_root};
use pulsar_scenedb::{Entity, World};

use super::super::components::replace_components;
use super::super::level_io::{self, PreparedLevel};
use super::super::objects::{remove_object, set_parent, update_object};
use super::super::split_files::{files_of, lock, next_revision, ClosedObject};
use super::super::{ComponentInstance, ObjectId, SceneObjectData};
use super::here::{is_made, saved_parent, state_of};
use super::Plan;

/// Carry `plan` out. `false`, and nothing is done, when the level is not as it
/// was when the plan was made.
pub(crate) fn apply(world: &mut World, mut plan: Plan) -> bool {
    profiling::profile_scope!("scene_edit::follow_files");
    let Some(files) = files_of(world).filter(|files| Arc::ptr_eq(files, &plan.files)) else {
        return false;
    };
    let same = lock(&files).revision == plan.revision;
    let mut before = plan.before.iter();
    if !same || !before.all(|(id, state)| state_of(world, id) == *state) {
        return false;
    }
    // A save or a choice may hold it while the disk is busy: not worth a wait.
    let mut level = match plan.on_disk.level.try_lock() {
        Ok(level) => level,
        Err(TryLockError::Poisoned(level)) => level.into_inner(),
        Err(TryLockError::WouldBlock) => return false,
    };

    // One that was moved here too, and is not saved, stays where it was put.
    let read: HashSet<ObjectId> = plan.prepared.object_ids.iter().cloned().collect();
    plan.moved.retain(|(id, from)| {
        let Some(entity) = world.entity_for(id) else {
            return read.contains(id);
        };
        let above = saved_parent(world, entity).and_then(|it| world.stable_id_of(it));
        read.contains(id) || above == from.as_deref()
    });
    // A parent may have gone since. At the top of the level, the object would
    // be written there by the next save.
    let mut put = read.iter().chain(plan.moved.iter().map(|(id, _)| id));
    let has_parent = |id: &ObjectId| {
        let parent = plan.next.parent_of(id);
        parent.is_none_or(|it| read.contains(it) || world.entity_for(it).is_some())
    };
    if !put.all(has_parent) {
        return false;
    }
    for id in &plan.deleted {
        if let Some(entity) = world.entity_for(id) {
            keep_what_is_under(world, entity, None);
            remove_object(world, id);
        }
    }
    let objects = std::mem::take(&mut plan.prepared.objects);
    let is_here = |object: &SceneObjectData| world.entity_for(&object.id).is_some();
    let (old, new): (Vec<_>, Vec<_>) = objects.into_iter().partition(is_here);
    let mut components = std::mem::take(&mut plan.prepared.components);
    for object in &new {
        if let Some(own) = components.remove(&object.id) {
            plan.prepared.components.insert(object.id.clone(), own);
        }
    }
    plan.prepared.objects = new;
    if !plan.prepared.objects.is_empty() {
        level_io::add_all(world, &mut plan.prepared);
    }
    // All out first: two may have changed places, one under the other.
    for (id, _) in &plan.moved {
        put_under(world, id, None);
    }
    for (id, _) in &plan.moved {
        put_under(world, id, plan.next.parent_of(id));
    }
    for object in old {
        let own = components.remove(&object.id).unwrap_or_default();
        change(world, object, &own, &plan.prepared);
    }
    put_in_order(world, &plan.next, &plan.placed, &mut plan.closed_objects);
    engine_backend::scene::frames::sync_spaces(world);
    engine_backend::scene::sublevel_display::sync_level_instances_deferred(world);
    engine_backend::scene::pick::sync_instance_proxy(world);

    *level = plan.next;
    let mut files = lock(&files);
    for id in &plan.deleted {
        files.came_in.remove(id);
    }
    let here = read.into_iter().filter(|id| world.entity_for(id).is_some());
    files.came_in.extend(here);
    // What is only in its file was not deleted here.
    let closed = &plan.closed_objects;
    files.came_in.retain(|id| !closed.contains_key(id));
    files.regions = plan.regions;
    files.closed_objects = plan.closed_objects;
    files.revision = next_revision();
    files.followed += 1;
    true
}

/// Put the object under `parent`, or at the top of the level.
fn put_under(world: &mut World, id: &str, parent: Option<&str>) {
    if !set_parent(world, id, parent) {
        tracing::error!(object = %id, "It could not be put under the object that its file names");
    }
}

/// Make the object, which is in `world`, what `object` and `components` say.
/// Its class, if it has one, is among those of `prepared`.
fn change(
    world: &mut World,
    object: SceneObjectData,
    components: &[ComponentInstance],
    prepared: &PreparedLevel,
) {
    let Some(entity) = world.entity_for(&object.id) else {
        return;
    };
    let id = object.id.clone();
    let had_class = is_class_root(world, entity);
    if had_class {
        // Building the class again takes its generated children away.
        keep_what_is_under(world, entity, Some(entity));
    }
    let above = saved_parent(world, entity).and_then(|it| world.stable_id_of(it));
    // One under what a class made stays there: no file can say that.
    if above != object.parent.as_deref() {
        put_under(world, &id, object.parent.as_deref());
    }
    world.insert(entity, object.object_type);
    update_object(world, object);
    replace_components(world, &id, components);
    if is_class_root(world, entity) {
        if !prepared.rebuild(world, &id) {
            tracing::warn!(object = %id, "Its class is not in this project");
        }
    } else if had_class {
        for child in generated_children(world, entity).into_iter().rev() {
            world.despawn_tree(child);
        }
    }
}

/// Put the objects under `top` that have files of their own under `to`, as they
/// would be in the level without `top` or what its class generated.
fn keep_what_is_under(world: &mut World, top: Entity, to: Option<Entity>) {
    for entity in world.descendants_of(Some(top)) {
        let above = world.parent_of(entity);
        let goes = above.is_some_and(|it| it == top || is_made(world, it));
        if goes && above != to && !is_made(world, entity) {
            let place = world.get::<SiblingIndex>(entity).map(|place| place.0);
            if let Err(error) = world.reparent(entity, to) {
                tracing::error!("An object could not be kept: {error}");
            } else if let Some(place) = place {
                // Not after its new siblings: that would be an edit.
                world.insert(entity, SiblingIndex(place));
            }
        }
    }
}

/// Put the objects `placed` among their siblings, here and closed, where their
/// keys in `level` say. The others stay in the order they have.
fn put_in_order(
    world: &mut World,
    level: &SplitLevel,
    placed: &[ObjectId],
    closed: &mut BTreeMap<ObjectId, ClosedObject>,
) {
    let mut by_parent: BTreeMap<Option<&str>, Vec<(&str, &str)>> = BTreeMap::new();
    for id in placed {
        if let Some(key) = level.order_of(id) {
            let siblings = by_parent.entry(level.parent_of(id)).or_default();
            siblings.push((key, id.as_str()));
        }
    }
    // Once for all parents: there may be many closed objects.
    let parents = by_parent.keys();
    let parents = parents.map(|parent| (parent.map(str::to_owned), Vec::new()));
    let mut closed_under: HashMap<Option<ObjectId>, Vec<(u64, ObjectId)>> = parents.collect();
    for (id, object) in closed.iter() {
        if let Some(below) = closed_under.get_mut(&object.parent) {
            below.push((object.place, id.clone()));
        }
    }
    for (parent, mut placed) in by_parent {
        placed.sort_unstable();
        let entity = parent.and_then(|id| world.entity_for(id));
        let mut siblings: Vec<(u64, ObjectId)> = Vec::new();
        if entity.is_some() || parent.is_none() {
            for child in world.children_of(entity) {
                let place = world.get::<SiblingIndex>(child).map(|place| place.0);
                if let (Some(place), Some(id)) = (place, world.stable_id_of(child)) {
                    siblings.push((place, id.to_owned()));
                }
            }
        }
        siblings.extend(
            closed_under
                .remove(&parent.map(str::to_owned))
                .unwrap_or_default(),
        );
        siblings.sort_unstable();
        let places: Vec<u64> = siblings.iter().map(|(place, _)| *place).collect();

        let moves: HashSet<&str> = placed.iter().map(|(_, id)| *id).collect();
        let here: HashSet<&str> = siblings.iter().map(|(_, id)| id.as_str()).collect();
        let mut placed = placed
            .into_iter()
            .filter(|it| here.contains(it.1))
            .peekable();
        let mut order: Vec<&str> = Vec::with_capacity(siblings.len());
        for (_, id) in siblings.iter().filter(|it| !moves.contains(it.1.as_str())) {
            // What is in no file yet has no key.
            if let Some(key) = level.order_of(id) {
                while let Some((_, before)) = placed.next_if(|it| *it < (key, id.as_str())) {
                    order.push(before);
                }
            }
            order.push(id);
        }
        order.extend(placed.map(|(_, id)| id));

        for (id, place) in order.into_iter().zip(places) {
            if let Some(object) = closed.get_mut(id) {
                object.place = place;
            } else if let Some(entity) = world.entity_for(id) {
                if world.get::<SiblingIndex>(entity).map(|it| it.0) != Some(place) {
                    world.insert(entity, SiblingIndex(place));
                }
            }
        }
    }
}

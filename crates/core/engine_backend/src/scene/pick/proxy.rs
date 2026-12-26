//! The selection proxy: an entity that stands for the selected sub-objects of an object (a
//! layer's plants), so the editor's gizmo, which moves entities, can hold them, and the commit
//! that turns a move of the proxy into an edit of the sub-objects
//! (`docs/public/docs/engine-dev/geometry/instance-picking.md`, section 5.2).
//!
//! The proxy has no `StableId` and no `Parent`, so the hierarchy, the level save and the scene
//! inspector, which list objects by `StableId`, never see it; it carries the kind-neutral
//! [`Transient`] marker for readers that ask. It is never selected: while its object is the whole
//! selection the gizmo acts on the proxy, and the object stays selected everywhere else.
//! [`sync_instance_proxy`] is the one owner of its lifetime: whoever changes the selection, the
//! sub-object selection or the sub-objects calls it.
use super::{describe_sub_object, sub_object_numbering, sub_objects_of, PickRegistration};
use crate::scene::hierarchy_transform::{from_matrix, local_for_world, to_matrix, world_matrix_of};
use crate::scene::{
    InstanceSelection, SceneWorldExt, Transform, TransformValue, Transient, Visibility,
};
use pulsar_scene_model::holders::holders;
use pulsar_scene_model::HandleSet;
use pulsar_scenedb::{Entity, World};

/// Marks a selection proxy and says what it stands for.
#[derive(Clone, Debug, PartialEq)]
pub struct InstanceProxy {
    /// The object holding the sub-objects.
    pub layer: Entity,
    /// What the proxy stands for.
    pub set: HandleSet,
}

/// An edit of sub-objects, in the object's local space: what a gizmo move turns into.
#[derive(Clone, Debug, PartialEq)]
pub enum InstanceEdit {
    /// Move, turn and scale the set as the pose `from` moves to the pose `to` (the set's proxy
    /// before and after). The undo of it is the same edit with the two swapped.
    Transform {
        set: HandleSet,
        from: TransformValue,
        to: TransformValue,
    },
    /// Remove the set. Its undo is [`Self::Restore`] of the same set.
    Delete { set: HandleSet },
    /// Bring back a set a [`Self::Delete`] removed.
    Restore { set: HandleSet },
}

/// Why an edit was not applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditError {
    /// The kind does not edit its sub-objects (yet).
    Unsupported,
    /// The handles the edit holds were counted over something the object no longer holds
    /// ([`super::SubObjectFns::numbering`]): they name other sub-objects now.
    Renumbered,
}

/// [`commit_instance_edit`] of an edit kept from earlier (an undo step), refused when the object's
/// handles were numbered anew since `numbering` ([`super::sub_object_numbering`]) was taken.
pub fn commit_numbered_edit(
    world: &mut World,
    object: Entity,
    edit: &InstanceEdit,
    numbering: u64,
) -> Result<InstanceEdit, EditError> {
    if sub_object_numbering(world, object) != numbering {
        return Err(EditError::Renumbered);
    }
    commit_instance_edit(world, object, edit)
}

/// Selects `set` inside `object`, stamped with what its handles are counted over now.
pub fn select_sub_objects(world: &mut World, object: Entity, set: HandleSet, truncated: bool) {
    let numbering = sub_object_numbering(world, object);
    world.insert(
        object,
        InstanceSelection {
            set,
            truncated,
            numbering,
        },
    );
}

/// The sub-object selection of `object`, while its handles still name what was selected.
pub fn live_instance_selection(world: &World, object: Entity) -> Option<&InstanceSelection> {
    world
        .get::<InstanceSelection>(object)
        .filter(|selection| selection.numbering == sub_object_numbering(world, object))
}

/// Removes `object`'s sub-object selection when its handles were numbered anew since it was made;
/// whether it did.
pub fn drop_stale_instance_selection(world: &mut World, object: Entity) -> bool {
    let stale = world.get::<InstanceSelection>(object).is_some()
        && live_instance_selection(world, object).is_none();
    if stale {
        world.remove::<InstanceSelection>(object);
    }
    stale
}

/// Applies `edit` to `object`'s sub-objects through the kind that holds them and returns the edit
/// that undoes it (the history entry). The object's selection follows the handles the edit left.
pub fn commit_instance_edit(
    world: &mut World,
    object: Entity,
    edit: &InstanceEdit,
) -> Result<InstanceEdit, EditError> {
    let inverse = match sub_objects_of(world, object).and_then(|fns| fns.apply) {
        Some(apply) => apply(world, object, edit)?,
        // With every sub-object deleted the object counts none, so no kind claims it: each
        // kind that edits is asked to bring them back.
        None if matches!(edit, InstanceEdit::Restore { .. }) => {
            pulsar_plugins::registered::<PickRegistration>()
                .filter_map(|registration| registration.sub_objects?.apply)
                .find_map(|apply| apply(world, object, edit).ok())
                .ok_or(EditError::Unsupported)?
        }
        None => return Err(EditError::Unsupported),
    };
    match &inverse {
        // What was moved, or brought back, is selected under its new handles.
        InstanceEdit::Transform { set, .. } | InstanceEdit::Delete { set } => {
            let truncated = world
                .get::<InstanceSelection>(object)
                .is_some_and(|selection| selection.truncated);
            select_sub_objects(world, object, set.clone(), truncated);
        }
        // What was removed is no longer selected.
        InstanceEdit::Restore { .. } => {
            world.remove::<InstanceSelection>(object);
        }
    }
    Ok(inverse)
}

/// The edit a move of `proxy` from `before` (its world pose then) to where it is now stands for,
/// and the object it edits; `None` when `proxy` is no proxy, did not move, or stands for handles
/// numbered anew since they were selected.
pub fn proxy_move(
    world: &World,
    proxy: Entity,
    before: TransformValue,
) -> Option<(Entity, InstanceEdit)> {
    let marker = world.get::<InstanceProxy>(proxy)?;
    live_instance_selection(world, marker.layer)?;
    let now = world.get::<Transform>(proxy)?.load();
    (now != before).then(|| {
        let edit = InstanceEdit::Transform {
            set: marker.set.clone(),
            from: local_for_world(world, Some(marker.layer), &before),
            to: local_for_world(world, Some(marker.layer), &now),
        };
        (marker.layer, edit)
    })
}

/// The proxy that stands for what is selected inside `layer` now, if there is one.
#[cfg(feature = "render")]
pub(crate) fn proxy_of(world: &World, layer: Entity) -> Option<Entity> {
    let selection = live_instance_selection(world, layer)?;
    holders::<InstanceProxy>(world).into_iter().find(|&entity| {
        world
            .get::<InstanceProxy>(entity)
            .is_some_and(|proxy| proxy.layer == layer && proxy.set == selection.set)
    })
}

/// Replaces the proxies with the one the selection asks for: the selection is exactly one object,
/// it has selected sub-objects, and its kind can edit them. A kind that cannot gets no proxy, so
/// the gizmo stays on the object instead of dragging something that would go nowhere.
pub fn sync_instance_proxy(world: &mut World) -> Option<Entity> {
    despawn_instance_proxies(world);
    let selection = world.selection();
    let &[layer] = selection.as_slice() else {
        return None;
    };
    sub_objects_of(world, layer)?.apply?;
    spawn_instance_proxy(world, layer)
}

/// Drops every object's sub-object selection and its proxy (the selection moved elsewhere).
pub fn clear_instance_selection(world: &mut World) {
    for entity in holders::<InstanceSelection>(world) {
        world.remove::<InstanceSelection>(entity);
    }
    despawn_instance_proxies(world);
}

/// An unlisted entity at the pose of the first selected sub-object of `layer` (its
/// [`InstanceSelection`]), holding the selection; `None` without one, or with a stale one.
pub fn spawn_instance_proxy(world: &mut World, layer: Entity) -> Option<Entity> {
    let set = live_instance_selection(world, layer)?.set.clone();
    let info = describe_sub_object(world, layer, set.iter().next()?)?;
    let local = TransformValue {
        position: info.position,
        rotation: info.rotation,
        scale: info.scale,
    };
    let pose = from_matrix(world_matrix_of(world, layer)? * to_matrix(&local));
    let proxy = world.spawn();
    world.insert(proxy, Transform::new(pose));
    world.insert(
        proxy,
        Visibility {
            visible: true,
            locked: false,
        },
    );
    world.insert(proxy, Transient);
    world.insert(proxy, InstanceProxy { layer, set });
    Some(proxy)
}

/// Removes every selection proxy; how many.
pub fn despawn_instance_proxies(world: &mut World) -> usize {
    let proxies = holders::<InstanceProxy>(world);
    for &proxy in &proxies {
        world.despawn(proxy);
    }
    proxies.len()
}

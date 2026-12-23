//! The selection proxy: an entity that stands for the selected sub-objects of an object (a
//! layer's plants), so the editor's gizmo, which moves entities, can hold them, and the commit
//! that turns a move of the proxy into an edit of the sub-objects
//! (`.agents/INSTANCE_PICKING_PLAN.md`, section 5.2).
//!
//! The proxy has no `StableId` and no `Parent`, so the hierarchy, the level save and the scene
//! inspector, which list objects by `StableId`, never see it; it carries the kind-neutral
//! [`Transient`] marker for readers that ask. It is never selected: while its object is the whole
//! selection the gizmo acts on the proxy, and the object stays selected everywhere else.
//! [`sync_instance_proxy`] is the one owner of its lifetime: whoever changes the selection, the
//! sub-object selection or the sub-objects calls it.
use super::{describe_sub_object, sub_objects_of};
use crate::scene::hierarchy_transform::{from_matrix, local_for_world, to_matrix, world_matrix_of};
use crate::scene::{
    InstanceSelection, SceneWorldExt, Transform, TransformValue, Transient, Visibility,
};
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
}

/// Applies `edit` to `object`'s sub-objects through the kind that holds them and returns the edit
/// that undoes it (the history entry). The object's selection follows the handles the edit left.
pub fn commit_instance_edit(
    world: &mut World,
    object: Entity,
    edit: &InstanceEdit,
) -> Result<InstanceEdit, EditError> {
    let apply = sub_objects_of(world, object)
        .and_then(|fns| fns.apply)
        .ok_or(EditError::Unsupported)?;
    let inverse = apply(world, object, edit)?;
    match &inverse {
        // What was moved, or brought back, is selected under its new handles.
        InstanceEdit::Transform { set, .. } | InstanceEdit::Delete { set } => {
            let truncated = world
                .get::<InstanceSelection>(object)
                .is_some_and(|selection| selection.truncated);
            world.insert(
                object,
                InstanceSelection {
                    set: set.clone(),
                    truncated,
                },
            );
        }
        // What was removed is no longer selected.
        InstanceEdit::Restore { .. } => {
            world.remove::<InstanceSelection>(object);
        }
    }
    Ok(inverse)
}

/// The edit a move of `proxy` from `before` (its world pose then) to where it is now stands for,
/// and the object it edits; `None` when `proxy` is no proxy or did not move.
pub fn proxy_move(
    world: &World,
    proxy: Entity,
    before: TransformValue,
) -> Option<(Entity, InstanceEdit)> {
    let marker = world.get::<InstanceProxy>(proxy)?;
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
    let selection = world.get::<InstanceSelection>(layer)?;
    world
        .query::<&InstanceProxy>()
        .find(|(_, proxy)| proxy.layer == layer && proxy.set == selection.set)
        .map(|(entity, _)| entity)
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
    let held: Vec<Entity> = world
        .query::<&InstanceSelection>()
        .map(|(entity, _)| entity)
        .collect();
    for entity in held {
        world.remove::<InstanceSelection>(entity);
    }
    despawn_instance_proxies(world);
}

/// An unlisted entity at the pose of the first selected sub-object of `layer` (its
/// [`InstanceSelection`]), holding the selection; `None` without one.
pub fn spawn_instance_proxy(world: &mut World, layer: Entity) -> Option<Entity> {
    let set = world.get::<InstanceSelection>(layer)?.set.clone();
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
    let proxies: Vec<Entity> = world
        .query::<&InstanceProxy>()
        .map(|(entity, _)| entity)
        .collect();
    for &proxy in &proxies {
        world.despawn(proxy);
    }
    proxies.len()
}

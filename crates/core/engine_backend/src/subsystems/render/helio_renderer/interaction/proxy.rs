//! The selection proxy: an entity that stands for a selected sub-object (a layer's plant), so the
//! editor's gizmo, which moves entities, can hold it, and the commit hook that turns a move of the
//! proxy into an edit of the sub-object (`.agents/INSTANCE_PICKING_PLAN.md`, section 5.2).
//!
//! The proxy has no `StableId` and no `Parent`, so the hierarchy, the level save and the scene
//! inspector, which list objects by `StableId`, never see it; it carries the kind-neutral
//! [`Transient`] marker for readers that ask. Nothing in the click path creates one yet: a drag
//! of a plant needs the overlay that draws an edited plant (P5), so a move has nowhere to land.
use super::math::rotation_matrix;
use super::pick::{describe_sub_object, PickRegistration};
use crate::scene::hierarchy_transform::world_transform_of;
use crate::scene::{InstanceSelection, Transform, TransformValue, Transient, Visibility};
use glam::Vec3;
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
    /// Move, turn and scale the set by `delta` (a pose relative to where the set was).
    Transform {
        set: HandleSet,
        delta: TransformValue,
    },
    /// Remove the set.
    Delete { set: HandleSet },
}

/// Why an edit was not applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditError {
    /// The kind does not edit its sub-objects (yet).
    Unsupported,
}

/// Applies `edit` to `object`'s sub-objects through the kind that holds them and returns the edit
/// that undoes it (the history entry). The proxy move of the editor ends here.
pub fn commit_instance_edit(
    world: &mut World,
    object: Entity,
    edit: &InstanceEdit,
) -> Result<InstanceEdit, EditError> {
    let apply = pulsar_plugins::registered::<PickRegistration>()
        .find_map(|registration| registration.sub_objects.and_then(|fns| fns.apply));
    match apply {
        Some(apply) => apply(world, object, edit),
        None => Err(EditError::Unsupported),
    }
}

/// An unlisted entity at the pose of the first selected sub-object of `layer` (its
/// [`InstanceSelection`]), holding the selection; `None` without one.
pub fn spawn_instance_proxy(world: &mut World, layer: Entity) -> Option<Entity> {
    let set = world.get::<InstanceSelection>(layer)?.set.clone();
    let info = describe_sub_object(world, layer, set.iter().next()?)?;
    let at = world_transform_of(world, layer)?;
    // The object-local pose into the world: scale, then the object's rotation, then its position.
    let scale = Vec3::from_array(at.scale);
    let local = Vec3::new(
        info.position[0] as f32,
        info.position[1] as f32,
        info.position[2] as f32,
    );
    let moved = rotation_matrix(at) * (local * scale);
    let proxy = world.spawn();
    world.insert(
        proxy,
        Transform::new(TransformValue {
            position: [
                at.position[0] + f64::from(moved.x),
                at.position[1] + f64::from(moved.y),
                at.position[2] + f64::from(moved.z),
            ],
            rotation: info.rotation,
            scale: info.scale,
        }),
    );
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

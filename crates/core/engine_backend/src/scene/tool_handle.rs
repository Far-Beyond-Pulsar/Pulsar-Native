//! A tool's handle: an unlisted entity the editor's gizmo holds in place of the
//! object it belongs to, so a tool mode can have the gizmo move what is
//! selected inside an object without a gizmo of its own. It has no `StableId`,
//! so the hierarchy and the level save never see it. The mode that placed it
//! reads where the gizmo left it, and removes it when it is done.

use crate::scene::{Transform, TransformValue, Transient, Visibility};
use pulsar_scene_model::holders::holders;
use pulsar_scenedb::{Entity, World};

/// Marks a tool's handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolHandle {
    /// While this object is selected, the gizmo acts on the handle.
    pub owner: Entity,
}

/// The handle that stands in for one of `selection`, if there is one.
pub fn tool_handle_of(world: &World, selection: &[Entity]) -> Option<Entity> {
    holders::<ToolHandle>(world).into_iter().find(|&entity| {
        world
            .get::<ToolHandle>(entity)
            .is_some_and(|handle| selection.contains(&handle.owner))
    })
}

/// A new handle of `owner` at the world pose `pose`.
pub fn spawn_tool_handle(world: &mut World, owner: Entity, pose: TransformValue) -> Entity {
    let entity = world.spawn();
    world.insert(entity, Transform::new(pose));
    world.insert(
        entity,
        Visibility {
            visible: true,
            locked: false,
        },
    );
    world.insert(entity, Transient);
    world.insert(entity, ToolHandle { owner });
    entity
}

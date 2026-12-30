//! Drop to floor: each selected object falls, or rises, until its lowest point
//! rests on the surface below its middle.

use glam::DVec3;
use pulsar_scenedb::{Entity, World};

use super::Surfaces;
use crate::scene::hierarchy_transform::{local_for_entity, world_transform_of, write_transforms};
use crate::scene::{SceneWorldExt, Transform, TransformValue, Visibility};
use crate::subsystems::render::helio_renderer::snap_subtree;

/// Drops the selected objects, and returns each one that moved with the
/// (parent-relative) transform it had, for one undo step. Selected objects
/// fall past each other. Waits for geometry that must be read.
pub fn drop_to_floor(world: &mut World) -> Vec<(Entity, TransformValue)> {
    let selection = world.selection();
    let movable = |world: &World, entity: Entity| {
        world.is_shown(entity) && world.get::<Visibility>(entity).is_some_and(|v| !v.locked)
    };
    // An object inside another selected one falls with it.
    let roots: Vec<Entity> = selection
        .iter()
        .copied()
        .filter(|&entity| {
            let mut at = world.parent_of(entity);
            while let Some(parent) = at {
                if selection.contains(&parent) {
                    return false;
                }
                at = world.parent_of(parent);
            }
            movable(world, entity)
        })
        .collect();
    let dragged = snap_subtree(world, &roots);
    let mut surfaces = Surfaces::collect(world, &|entity| dragged.contains(&entity));
    let mut moves = Vec::new();
    for root in roots {
        let Some(mut pose) = world_transform_of(world, root) else {
            continue;
        };
        let own = snap_subtree(world, &[root]);
        let bounds = Surfaces::collect(world, &|entity| !own.contains(&entity)).bounds();
        // An object with no content rests on its pivot.
        let position = DVec3::from_array(pose.position);
        let (min, max) = bounds.unwrap_or((position, position));
        let Some(floor) = surfaces.height_below(world, (min + max) * 0.5) else {
            continue;
        };
        let fall = floor - min.y;
        if fall.abs() < 1e-5 {
            continue;
        }
        let Some(before) = world.get::<Transform>(root).map(|t| t.load()) else {
            continue;
        };
        pose.position[1] += fall;
        moves.push((root, before, local_for_entity(world, root, pose)));
    }
    let writes: Vec<_> = moves
        .iter()
        .map(|&(entity, _, next)| (entity, next))
        .collect();
    write_transforms(world, &writes);
    moves
        .into_iter()
        .map(|(entity, before, _)| (entity, before))
        .collect()
}

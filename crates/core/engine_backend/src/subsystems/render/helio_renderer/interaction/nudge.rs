//! Moving the selection without a cursor (a game controller): the same
//! objects a translate gizmo drag moves, carried by world-space offsets, and
//! ended the same way, so it is one undo step.
use super::{location_step, DragTarget, SceneInteraction};
use crate::scene::hierarchy_transform::{local_for_entity, world_transform_of, write_transforms};
use crate::scene::pivots::pivot_offset_of;
use crate::scene::{SceneWorldExt, Transform, TransformValue, Visibility};
use glam::DVec3;
use pulsar_scenedb::{Entity, World};

/// A move in progress.
#[derive(Debug)]
pub(super) struct Nudge {
    /// The selection when it began: a change ends it.
    selection: Vec<Entity>,
    targets: Vec<DragTarget>,
    /// The shared pivot when it began, in the world.
    pivot: DVec3,
    /// How far it was asked to go, before snapping.
    travel: DVec3,
}

/// `travel` from `pivot`, snapped as a gizmo drag snaps: the pivot lands on
/// the `step` grid. An axis asked for less than half a step stays where it
/// was, so moving along the ground does not shift the height onto the grid.
fn snapped_travel(pivot: DVec3, travel: DVec3, step: f64) -> DVec3 {
    // Snapping is off.
    if step <= 0.0 {
        return travel;
    }
    let mut snapped = DVec3::ZERO;
    for axis in 0..3 {
        if travel[axis].abs() >= step * 0.5 {
            snapped[axis] = ((pivot[axis] + travel[axis]) / step).round() * step - pivot[axis];
        }
    }
    snapped
}

/// Whether the editor may move `entity`: shown, not locked, and not part of a
/// sublevel's content, which belongs to the sublevel's own file.
pub(super) fn movable(world: &World, entity: Entity) -> bool {
    world.is_shown(entity)
        && world.get::<Visibility>(entity).is_some_and(|v| !v.locked)
        && world
            .get::<crate::scene::level_instances::LevelInstanceMember>(entity)
            .is_none()
}

impl SceneInteraction {
    /// The primary object and pivot of the selection, when there is something
    /// in it to move.
    pub fn movable_selection(&self, world: &World) -> Option<(Entity, DVec3)> {
        let targets = self.selection_targets(world)?;
        let primary = world.selected_entity()?;
        Some((primary, DVec3::from_array(targets.pivot.position)))
    }

    pub fn is_nudging(&self) -> bool {
        self.nudge.is_some()
    }

    /// Whether the move in progress still moves what is selected.
    pub fn nudge_matches_selection(&self, world: &World) -> bool {
        self.nudge.as_ref().is_some_and(|nudge| {
            nudge.selection == world.selection()
                && nudge
                    .targets
                    .iter()
                    .all(|target| movable(world, target.entity))
        })
    }

    /// Start moving the selection. False when nothing in it can move.
    pub fn begin_nudge(&mut self, world: &World) -> bool {
        let Some(targets) = self.selection_targets(world) else {
            return false;
        };
        let moved = targets
            .objects
            .iter()
            .map(|&(entity, world_pose)| DragTarget {
                entity,
                initial: world_pose,
                initial_local: world
                    .get::<Transform>(entity)
                    .map_or(world_pose, |t| t.load()),
                pivot_offset: pivot_offset_of(world, entity),
            })
            .collect();
        self.nudge = Some(Nudge {
            selection: world.selection(),
            targets: moved,
            pivot: DVec3::from_array(targets.pivot.position),
            travel: DVec3::ZERO,
        });
        self.publish_moving();
        true
    }

    /// Carry the move in progress `delta` further (world space). Whether any
    /// object changed place. Each call places the objects from where they
    /// started, so a long move accumulates no rounding.
    pub fn nudge_by(&mut self, world: &World, delta: DVec3) -> bool {
        let Some(nudge) = self.nudge.as_mut() else {
            return false;
        };
        nudge.travel += delta;
        let step = f64::from(location_step());
        let travel = snapped_travel(nudge.pivot, nudge.travel, step);
        let mut moves = Vec::with_capacity(nudge.targets.len());
        for target in &nudge.targets {
            let mut moved = target.initial;
            moved.position = (DVec3::from_array(target.initial.position) + travel).to_array();
            if world_transform_of(world, target.entity) != Some(moved) {
                moves.push((target.entity, local_for_entity(world, target.entity, moved)));
            }
        }
        write_transforms(world, &moves);
        !moves.is_empty()
    }

    /// End the move in progress: each object with the (parent-relative)
    /// transform it started from, as [`Self::finish_drag`] reports one.
    pub fn finish_nudge(&mut self) -> Option<Vec<(Entity, TransformValue)>> {
        let nudge = self.nudge.take()?;
        self.publish_moving();
        Some(
            nudge
                .targets
                .into_iter()
                .map(|target| (target.entity, target.initial_local))
                .collect(),
        )
    }

    /// Put every object of the move in progress back and forget it.
    pub fn cancel_nudge(&mut self, world: &World) -> bool {
        let Some(mut started) = self.finish_nudge() else {
            return false;
        };
        started.retain(|&(entity, before)| {
            world
                .get::<Transform>(entity)
                .is_some_and(|now| now.load() != before)
        });
        write_transforms(world, &started);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untouched_axes_keep_their_place_off_the_grid() {
        let pivot = DVec3::new(0.4, 2.3, -7.6);
        let travel = snapped_travel(pivot, DVec3::new(2.0, 0.0, 0.3), 1.0);
        assert!(
            (travel - DVec3::new(1.6, 0.0, 0.0)).length() < 1e-9,
            "{travel:?}"
        );
    }

    #[test]
    fn a_moved_axis_lands_on_the_snap_grid() {
        let pivot = DVec3::new(0.25, 0.0, 0.0);
        let end = pivot + snapped_travel(pivot, DVec3::new(-1.7, 0.0, 0.0), 0.5);
        assert!((end.x - -1.5).abs() < 1e-9, "{end:?}");
    }
}

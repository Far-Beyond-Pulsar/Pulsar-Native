//! Following the cursor while a gizmo handle is held: solving the dragged
//! pose, snapping it, and carrying it to every object of a group.
use super::math::{axis_param, projected_ring_angle, ray_plane_intersection, rotation_quat};
use super::{
    gizmo_basis, DragState, Handle, SceneInteraction, HANDLE_PIXELS, LOCATION_SNAP, ROTATION_SNAP,
    SCALE_SNAP,
};
use crate::scene::hierarchy_transform::{
    local_for_entity, set_world_transform, world_transform_of, write_transforms,
};
use crate::scene::pivots::{pivot_point, position_for_pivot};
use crate::scene::{GizmoType, SceneWorldExt, TransformValue, Visibility};
use glam::{DVec3, EulerRot, Mat3, Quat, Vec2, Vec3};
use pulsar_scenedb::{Entity, World};
use std::sync::atomic::Ordering;

/// The cursor ray and the gizmo frame a drag is solved in (view coordinates).
pub(super) struct DragRay {
    o: Vec3,
    d: Vec3,
    pub(super) cursor: Vec2,
    pivot: Vec3,
    pub(super) basis: Mat3,
}

impl DragRay {
    /// `o` in the coordinates of the view the drag began in.
    pub(super) fn new(drag: &DragState, o: Vec3, d: Vec3) -> Option<Self> {
        Some(Self {
            o,
            d,
            cursor: drag.view.cursor(o, d)?,
            pivot: drag.view.relative(drag.initial.position),
            basis: gizmo_basis(drag.mode, drag.initial, drag.world_axes),
        })
    }
}

/// The rotation drag angle rounded to the rotation snap step, in radians.
pub(super) fn snapped_rotation_angle(angle: f32) -> f32 {
    let snap_step = f32::from_bits(ROTATION_SNAP.load(Ordering::Relaxed)).to_radians();
    (angle / snap_step).round() * snap_step
}

fn euler_degrees(q: Quat) -> [f32; 3] {
    let (y, x, z) = q.to_euler(EulerRot::YXZ);
    [x.to_degrees(), y.to_degrees(), z.to_degrees()]
}

/// World-space travel along the grabbed axis, from the ray/axis solve.
/// `None` when the axis is edge-on to the view, so the drag holds its last
/// value instead of jumping.
fn axis_travel(drag: &DragState, ray: &DragRay) -> Option<f32> {
    match drag.handle {
        Handle::Axis(i) if drag.mode != GizmoType::Rotate => {
            let t = axis_param(ray.o, ray.d, ray.pivot, ray.basis.col(i), drag.view.forward)?;
            Some(t - drag.axis_start)
        }
        _ => Some(0.0),
    }
}

fn translated_position(drag: &DragState, ray: &DragRay, axis_travel: f32) -> Option<[f64; 3]> {
    let movement = match drag.handle {
        Handle::Axis(i) => ray.basis.col(i) * axis_travel,
        _ => ray_plane_intersection(ray.o, ray.d, ray.pivot, drag.plane_normal)? - drag.plane_start,
    };
    Some(drag.view.world(ray.pivot + movement))
}

fn scaled(drag: &DragState, delta: Vec2, axis_travel: f32) -> [f32; 3] {
    let factor = (1.0
        + if drag.handle == Handle::Center {
            (delta.x - delta.y) / HANDLE_PIXELS
        } else {
            axis_travel / drag.length
        })
    .max(0.001);
    let mut scale = drag.initial.scale;
    for (i, scale) in scale.iter_mut().enumerate() {
        if drag.handle == Handle::Center || drag.handle == Handle::Axis(i) {
            *scale = (*scale * factor).max(0.001);
        }
    }
    scale
}

/// The rotation (degrees) after the ring angle under the cursor, advancing
/// the drag's accumulated angle.
fn rotated(drag: &mut DragState, ray: &DragRay) -> Option<[f32; 3]> {
    let Handle::Axis(i) = drag.handle else {
        return None;
    };
    // Resolve every drag against the same projected ring that is
    // visible on screen. A ray-plane angle becomes ill-conditioned
    // as the ring tilts toward edge-on, which is where the old
    // path caused the actual transform to jump while the ring
    // indicator kept following the cursor.
    let angle = projected_ring_angle(
        drag.view,
        ray.pivot,
        ray.basis,
        i,
        drag.length,
        ray.cursor,
        drag.previous_angle,
    )?;
    let angle_delta = (angle - drag.previous_angle + std::f32::consts::PI)
        .rem_euclid(std::f32::consts::TAU)
        - std::f32::consts::PI;
    drag.angle += angle_delta;
    drag.previous_angle = angle;
    let snapped_angle = snapped_rotation_angle(drag.angle);
    // The turn is about the grabbed ring's axis, whether that is the
    // object's own or the world's.
    let turn = Quat::from_axis_angle(ray.basis.col(i).normalize(), snapped_angle);
    Some(euler_degrees(turn * rotation_quat(drag.initial)))
}

/// The dragged pose before snapping, or `None` to leave the drag unchanged.
pub(super) fn solve_drag(
    drag: &mut DragState,
    current: TransformValue,
    ray: &DragRay,
) -> Option<TransformValue> {
    let delta = ray.cursor - drag.start;
    let axis_travel = axis_travel(drag, ray)?;
    let mut next = current;
    match drag.mode {
        GizmoType::Translate => next.position = translated_position(drag, ray, axis_travel)?,
        GizmoType::Scale => next.scale = scaled(drag, delta, axis_travel),
        GizmoType::Rotate => next.rotation = rotated(drag, ray)?,
        GizmoType::None => return None,
    }
    Some(next)
}

fn snap(mode: GizmoType, next: &mut TransformValue) {
    match mode {
        GizmoType::Translate => {
            // Snapped in world space, in f64.
            let step = f64::from(f32::from_bits(LOCATION_SNAP.load(Ordering::Relaxed)));
            for value in &mut next.position {
                *value = (*value / step).round() * step;
            }
        }
        GizmoType::Scale => {
            let step = f32::from_bits(SCALE_SNAP.load(Ordering::Relaxed));
            for value in &mut next.scale {
                *value = ((*value / step).round() * step).max(0.001);
            }
        }
        GizmoType::Rotate | GizmoType::None => {}
    }
}

impl SceneInteraction {
    /// Follow the ray from `o` (world) along `d` with the handle held.
    /// Shared writes only: a scene read lock is enough.
    pub fn update_drag(&mut self, world: &World, o: DVec3, d: Vec3) {
        let Some(mut drag) = self.drag else {
            return;
        };
        // In the coordinates of the view the drag began in.
        let o = drag.view.relative(o.to_array());
        if !self.drag_targets_still_movable(world, &drag) {
            self.cancel_drag();
            return;
        }
        let Some(current) = self.drag_current_pose(world, &drag) else {
            self.cancel_drag();
            return;
        };
        let Some(ray) = DragRay::new(&drag, o, d) else {
            return;
        };
        let Some(mut next) = solve_drag(&mut drag, current, &ray) else {
            return;
        };
        let solved = DVec3::from_array(next.position);
        match self.snapped_position(world, &drag, &ray, solved) {
            Some(position) => next.position = position.to_array(),
            None => snap(drag.mode, &mut next),
        }
        self.drag = Some(drag);
        self.hovered = Some(drag.handle);
        if !drag.group {
            let target = self.drag_targets[0];
            // The handles sit on the pivot: a translate carries it to the
            // solved position, a turn or a stretch holds it where it was. The
            // object's position follows from where its pivot must be.
            let pivot = match drag.mode {
                GizmoType::Translate => next.position,
                _ => drag.initial.position,
            };
            let mut object = next;
            object.position = position_for_pivot(&object, target.pivot_offset, pivot);
            if object != current {
                set_world_transform(world, target.entity, object);
            }
            return;
        }
        self.apply_group_drag(world, &drag, next);
    }

    /// A selection change, or a hidden or locked target, ends the drag.
    fn drag_targets_still_movable(&self, world: &World, drag: &DragState) -> bool {
        let movable = |entity: Entity| {
            world.is_shown(entity) && world.get::<Visibility>(entity).is_some_and(|v| !v.locked)
        };
        world.selected_entity() == drag.primary
            && self
                .drag_targets
                .iter()
                .all(|target| movable(target.entity))
    }

    /// The pose the handles move: one object's live transform, or the
    /// group's pivot as the drag began (each frame is applied from the
    /// starting poses, so a group never accumulates rounding).
    pub(super) fn drag_current_pose(
        &self,
        world: &World,
        drag: &DragState,
    ) -> Option<TransformValue> {
        if drag.group {
            Some(drag.initial)
        } else {
            world_transform_of(world, self.drag_targets[0].entity)
        }
    }

    /// The pivot's change, carried to every object about the pivot.
    fn apply_group_drag(&self, world: &World, drag: &DragState, next: TransformValue) {
        let pivot_start = DVec3::from_array(drag.initial.position);
        let travel = DVec3::from_array(next.position) - pivot_start;
        let turn = rotation_quat(next);
        let stretch = Vec3::from_array(next.scale);
        // Written as one commit, so a frame uploads the whole group or none
        // of it. No target is inside another, so each local pose is
        // independent of the others' writes.
        let mut moves = Vec::with_capacity(self.drag_targets.len());
        for target in &self.drag_targets {
            let start = target.initial;
            // Each object's own pivot is the point the group turns or
            // stretches about the shared pivot; its position follows from it.
            let own_pivot = pivot_point(&start, target.pivot_offset);
            let offset = (DVec3::from_array(own_pivot) - pivot_start).as_vec3();
            let mut moved = start;
            match drag.mode {
                GizmoType::Translate => {
                    moved.position = (DVec3::from_array(start.position) + travel).to_array();
                }
                GizmoType::Rotate => {
                    moved.rotation = euler_degrees(turn * rotation_quat(start));
                    let pivot = (pivot_start + (turn * offset).as_dvec3()).to_array();
                    moved.position = position_for_pivot(&moved, target.pivot_offset, pivot);
                }
                GizmoType::Scale => {
                    for axis in 0..3 {
                        moved.scale[axis] = (start.scale[axis] * stretch[axis]).max(0.001);
                    }
                    let pivot = (pivot_start + (offset * stretch).as_dvec3()).to_array();
                    moved.position = position_for_pivot(&moved, target.pivot_offset, pivot);
                }
                GizmoType::None => {}
            }
            if world_transform_of(world, target.entity) != Some(moved) {
                moves.push((target.entity, local_for_entity(world, target.entity, moved)));
            }
        }
        write_transforms(world, &moves);
    }
}

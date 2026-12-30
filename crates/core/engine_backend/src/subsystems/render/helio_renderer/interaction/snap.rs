//! Surface and vertex snapping of a move drag: the dragged objects rest on
//! the surface under them, or a corner of them lands on another's corner,
//! instead of the pivot landing on the grid.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use glam::{DVec3, Vec2, Vec3};
use pulsar_scenedb::{Entity, World};

use super::drag_update::{solve_drag, DragRay};
use super::{DragState, Handle, SceneInteraction, View};
use crate::scene::pick::{self, Surfaces};
use crate::scene::{GizmoType, SceneWorldExt};
use pulsar_scene_model::hierarchy_transform::world_matrix_of;

static SURFACE_SNAP: AtomicBool = AtomicBool::new(false);
static VERTEX_SNAP: AtomicBool = AtomicBool::new(false);

/// Rest what a move drags on the surface under it.
pub fn set_surface_snap(on: bool) {
    SURFACE_SNAP.store(on, Ordering::Relaxed);
}

/// Snap a corner of what a move drags to another object's corner, while on
/// (a key is held).
pub fn set_vertex_snap(on: bool) {
    VERTEX_SNAP.store(on, Ordering::Relaxed);
}

/// How near on screen a corner must be to the cursor to be snapped to.
const VERTEX_PIXELS: f32 = 14.0;
/// The most corners read of one object, so that a dense mesh does not stall
/// the drag.
const MOST_VERTICES: usize = 200_000;

/// What a drag needs to snap, gathered as it goes.
#[derive(Debug, Default)]
pub(super) struct SnapState {
    /// The dragged objects and all inside them.
    dragged: Vec<Entity>,
    /// How far the pivot is above the lowest point of what is dragged.
    lift: f64,
    /// How tall what is dragged is.
    height: f64,
    /// Where the surface probe of this move hit.
    pub(super) surface_hit: Option<DVec3>,
    /// Corners of what is dragged, from the pivot; read on the first vertex snap.
    own: Option<Vec<DVec3>>,
    /// Corners of other objects, read when the cursor first comes over one.
    others: HashMap<Entity, Vec<DVec3>>,
}

impl SnapState {
    /// Measured as the drag begins, while everything stands where it started.
    pub(super) fn begin(world: &World, roots: &[Entity], pivot: DVec3) -> Self {
        // Only objects snap: a tool's handle or a sub-object's proxy stands
        // for something inside an object, which it would snap to.
        let selection = world.selection();
        if !roots.iter().all(|root| selection.contains(root)) {
            return Self::default();
        }
        let dragged = subtree(world, roots);
        let bounds = Surfaces::collect(world, &|entity| !dragged.contains(&entity)).bounds();
        let (lift, height) =
            bounds.map_or((0.0, 0.0), |(min, max)| (pivot.y - min.y, max.y - min.y));
        Self {
            dragged,
            lift,
            height,
            ..Self::default()
        }
    }
}

/// `roots` and every object inside them.
pub(crate) fn subtree(world: &World, roots: &[Entity]) -> Vec<Entity> {
    world
        .query::<&crate::scene::StableId>()
        .filter_map(|(entity, _)| {
            let mut at = Some(entity);
            while let Some(current) = at {
                if roots.contains(&current) {
                    return Some(entity);
                }
                at = world.parent_of(current);
            }
            None
        })
        .collect()
}

/// The corners of the content of the objects `wanted` accepts, in the world,
/// by object.
fn corners(world: &World, wanted: &dyn Fn(Entity) -> bool) -> HashMap<Entity, Vec<DVec3>> {
    let mut found: HashMap<Entity, Vec<DVec3>> = HashMap::new();
    pick::content_triangles(world, wanted, &mut |entity, triangle| {
        let Some(into_world) = world_matrix_of(world, entity) else {
            return true;
        };
        let points = found.entry(entity).or_default();
        if points.len() < MOST_VERTICES {
            points.extend(triangle.map(|corner| into_world.transform_point3(corner.as_dvec3())));
        }
        true
    });
    found
}

/// The one of `points` drawn nearest `cursor`, with its distance in pixels.
fn nearest_on_screen(
    view: View,
    points: impl Iterator<Item = DVec3>,
    cursor: Vec2,
) -> Option<(f32, DVec3)> {
    points
        .filter_map(|point| {
            let screen = view.project(view.relative(point.to_array()))?;
            Some((screen.distance(cursor), point))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
}

/// Whether the drag moves along the ground, so that resting on a surface can
/// set its height.
fn level_handle(drag: &DragState, basis: glam::Mat3) -> bool {
    match drag.handle {
        Handle::Center => true,
        Handle::Axis(i) => basis.col(i).y.abs() < 0.1,
        Handle::Plane(i) => basis.col(i).y.abs() > 0.9,
    }
}

impl SceneInteraction {
    /// The ray whose hit [`Self::set_surface_hit`] wants for this move, and
    /// the objects it passes through: `None` unless a move resting on
    /// surfaces is under way. `o` and `d` are the cursor's ray.
    pub(crate) fn surface_probe(
        &self,
        world: &World,
        o: DVec3,
        d: Vec3,
    ) -> Option<(DVec3, Vec3, &[Entity])> {
        let mut drag = self.drag?;
        if drag.mode != GizmoType::Translate
            || !SURFACE_SNAP.load(Ordering::Relaxed)
            || VERTEX_SNAP.load(Ordering::Relaxed)
            || self.snapping.dragged.is_empty()
        {
            return None;
        }
        let ray = DragRay::new(&drag, drag.view.relative(o.to_array()), d)?;
        if !level_handle(&drag, ray.basis) {
            return None;
        }
        let dragged = self.snapping.dragged.as_slice();
        if drag.handle == Handle::Center {
            return Some((o, d, dragged));
        }
        // Straight down from above where the handle would put the object.
        let current = self.drag_current_pose(world, &drag)?;
        let solved = DVec3::from_array(solve_drag(&mut drag, current, &ray)?.position);
        let above = solved + DVec3::Y * (self.snapping.height - self.snapping.lift + 0.5);
        Some((above, Vec3::NEG_Y, dragged))
    }

    pub(crate) fn set_surface_hit(&mut self, hit: Option<DVec3>) {
        self.snapping.surface_hit = hit;
    }

    /// Where the pivot goes when this move snaps to a corner or a surface;
    /// `None` leaves the grid to snap it. `solved` is where the handle alone
    /// would put it.
    pub(super) fn snapped_position(
        &mut self,
        world: &World,
        drag: &DragState,
        ray: &DragRay,
        solved: DVec3,
    ) -> Option<DVec3> {
        if drag.mode != GizmoType::Translate || self.snapping.dragged.is_empty() {
            return None;
        }
        if VERTEX_SNAP.load(Ordering::Relaxed) {
            return self.vertex_snapped(world, drag, ray);
        }
        if !SURFACE_SNAP.load(Ordering::Relaxed) || !level_handle(drag, ray.basis) {
            return None;
        }
        let hit = self.snapping.surface_hit?;
        let y = hit.y + self.snapping.lift;
        Some(if drag.handle == Handle::Center {
            DVec3::new(hit.x, y, hit.z)
        } else {
            DVec3::new(solved.x, y, solved.z)
        })
    }

    fn vertex_snapped(&mut self, world: &World, drag: &DragState, ray: &DragRay) -> Option<DVec3> {
        let initial = DVec3::from_array(drag.initial.position);
        if self.snapping.own.is_none() {
            // Kept from the pivot, so they hold wherever the drag has got to.
            let current = self
                .drag_current_pose(world, drag)
                .map_or(initial, |pose| DVec3::from_array(pose.position));
            let current = if drag.group {
                // A group's pose is where it began; read where an object is.
                let target = self.drag_targets.first()?;
                let moved = world_matrix_of(world, target.entity)?.w_axis.truncate();
                initial + (moved - DVec3::from_array(target.initial.position))
            } else {
                current
            };
            let dragged = &self.snapping.dragged;
            let own = corners(world, &|entity| dragged.contains(&entity));
            self.snapping.own = Some(
                own.into_values()
                    .flatten()
                    .map(|point| point - current)
                    .collect(),
            );
        }
        let own = self.snapping.own.as_ref()?;
        // The corner taken hold of: the one nearest where the press was.
        let grabbed = nearest_on_screen(drag.view, own.iter().map(|o| initial + *o), drag.start)
            .map_or(initial, |(_, point)| point);

        // Read the objects the cursor is over that were not read yet.
        let surfaces = Surfaces::collect(world, &|entity| {
            self.snapping.dragged.contains(&entity) || self.snapping.others.contains_key(&entity)
        });
        let near: Vec<Entity> = surfaces.near_screen(ray.cursor, VERTEX_PIXELS, |point| {
            drag.view.project(drag.view.relative(point.to_array()))
        });
        if !near.is_empty() {
            let mut read = corners(world, &|entity| near.contains(&entity));
            for entity in near {
                // An object with no triangles is not asked again.
                self.snapping
                    .others
                    .insert(entity, read.remove(&entity).unwrap_or_default());
            }
        }
        let others = self.snapping.others.values().flatten().copied();
        let (distance, target) = nearest_on_screen(drag.view, others, ray.cursor)?;
        if distance > VERTEX_PIXELS {
            return None;
        }
        let travel = target - grabbed;
        let axis = |i: usize| ray.basis.col(i).as_dvec3();
        let travel = match drag.handle {
            Handle::Axis(i) => axis(i) * travel.dot(axis(i)),
            Handle::Plane(i) => travel - axis(i) * travel.dot(axis(i)),
            Handle::Center => travel,
        };
        Some(initial + travel)
    }
}

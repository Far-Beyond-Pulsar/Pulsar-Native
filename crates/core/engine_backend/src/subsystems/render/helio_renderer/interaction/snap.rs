//! Surface and vertex snapping of a move drag: the dragged objects rest on
//! the surface under them, or a corner of them lands on another's corner,
//! instead of the pivot landing on the grid.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

use glam::{DMat4, DVec3, IVec2, Vec2, Vec3};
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
/// One move reads no further object once it has read this many objects or
/// [`MOST_VERTICES`] corners: the rest under the cursor come with later moves.
const OBJECTS_PER_MOVE: usize = 16;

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
    /// The corner of what is dragged that was taken hold of, where it began;
    /// found on the first vertex snap.
    grabbed: Option<DVec3>,
    /// The other objects whose corners are not read yet, with their boxes on
    /// the drag's screen.
    unread: Vec<(Entity, Vec2, Vec2)>,
    /// Corners of other objects, read when the cursor first comes over one:
    /// one for each screen pixel, so that finding the nearest costs the same
    /// however many there are.
    others: HashMap<IVec2, (Vec2, DVec3)>,
}

impl SnapState {
    /// Measured as the drag begins, while everything stands where it started.
    pub(super) fn begin(world: &World, roots: &[Entity], pivot: DVec3, view: View) -> Self {
        // Only objects snap: a tool's handle or a sub-object's proxy stands
        // for something inside an object, which it would snap to.
        let selection = world.selection();
        if !roots.iter().all(|root| selection.contains(root)) {
            return Self::default();
        }
        let dragged = subtree(world, roots);
        let others = Surfaces::collect(world, &|entity| dragged.contains(&entity));
        // The view is that of the press for the whole drag.
        let unread = others.screen_boxes(|point| view.project(view.relative(point.to_array())));
        let bounds = Surfaces::collect(world, &|entity| !dragged.contains(&entity)).bounds();
        let (lift, height) =
            bounds.map_or((0.0, 0.0), |(min, max)| (pivot.y - min.y, max.y - min.y));
        Self {
            dragged,
            lift,
            height,
            unread,
            ..Self::default()
        }
    }
}

/// `roots` and every object inside them.
pub(crate) fn subtree(world: &World, roots: &[Entity]) -> Vec<Entity> {
    let mut all = roots.to_vec();
    for &root in roots {
        all.extend(world.descendants_of(Some(root)));
    }
    // A root inside another root is listed twice.
    let mut seen = std::collections::HashSet::new();
    all.retain(|entity| seen.insert(*entity));
    all
}

/// The corners of the content of the objects `wanted`, in the world: at most
/// [`MOST_VERTICES`] of each. Gives how many there were.
fn corners(world: &World, wanted: &HashSet<Entity>, visit: &mut dyn FnMut(DVec3)) -> usize {
    let mut objects: HashMap<Entity, (Option<DMat4>, usize)> = HashMap::new();
    let (mut full, mut read) = (0, 0);
    pick::content_triangles(
        world,
        &|entity| wanted.contains(&entity),
        &mut |entity, triangle| {
            let (into_world, count) = objects
                .entry(entity)
                .or_insert_with(|| (world_matrix_of(world, entity), 0));
            let Some(into_world) = into_world else {
                return true;
            };
            if *count < MOST_VERTICES {
                for corner in triangle {
                    visit(into_world.transform_point3(corner.as_dvec3()));
                }
                *count += 3;
                read += 3;
                full += usize::from(*count >= MOST_VERTICES);
            }
            full < wanted.len()
        },
    );
    read
}

/// Where `view` draws `point`.
fn on_screen(view: View, point: DVec3) -> Option<Vec2> {
    view.project(view.relative(point.to_array()))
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
        let grabbed = match self.snapping.grabbed {
            Some(grabbed) => grabbed,
            None => {
                let grabbed = self.grabbed_corner(world, drag)?;
                *self.snapping.grabbed.insert(grabbed)
            }
        };
        self.read_under(world, drag.view, ray.cursor);
        let target = self.snapping.nearest_corner(ray.cursor)?;
        let travel = target - grabbed;
        let axis = |i: usize| ray.basis.col(i).as_dvec3();
        let travel = match drag.handle {
            Handle::Axis(i) => axis(i) * travel.dot(axis(i)),
            Handle::Plane(i) => travel - axis(i) * travel.dot(axis(i)),
            Handle::Center => travel,
        };
        Some(initial + travel)
    }

    /// The corner of what is dragged nearest where the press was, at where the
    /// drag began; the pivot when there is none.
    fn grabbed_corner(&self, world: &World, drag: &DragState) -> Option<DVec3> {
        let initial = DVec3::from_array(drag.initial.position);
        // Corners are kept from the pivot, wherever the drag has got to.
        let current = if drag.group {
            // A group's pose is where it began; read where an object is.
            let target = self.drag_targets.first()?;
            let moved = world_matrix_of(world, target.entity)?.w_axis.truncate();
            initial + (moved - DVec3::from_array(target.initial.position))
        } else {
            self.drag_current_pose(world, drag)
                .map_or(initial, |pose| DVec3::from_array(pose.position))
        };
        let dragged = self.snapping.dragged.iter().copied().collect();
        let mut nearest: Option<(f32, DVec3)> = None;
        corners(world, &dragged, &mut |point| {
            let point = initial + (point - current);
            let Some(screen) = on_screen(drag.view, point) else {
                return;
            };
            let distance = screen.distance(drag.start);
            if nearest.is_none_or(|(least, _)| distance < least) {
                nearest = Some((distance, point));
            }
        });
        Some(nearest.map_or(initial, |(_, point)| point))
    }

    /// Read the corners of the objects the cursor is over that were not read
    /// yet, a few of them a move.
    fn read_under(&mut self, world: &World, view: View, cursor: Vec2) {
        let (mut at, mut objects, mut read) = (0, 0, 0);
        while at < self.snapping.unread.len() && objects < OBJECTS_PER_MOVE && read < MOST_VERTICES
        {
            let (entity, low, high) = self.snapping.unread[at];
            let is_over =
                cursor.cmpge(low - VERTEX_PIXELS).all() && cursor.cmple(high + VERTEX_PIXELS).all();
            if !is_over {
                at += 1;
                continue;
            }
            // Read once, whether or not it has any triangles.
            self.snapping.unread.swap_remove(at);
            objects += 1;
            let others = &mut self.snapping.others;
            read += corners(world, &HashSet::from([entity]), &mut |point| {
                if let Some(screen) = on_screen(view, point) {
                    let pixel = screen.round().as_ivec2();
                    others.entry(pixel).or_insert((screen, point));
                }
            });
        }
    }
}

impl SnapState {
    /// The corner drawn nearest `cursor`, within [`VERTEX_PIXELS`] of it.
    fn nearest_corner(&self, cursor: Vec2) -> Option<DVec3> {
        let centre = cursor.round().as_ivec2();
        let reach = VERTEX_PIXELS.ceil() as i32 + 1;
        let mut nearest: Option<(f32, DVec3)> = None;
        for x in -reach..=reach {
            for y in -reach..=reach {
                let pixel = centre.saturating_add(IVec2::new(x, y));
                let Some(&(screen, point)) = self.others.get(&pixel) else {
                    continue;
                };
                let distance = screen.distance(cursor);
                if distance <= nearest.map_or(VERTEX_PIXELS, |(least, _)| least) {
                    nearest = Some((distance, point));
                }
            }
        }
        nearest.map(|(_, point)| point)
    }
}

#[cfg(test)]
impl SceneInteraction {
    /// [`Self::vertex_snapped`] with the cursor's ray along `d` from the origin,
    /// without the key that turns it on, which other tests would feel.
    pub(super) fn snapped_to_corner_under(&mut self, world: &World, d: Vec3) -> Option<DVec3> {
        let drag = self.drag?;
        let ray = DragRay::new(&drag, drag.view.relative([0.0; 3]), d)?;
        self.vertex_snapped(world, &drag, &ray)
    }
}

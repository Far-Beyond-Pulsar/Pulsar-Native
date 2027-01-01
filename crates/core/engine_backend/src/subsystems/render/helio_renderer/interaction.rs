//! Transform handles with shared solid geometry for drawing and picking.
mod drag_update;
mod gizmo_draw;
mod math;
mod nudge;
mod pick_query;
mod picking;
mod registrations;
mod snap;
#[cfg(test)]
mod tests;

pub use pick_query::{PendingPick, PickQuery, PickedObject};
pub use registrations::{ViewIconImageRegistration, ViewIconRegistration};
pub(crate) use snap::subtree;
pub use snap::{set_surface_snap, set_vertex_snap};

use super::gizmo_geometry::{shapes, Handle};
use crate::scene::hierarchy_transform::world_transform_of;
use crate::scene::pick;
use crate::scene::pivots::{pivot_offset_of, pivot_point};
use crate::scene::{GizmoType, SceneWorldExt, Transform, TransformValue};
use glam::{DVec3, Mat3, Mat4, Vec2, Vec3};
use math::{
    axis_param, projected_ring_initial_angle, ray_plane_intersection, rotation_matrix,
    triangle_distance,
};
use pulsar_scenedb::{Entity, World};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::Arc;

/// Whether one viewport's renderer is moving the selection for a person: a
/// gizmo handle is held, or a controller is carrying it. The renderer writes
/// it, and the editor reads it without waiting for the renderer, which is
/// locked while a frame is drawn.
#[derive(Clone, Debug, Default)]
pub struct SelectionMove(Arc<AtomicBool>);

impl SelectionMove {
    pub fn in_progress(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    pub fn publish(&self, moving: bool) {
        self.0.store(moving, Ordering::Release);
    }
}

static LOCATION_SNAP: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
static ROTATION_SNAP: AtomicU32 = AtomicU32::new(15.0f32.to_bits());
static SCALE_SNAP: AtomicU32 = AtomicU32::new(0.1f32.to_bits());
/// Which axes the move and rotate handles are laid out on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GizmoSpace {
    /// The selected object's own.
    #[default]
    Local,
    /// The world's.
    World,
    /// The parent's of what is selected; the world's when nothing holds it, or
    /// when several objects with different parents are selected.
    Parent,
}

/// The [`GizmoSpace`] chosen, as its discriminant.
static GIZMO_SPACE: AtomicU8 = AtomicU8::new(0);

/// Lay the move and rotate handles on the axes of `space`. A drag in progress
/// keeps the axes it began with.
pub fn set_gizmo_space(space: GizmoSpace) {
    GIZMO_SPACE.store(space as u8, Ordering::Relaxed);
}

fn stored_gizmo_space() -> GizmoSpace {
    match GIZMO_SPACE.load(Ordering::Relaxed) {
        1 => GizmoSpace::World,
        2 => GizmoSpace::Parent,
        _ => GizmoSpace::Local,
    }
}

#[cfg(not(test))]
fn gizmo_space() -> GizmoSpace {
    stored_gizmo_space()
}

/// A test chooses for its own thread, so that tests beside it are not changed.
#[cfg(test)]
fn gizmo_space() -> GizmoSpace {
    TEST_GIZMO_SPACE
        .with(std::cell::Cell::get)
        .unwrap_or_else(stored_gizmo_space)
}

#[cfg(test)]
thread_local! {
    static TEST_GIZMO_SPACE: std::cell::Cell<Option<GizmoSpace>> =
        const { std::cell::Cell::new(None) };
    static TEST_GIZMO_PIVOT: std::cell::Cell<Option<GizmoPivot>> =
        const { std::cell::Cell::new(None) };
    static TEST_SNAP_OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The axes (as columns) the handles of `mode` are laid out on for an object
/// at `transform`, held by a parent turned as `parent`. Scale handles always
/// follow the object: a scale stretches an object along its own axes, so one
/// along a world axis of a turned object has no such transform.
fn gizmo_basis(
    mode: GizmoType,
    transform: TransformValue,
    space: GizmoSpace,
    parent: Option<Mat3>,
) -> Mat3 {
    if mode == GizmoType::Scale {
        return rotation_matrix(transform);
    }
    match space {
        GizmoSpace::Local => rotation_matrix(transform),
        GizmoSpace::World => Mat3::IDENTITY,
        GizmoSpace::Parent => parent.unwrap_or(Mat3::IDENTITY),
    }
}

/// Where the handles stand for several selected objects, and what they turn
/// and stretch about. One object's handles always stand on its own pivot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GizmoPivot {
    /// The average of the objects' pivots.
    #[default]
    Average,
    /// The middle of the box around everything selected.
    BoundsCenter,
    /// The pivot of the object picked last.
    Active,
    /// The average, but each object turns and stretches about its own pivot.
    Individual,
}

/// The [`GizmoPivot`] chosen, as its discriminant.
static GIZMO_PIVOT: AtomicU8 = AtomicU8::new(0);

/// Choose the pivot of a multi-object gizmo. A drag in progress keeps the one
/// it began with.
pub fn set_gizmo_pivot(pivot: GizmoPivot) {
    GIZMO_PIVOT.store(pivot as u8, Ordering::Relaxed);
}

fn gizmo_pivot() -> GizmoPivot {
    #[cfg(test)]
    if let Some(pivot) = TEST_GIZMO_PIVOT.with(std::cell::Cell::get) {
        return pivot;
    }
    match GIZMO_PIVOT.load(Ordering::Relaxed) {
        1 => GizmoPivot::BoundsCenter,
        2 => GizmoPivot::Active,
        3 => GizmoPivot::Individual,
        _ => GizmoPivot::Average,
    }
}

/// The value [`set_gizmo_snap_settings`](set_snap_settings) takes to turn a
/// snap off. Zero and other unusable values leave a snap as it is.
pub const SNAP_OFF: f32 = -1.0;

static LOCATION_SNAP_ON: AtomicBool = AtomicBool::new(true);
static ROTATION_SNAP_ON: AtomicBool = AtomicBool::new(true);
static SCALE_SNAP_ON: AtomicBool = AtomicBool::new(true);

/// The step a drag snaps to, or zero when that snap is off.
fn snap_step(step: &AtomicU32, on: &AtomicBool) -> f32 {
    #[cfg(test)]
    if TEST_SNAP_OFF.with(std::cell::Cell::get) {
        return 0.0;
    }
    if on.load(Ordering::Relaxed) {
        f32::from_bits(step.load(Ordering::Relaxed))
    } else {
        0.0
    }
}

fn location_step() -> f32 {
    snap_step(&LOCATION_SNAP, &LOCATION_SNAP_ON)
}

fn rotation_step() -> f32 {
    snap_step(&ROTATION_SNAP, &ROTATION_SNAP_ON)
}

fn scale_step() -> f32 {
    snap_step(&SCALE_SNAP, &SCALE_SNAP_ON)
}

/// The translation snap step in world units.
pub(super) fn location_snap() -> f32 {
    f32::from_bits(LOCATION_SNAP.load(Ordering::Relaxed))
}

pub(super) fn set_snap_settings(location: f32, rotation: f32, scale: f32) {
    for (value, step, on) in [
        (location, &LOCATION_SNAP, &LOCATION_SNAP_ON),
        (rotation, &ROTATION_SNAP, &ROTATION_SNAP_ON),
        (scale, &SCALE_SNAP, &SCALE_SNAP_ON),
    ] {
        if value == SNAP_OFF {
            on.store(false, Ordering::Relaxed);
        } else if value.is_finite() && value > 0.0 {
            step.store(value.to_bits(), Ordering::Relaxed);
            on.store(true, Ordering::Relaxed);
        }
    }
}
/// The tangent of half the vertical field of view of `matrix`, a
/// perspective times a rotation: the rotation keeps the length of the
/// projection's y row, `1 / tan(fov_y / 2)`.
fn tan_half_fov_y(matrix: Mat4) -> f32 {
    let row_y = Vec3::new(matrix.x_axis.y, matrix.y_axis.y, matrix.z_axis.y).length();
    if row_y.is_finite() && row_y > 1e-6 {
        1.0 / row_y
    } else {
        std::f32::consts::FRAC_PI_8.tan()
    }
}
const HANDLE_PIXELS: f32 = 112.0;
const PICK_MARGIN: f32 = 7.0;
#[derive(Clone, Copy, Debug)]
pub(super) struct View {
    /// The world point (f64) the view's coordinates are taken from: the
    /// eye. Positions here are f32 offsets from it, exact near the eye
    /// however far it is from the world's origin (on a planet an f32 world
    /// position steps by half a metre).
    pub(super) origin: DVec3,
    /// The eye in those coordinates.
    pub(super) position: Vec3,
    pub(super) forward: Vec3,
    pub(super) matrix: Mat4,
    pub(super) size: Vec2,
    pub(super) far: f32,
    /// Half the visible world height of an orthographic view; `0` for a
    /// perspective one.
    pub(super) ortho_half_height: f32,
    /// The tangent of half the perspective's vertical field of view (a lens
    /// may narrow or widen it), so the handles keep their size on screen.
    pub(super) tan_half_fov_y: f32,
}
impl Default for View {
    fn default() -> Self {
        Self {
            origin: DVec3::ZERO,
            position: Vec3::ZERO,
            forward: -Vec3::Z,
            matrix: Mat4::IDENTITY,
            size: Vec2::new(1600.0, 900.0),
            far: 10_000.0,
            ortho_half_height: 0.0,
            tan_half_fov_y: std::f32::consts::FRAC_PI_8.tan(),
        }
    }
}
impl View {
    /// World position `p` in the view's coordinates.
    pub(super) fn relative(self, p: [f64; 3]) -> Vec3 {
        (DVec3::from_array(p) - self.origin).as_vec3()
    }
    /// The world position of `v` (view coordinates).
    fn world(self, v: Vec3) -> [f64; 3] {
        (self.origin + v.as_dvec3()).to_array()
    }
    /// `v` as a debug line vertex: world space, in f64 (Helio draws debug
    /// geometry relative to its frame's origin).
    pub(super) fn vertex(self, v: Vec3) -> DVec3 {
        self.origin + v.as_dvec3()
    }
    pub(super) fn project(self, point: Vec3) -> Option<Vec2> {
        let p = self.matrix * point.extend(1.0);
        if p.w <= 0.001 || !p.is_finite() {
            return None;
        }
        Some(Vec2::new(p.x / p.w * 0.5 + 0.5, 0.5 - p.y / p.w * 0.5) * self.size)
    }
    fn cursor(self, o: Vec3, d: Vec3) -> Option<Vec2> {
        self.project(o + d * 100.0)
    }
    fn length(self, p: Vec3) -> Option<f32> {
        let depth = (p - self.position).dot(self.forward);
        (depth > 0.1 && depth < self.far)
            .then_some(self.world_height(depth) * HANDLE_PIXELS / self.size.y)
    }
    /// The visible world height at `depth` along the view. Orthographic: the
    /// same at every depth.
    pub(super) fn world_height(self, depth: f32) -> f32 {
        if self.ortho_half_height > 0.0 {
            2.0 * self.ortho_half_height
        } else {
            2.0 * depth * self.tan_half_fov_y
        }
    }
}
/// One object a gizmo drag moves.
#[derive(Clone, Copy, Debug)]
struct DragTarget {
    entity: Entity,
    /// Its transform in the world when the drag began.
    initial: TransformValue,
    /// Its own (parent-relative) transform then, which undo restores.
    initial_local: TransformValue,
    /// Its pivot, in its local space (`pivots`): what it turns and scales
    /// about.
    pivot_offset: [f32; 3],
}

/// What the gizmo acts on: the selected objects that can move, and the pose
/// its handles sit on.
struct GizmoTargets {
    /// Visible, unlocked selected objects, less any inside another of them
    /// (moving the outer one carries them). Never empty.
    objects: Vec<(Entity, TransformValue)>,
    /// One object: its own world transform, so the handles follow its axes,
    /// placed at its pivot. Several: the average of their pivots on world
    /// axes at unit scale, as Other engines and Blender place a multi-object gizmo
    /// by default.
    pivot: TransformValue,
    /// How the parent all of them share is turned, if they share one.
    parent: Option<Mat3>,
}

/// The middle of the box around what `objects` and what they hold show.
/// `None` when nothing of them has a shape.
fn bounds_center(world: &World, objects: &[(Entity, TransformValue)]) -> Option<DVec3> {
    let selected: std::collections::HashSet<Entity> = objects
        .iter()
        .flat_map(|&(entity, _)| subtree(world, &[entity]))
        .collect();
    let surfaces = crate::scene::pick::Surfaces::collect(world, &|e| !selected.contains(&e));
    let (low, high) = surfaces.bounds()?;
    Some((low + high) * 0.5)
}

/// How the one parent holding every one of `entities` is turned.
fn shared_parent_basis(world: &World, entities: &[Entity]) -> Option<Mat3> {
    let parent = world.parent_of(*entities.first()?)?;
    if entities.iter().any(|&e| world.parent_of(e) != Some(parent)) {
        return None;
    }
    world_transform_of(world, parent).map(rotation_matrix)
}

/// Whether the pointer of the viewport last moved over is on a gizmo handle. A process-wide
/// flag, so the UI thread reads it without waiting for a frame.
static HANDLE_UNDER_POINTER: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug)]
struct DragState {
    /// The primary selection when the drag began: a selection change ends it.
    primary: Option<Entity>,
    handle: Handle,
    mode: GizmoType,
    /// The gizmo's pose in the world when the drag began: what the handles
    /// are laid out on ([`GizmoTargets::pivot`]).
    initial: TransformValue,
    /// The axes the handles were laid out on then.
    basis: Mat3,
    /// Whether it moves several objects about a shared pivot
    /// ([`SceneInteraction::drag_targets`]) rather than one object's own pose.
    group: bool,
    /// Whether a group turns and stretches each object about its own pivot.
    individual: bool,
    view: View,
    length: f32,
    start: Vec2,
    plane_normal: Vec3,
    plane_start: Vec3,
    /// Where on the axis line the cursor grabbed it (axis handles only).
    axis_start: f32,
    previous_angle: f32,
    angle: f32,
}
#[derive(Debug)]
pub struct SceneInteraction {
    mode: GizmoType,
    /// The [`GizmoTargets::parent`] of the selection last hit-tested.
    parent_basis: Option<Mat3>,
    hovered: Option<Handle>,
    drag: Option<DragState>,
    /// The objects the drag in progress moves (empty without one).
    drag_targets: Vec<DragTarget>,
    /// What the drag in progress snaps to (`snap`).
    snapping: snap::SnapState,
    /// A move of the selection without a cursor (`nudge`).
    nudge: Option<nudge::Nudge>,
    /// Whether `drag` or `nudge` is held, for the editor.
    moving: SelectionMove,
    view: View,
    /// What bends the picture of `view` (`None`: nothing does).
    lens: Option<super::DrawnLens>,
}
impl Default for SceneInteraction {
    fn default() -> Self {
        Self {
            parent_basis: None,
            mode: GizmoType::None,
            hovered: None,
            drag: None,
            drag_targets: Vec::new(),
            snapping: snap::SnapState::default(),
            nudge: None,
            moving: SelectionMove::default(),
            view: View::default(),
            lens: None,
        }
    }
}
impl Drop for SceneInteraction {
    fn drop(&mut self) {
        self.moving.publish(false);
    }
}
impl SceneInteraction {
    /// A viewport's interaction, which says in `moving` whether it holds a move.
    pub fn reporting_to(moving: SelectionMove) -> Self {
        let mut interaction = Self::default();
        interaction.moving = moving;
        interaction
    }
    /// Say whether a move is held, after one began or ended.
    fn publish_moving(&self) {
        self.moving
            .publish(self.drag.is_some() || self.nudge.is_some());
    }
    pub fn set_mode(&mut self, mode: GizmoType) {
        if self.mode != mode {
            self.cancel_drag();
            self.mode = mode;
        }
    }
    /// The view from `eye` (world, f64) along `forward`; `matrix` is the
    /// view-projection with the eye at the origin.
    pub fn set_view(&mut self, eye: DVec3, forward: Vec3, matrix: Mat4, size: Vec2, far: f32) {
        self.view = View {
            origin: eye,
            position: Vec3::ZERO,
            forward,
            matrix,
            size: size.max(Vec2::ONE),
            far,
            ortho_half_height: 0.0,
            tan_half_fov_y: tan_half_fov_y(matrix),
        };
    }
    /// Mark the view set by [`Self::set_view`] as orthographic, `half_height`
    /// world units from the centre to the top edge (`None`: perspective).
    pub fn set_orthographic(&mut self, half_height: Option<f32>) {
        self.view.ortho_half_height = half_height.filter(|h| *h > 0.0).unwrap_or(0.0);
    }
    /// The lens the picture of the view set by [`Self::set_view`] is seen
    /// through: a box takes what the lens shows inside it.
    pub fn set_lens(&mut self, lens: Option<super::DrawnLens>) {
        self.lens = lens;
    }
    /// Where the picture shows `point` (view coordinates), in pixels.
    fn shown(&self, point: Vec3) -> Option<Vec2> {
        let straight = self.view.project(point)?;
        match &self.lens {
            Some(lens) => Some(lens.shown_at(straight / self.view.size)? * self.view.size),
            None => Some(straight),
        }
    }
    /// Whether a press where the pointer is would take a gizmo handle: what a tool that
    /// paints in the viewport asks before taking the press.
    pub fn handle_under_pointer() -> bool {
        HANDLE_UNDER_POINTER.load(Ordering::Relaxed)
    }
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }
    pub fn cancel_drag(&mut self) {
        self.drag = None;
        self.publish_moving();
        self.drag_targets.clear();
        self.hovered = None;
        HANDLE_UNDER_POINTER.store(false, Ordering::Relaxed);
    }
    /// End the drag in progress, if any: each object it moved with the
    /// (parent-relative) transform it started from, for one undo step.
    pub fn finish_drag(&mut self) -> Option<Vec<(Entity, TransformValue)>> {
        self.drag.take()?;
        self.publish_moving();
        self.hovered = None;
        Some(
            std::mem::take(&mut self.drag_targets)
                .into_iter()
                .map(|target| (target.entity, target.initial_local))
                .collect(),
        )
    }

    fn gizmo_targets(&self, world: &World) -> Option<GizmoTargets> {
        if self.mode == GizmoType::None {
            return None;
        }
        self.selection_targets(world)
    }

    /// What of the selection a move acts on, whatever tool is chosen.
    fn selection_targets(&self, world: &World) -> Option<GizmoTargets> {
        let selection = world.selection();
        let movable = |entity: Entity| nudge::movable(world, entity);
        // A tool mode's handle stands in for its object.
        if let Some(handle) = crate::scene::tool_handle::tool_handle_of(world, &selection) {
            let transform = world_transform_of(world, handle)?;
            return Some(GizmoTargets {
                objects: vec![(handle, transform)],
                pivot: transform,
                parent: shared_parent_basis(world, &[handle]),
            });
        }
        // Sub-objects selected inside the one selected object are what moves: their proxy.
        if let &[only] = selection.as_slice() {
            if movable(only) {
                if let Some(proxy) = pick::proxy_of(world, only) {
                    let transform = world_transform_of(world, proxy)?;
                    return Some(GizmoTargets {
                        objects: vec![(proxy, transform)],
                        pivot: transform,
                        parent: shared_parent_basis(world, &[only]),
                    });
                }
            }
        }
        // A selected object inside another selected one moves with it.
        let inside_selected = |entity: Entity| {
            let mut at = world.parent_of(entity);
            while let Some(parent) = at {
                if selection.contains(&parent) {
                    return true;
                }
                at = world.parent_of(parent);
            }
            false
        };
        let objects: Vec<(Entity, TransformValue)> = selection
            .iter()
            .copied()
            .filter(|&entity| movable(entity) && !inside_selected(entity))
            .filter_map(|entity| Some((entity, world_transform_of(world, entity)?)))
            .collect();
        let pivot_of = |entity: Entity, transform: &TransformValue| {
            pivot_point(transform, pivot_offset_of(world, entity))
        };
        let pivot = match objects.as_slice() {
            [] => return None,
            [(entity, transform)] => TransformValue {
                position: pivot_of(*entity, transform),
                ..*transform
            },
            many => {
                let average = || {
                    let sum = many.iter().fold(DVec3::ZERO, |sum, (entity, t)| {
                        sum + DVec3::from_array(pivot_of(*entity, t))
                    });
                    sum / many.len() as f64
                };
                let position = match gizmo_pivot() {
                    GizmoPivot::Average | GizmoPivot::Individual => average(),
                    GizmoPivot::BoundsCenter => bounds_center(world, many).unwrap_or_else(average),
                    GizmoPivot::Active => many
                        .iter()
                        .find(|(entity, _)| Some(*entity) == world.selected_entity())
                        .map_or_else(average, |(entity, t)| {
                            DVec3::from_array(pivot_of(*entity, t))
                        }),
                };
                TransformValue {
                    position: position.to_array(),
                    rotation: [0.0; 3],
                    scale: [1.0; 3],
                }
            }
        };
        let entities: Vec<Entity> = objects.iter().map(|&(entity, _)| entity).collect();
        Some(GizmoTargets {
            objects,
            pivot,
            parent: shared_parent_basis(world, &entities),
        })
    }
    /// The primary selection and the pose the gizmo is drawn on.
    fn selected(&self, world: &World) -> Option<(Entity, TransformValue, Option<Mat3>)> {
        let targets = self.gizmo_targets(world)?;
        Some((targets.objects[0].0, targets.pivot, targets.parent))
    }
    fn handle_visible(&self, handle: Handle, pivot: Vec3, basis: Mat3, length: f32) -> bool {
        let Some(center) = self.view.project(pivot) else {
            return false;
        };
        let projected = |i| {
            self.view
                .project(pivot + basis.col(i) * length)
                .map(|p| p - center)
        };
        match handle {
            Handle::Axis(i) if self.mode != GizmoType::Rotate => {
                projected(i).is_some_and(|v| v.length() > 12.0)
            }
            Handle::Plane(i) => match (projected((i + 1) % 3), projected((i + 2) % 3)) {
                (Some(a), Some(b)) => a.perp_dot(b).abs() * 0.04 > 16.0,
                _ => false,
            },
            _ => true,
        }
    }
    fn triangle_visible(&self, handle: Handle, tri: &[Vec3; 3], pivot: Vec3, basis: Mat3) -> bool {
        if self.mode != GizmoType::Rotate {
            return true;
        }
        let Handle::Axis(i) = handle else {
            return true;
        };
        let signs = self.quadrant_signs(pivot, basis);
        let center = (tri[0] + tri[1] + tri[2]) / 3.0;
        // Display only the camera-facing quadrant; picking uses the identical mask.
        [(i + 1) % 3, (i + 2) % 3]
            .into_iter()
            .all(|j| center[j] * signs[j] >= -0.0001)
    }
    fn quadrant_signs(&self, pivot: Vec3, basis: Mat3) -> Vec3 {
        let toward_camera = basis.transpose() * (self.view.position - pivot);
        // Independent axis signs select an octant, never a continuously turning billboard.
        Vec3::from_array(
            toward_camera
                .to_array()
                .map(|v| if v < -0.0001 { -1.0 } else { 1.0 }),
        )
    }
    fn hit(&self, t: TransformValue, cursor: Vec2) -> Option<Handle> {
        let pivot = self.view.relative(t.position);
        let length = self.view.length(pivot)?;
        let basis = gizmo_basis(self.mode, t, gizmo_space(), self.parent_basis);
        let mut best: Option<(f32, f32, Handle)> = None;
        for shape in shapes(self.mode) {
            if !self.handle_visible(shape.handle, pivot, basis, length) {
                continue;
            }
            for tri in &shape.triangles {
                if !self.triangle_visible(shape.handle, tri, pivot, basis) {
                    continue;
                }
                let points = tri.map(|p| pivot + basis * p * length);
                let [Some(a), Some(b), Some(c)] = points.map(|p| self.view.project(p)) else {
                    continue;
                };
                let distance = triangle_distance(cursor, a, b, c);
                if distance > PICK_MARGIN {
                    continue;
                }
                let depth = points
                    .iter()
                    .map(|p| (*p - self.view.position).dot(self.view.forward))
                    .sum::<f32>()
                    / 3.0;
                if best.is_none_or(|(d, z, _)| {
                    distance < d - 0.01 || ((distance - d).abs() < 0.01 && depth < z)
                }) {
                    best = Some((distance, depth, shape.handle));
                }
            }
        }
        best.map(|(_, _, h)| h)
    }
    /// Grab a gizmo handle under the ray from `o` (world) along `d`.
    pub fn try_start_drag(&mut self, world: &World, o: DVec3, d: Vec3) -> bool {
        let Some(targets) = self.gizmo_targets(world) else {
            return false;
        };
        let initial = targets.pivot;
        let o = self.view.relative(o.to_array());
        let pivot = self.view.relative(initial.position);
        let (Some(start), Some(length)) = (self.view.cursor(o, d), self.view.length(pivot)) else {
            return false;
        };
        self.parent_basis = targets.parent;
        let Some(handle) = self.hit(initial, start) else {
            return false;
        };
        let basis = gizmo_basis(self.mode, initial, gizmo_space(), self.parent_basis);
        let axis = match handle {
            Handle::Axis(i) | Handle::Plane(i) => basis.col(i),
            Handle::Center => self.view.forward,
        };
        let plane_normal = if matches!(handle, Handle::Plane(_)) {
            axis
        } else {
            self.view.forward
        };
        let plane_start = ray_plane_intersection(o, d, pivot, plane_normal).unwrap_or(pivot);
        let axis_start = match handle {
            Handle::Axis(_) => axis_param(o, d, pivot, axis, self.view.forward).unwrap_or(0.0),
            _ => 0.0,
        };
        let previous_angle = if let Handle::Axis(i) = handle {
            projected_ring_initial_angle(
                self.view,
                pivot,
                basis,
                i,
                length,
                start,
                self.quadrant_signs(pivot, basis),
            )
        } else {
            0.0
        };
        let group = targets.objects.len() > 1;
        self.drag_targets = targets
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
        let roots: Vec<Entity> = self.drag_targets.iter().map(|t| t.entity).collect();
        let pivot = DVec3::from_array(initial.position);
        self.snapping = snap::SnapState::begin(world, &roots, pivot, self.view);
        self.drag = Some(DragState {
            primary: world.selected_entity(),
            handle,
            mode: self.mode,
            initial,
            basis,
            group,
            individual: gizmo_pivot() == GizmoPivot::Individual,
            view: self.view,
            length,
            start,
            plane_normal,
            plane_start,
            axis_start,
            previous_angle,
            angle: 0.0,
        });
        self.publish_moving();
        self.hovered = Some(handle);
        true
    }
    /// Highlight the handle under the ray from `o` (world) along `d`.
    pub fn update_hover(&mut self, world: &World, o: DVec3, d: Vec3) -> bool {
        let previous = self.hovered;
        let o = self.view.relative(o.to_array());
        if let Some(drag) = self.drag {
            self.hovered = Some(drag.handle);
            return previous != self.hovered;
        }
        let selected = self.selected(world);
        self.parent_basis = selected.and_then(|(_, _, parent)| parent);
        self.hovered =
            selected.and_then(|(_, t, _)| self.view.cursor(o, d).and_then(|p| self.hit(t, p)));
        HANDLE_UNDER_POINTER.store(self.hovered.is_some(), Ordering::Relaxed);
        previous != self.hovered
    }
}

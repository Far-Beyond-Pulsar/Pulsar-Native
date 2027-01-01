//! Picking in the viewport: the object under a ray, the objects inside a
//! screen box, and the surface point a placement follows.
use super::math::{ray_aabb, ray_plane_intersection, rotation_matrix};
use super::pick_query::{Candidate, PickQuery};
use super::registrations::view_icon;
use super::{SceneInteraction, View};
use crate::scene::hierarchy_transform::world_transform_of;
use crate::scene::pick::{
    clear_instance_selection, local_bounds, local_hits, nearest_sub_object, sub_objects_of,
    sync_instance_proxy, DeferredRayTest, PickRay, RayTest, SelectionVolume, VolumeHits,
    MAX_BOX_SUB_OBJECTS,
};
use crate::scene::pick::{live_instance_selection, select_sub_objects};
use crate::scene::{SceneWorldExt, StableId, TransformValue};
use glam::{DVec3, Mat3, Vec2, Vec3, Vec4};
use pulsar_scene_model::level_instances::selection_target;
use pulsar_scene_model::{HandleSet, InstanceHandle};
use pulsar_scenedb::{Entity, World};

impl SceneInteraction {
    /// The objects whose whole click bounds lie inside the screen rectangle
    /// between `a` and `b` (normalized viewport coordinates, either corner
    /// first), in front of the camera: a mesh by the box around what it draws
    /// projected to the screen, an object with an editor icon by its icon.
    /// Objects with neither (empties, folders) are selected in the
    /// hierarchy, as with a click ([`Self::pick`]).
    ///
    /// One pass over the objects on release, the same cost as a click pick;
    /// nothing runs while the box is being dragged.
    pub fn box_pick(&self, world: &World, a: Vec2, b: Vec2) -> Vec<Entity> {
        let min = a.min(b) * self.view.size;
        let max = a.max(b) * self.view.size;
        let inside = |p: Vec2| p.x >= min.x && p.y >= min.y && p.x <= max.x && p.y <= max.y;
        let right = self.view.matrix.row(0).truncate().normalize_or_zero();
        let up = self.view.matrix.row(1).truncate().normalize_or_zero();
        let mut picked: Vec<(String, Entity)> = world
            .query::<&StableId>()
            .filter_map(|(entity, id)| {
                if !world.is_shown(entity) || pulsar_scene_model::shown::is_aside(world, entity) {
                    return None;
                }
                let transform = world_transform_of(world, entity)?;
                let corners: Vec<Vec3> = if let Some(size) = view_icon(world, entity) {
                    let center = self.view.relative(transform.position);
                    let depth = (center - self.view.position).dot(self.view.forward);
                    if depth <= 0.001 || depth >= self.view.far {
                        return None;
                    }
                    let half = size * (0.5 * depth);
                    [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)]
                        .into_iter()
                        .map(|(x, y)| center + right * (half.x * x) + up * (half.y * y))
                        .collect()
                } else {
                    let (lo, hi) = object_bounds(world, entity, transform, self.view)?;
                    (0..8)
                        .map(|i| {
                            Vec3::new(
                                if i & 1 == 0 { lo.x } else { hi.x },
                                if i & 2 == 0 { lo.y } else { hi.y },
                                if i & 4 == 0 { lo.z } else { hi.z },
                            )
                        })
                        .collect()
                };
                corners
                    .into_iter()
                    .all(|corner| self.shown(corner).is_some_and(inside))
                    .then(|| (id.0.clone(), entity))
            })
            .collect();
        // A stable order (by id), whatever order the world stores them in.
        picked.sort_by(|left, right| left.0.cmp(&right.0));
        // A generated part in the box selects its owner, once.
        let mut seen = std::collections::HashSet::new();
        picked
            .into_iter()
            .map(|(_, entity)| selection_target(world, entity))
            .filter(|&entity| seen.insert(entity))
            .collect()
    }
    /// The sub-objects of `object` inside the screen rectangle between `a` and `b` (normalized
    /// viewport coordinates, either corner first), at most `limit`; `None` when the object holds
    /// none that a box can take. The kind answers from its own structure.
    pub fn box_pick_sub_objects(
        &self,
        world: &World,
        a: Vec2,
        b: Vec2,
        object: Entity,
        limit: usize,
    ) -> Option<VolumeHits> {
        let pick_volume = sub_objects_of(world, object)?.pick_volume?;
        let transform = world_transform_of(world, object)?;
        let volume = self.selection_volume(a, b, transform);
        Some(pick_volume(world, object, &volume, limit))
    }

    /// The screen rectangle's four sides and the eye's plane, in the local space of `transform`.
    fn selection_volume(&self, a: Vec2, b: Vec2, transform: TransformValue) -> SelectionVolume {
        let (lo, hi) = self.seen_box(a.min(b), a.max(b));
        let (left, right) = (2.0 * lo.x - 1.0, 2.0 * hi.x - 1.0);
        let (bottom, top) = (1.0 - 2.0 * hi.y, 1.0 - 2.0 * lo.y);
        let row = |i| self.view.matrix.row(i);
        // A local point in the view's coordinates: `offset + linear * p`.
        let linear =
            rotation_matrix(transform) * Mat3::from_diagonal(Vec3::from_array(transform.scale));
        let offset = self.view.relative(transform.position);
        let planes = [
            row(0) - row(3) * left,
            row(3) * right - row(0),
            row(1) - row(3) * bottom,
            row(3) * top - row(1),
            row(3) - Vec4::new(0.0, 0.0, 0.0, 0.001),
        ]
        .map(|plane: Vec4| {
            let normal = plane.truncate();
            (linear.transpose() * normal).extend(normal.dot(offset) + plane.w)
        });
        let eye = if linear.determinant().abs() > 1e-12 {
            linear.inverse() * (self.view.position - offset)
        } else {
            Vec3::ZERO
        };
        SelectionVolume::new(planes.to_vec(), eye)
    }

    /// The box of the straight picture that holds what the lens shows on the
    /// sides of the box from `lo` to `hi`.
    fn seen_box(&self, lo: Vec2, hi: Vec2) -> (Vec2, Vec2) {
        const STEPS: u8 = 8;
        let Some(lens) = &self.lens else {
            return (lo, hi);
        };
        let sides = (0..=STEPS).flat_map(|step| {
            let at = lo.lerp(hi, f32::from(step) / f32::from(STEPS));
            [
                Vec2::new(at.x, lo.y),
                Vec2::new(at.x, hi.y),
                Vec2::new(lo.x, at.y),
                Vec2::new(hi.x, at.y),
            ]
        });
        sides.map(|at| lens.seen_at(at)).fold(
            (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN)),
            |(least, most), at| (least.min(at), most.max(at)),
        )
    }

    /// The object a ray from `origin` (world) along `direction` hits first. Waits for geometry
    /// that must be read; a thread that must not takes [`Self::pick_query`].
    pub fn pick(&self, world: &World, origin: DVec3, direction: Vec3) -> Option<String> {
        self.pick_query(world, origin, direction)
            .resolve()
            .map(|picked| picked.id)
    }

    /// The objects a ray from `origin` (world) along `direction` may hit. It
    /// goes through the openings of passages (portals) on its way.
    pub fn pick_query(&self, world: &World, origin: DVec3, direction: Vec3) -> PickQuery {
        let direction = direction.normalize_or_zero();
        if direction == Vec3::ZERO {
            return PickQuery::default();
        }
        let candidates = pulsar_solids::legs(&pulsar_solids::passages(world), origin, direction)
            .iter()
            .flat_map(|leg| {
                let hit = self.straight_candidates(world, leg);
                hit.into_iter().filter_map(|hit| hit.on(leg))
            })
            .collect();
        PickQuery { candidates }
    }

    /// The view that positions beside `leg` are taken from: its own start, so
    /// they stay exact beyond an opening that leads far away.
    fn view_of(&self, leg: &pulsar_solids::Leg) -> View {
        if leg.start == 0.0 {
            return self.view;
        }
        View {
            origin: leg.origin,
            ..self.view
        }
    }

    /// The objects the endless ray along `leg` may hit, by their distance
    /// along it.
    fn straight_candidates(&self, world: &World, leg: &pulsar_solids::Leg) -> Vec<Candidate> {
        let view = self.view_of(leg);
        let ray = Cast::new(view, leg.origin, leg.direction);
        let selected = world.selected_entity();
        world
            .query::<&StableId>()
            .filter_map(|(entity, id)| {
                if !world.is_shown(entity) || pulsar_scene_model::shown::is_aside(world, entity) {
                    return None;
                }
                let transform = world_transform_of(world, entity)?;
                let mut candidate = match view_icon(world, entity) {
                    // An object with an editor icon (a light's billboard) picks
                    // by its icon, not by a box around nothing.
                    // It is drawn over the picture, so an opening shows none.
                    Some(_) if leg.start > 0.0 => return None,
                    Some(size) => {
                        let at = icon_hit(view, transform, size, ray.origin, ray.direction)?;
                        Candidate {
                            id: String::new(),
                            yields: true,
                            bounds: at,
                            hit: Some(at),
                            coarse: None,
                            tests: Vec::new(),
                        }
                    }
                    // Otherwise by what it draws: an object without content (an
                    // empty, a folder, a mesh not loaded yet) is picked in the
                    // hierarchy.
                    None => content_candidate(world, entity, transform, view, &ray)?,
                };
                // A generated part picks its owner.
                let target = selection_target(world, entity);
                candidate.id = match world.stable_id_of(target) {
                    Some(owner) if target != entity => owner.to_string(),
                    _ => id.0.clone(),
                };
                candidate.yields = Some(target) != selected;
                Some(candidate)
            })
            .collect()
    }

    /// What a click does with the object it hit: selects it (or nothing, over empty space) and
    /// drops the sub-objects selected in the last one. `false` for an id the world does not hold.
    pub fn select_picked(world: &mut World, id: Option<&str>) -> bool {
        let entity = id.and_then(|id| world.entity_for(id));
        world.select(entity);
        clear_instance_selection(world);
        id.is_none() || entity.is_some()
    }

    /// Selects what the click's ray hits inside the object `id`, which [`Self::select_picked`] has
    /// selected, when it holds sub-objects (a layer's plants).
    pub fn select_picked_sub_object(
        &self,
        world: &mut World,
        origin: DVec3,
        direction: Vec3,
        id: &str,
    ) {
        if let Some(handle) = self.pick_sub_object(world, origin, direction, id) {
            Self::select_sub_object(world, id, handle);
        }
    }

    /// Selects the sub-object `handle` of the object `id`: the writing half of
    /// [`Self::select_picked_sub_object`], for a caller that picks under a read lock.
    pub fn select_sub_object(world: &mut World, id: &str, handle: InstanceHandle) {
        if let Some(entity) = world.entity_for(id) {
            select_sub_objects(world, entity, HandleSet::single(handle), false);
            sync_instance_proxy(world);
        }
    }

    /// A Shift-click: adds the object `id` to the selection as the new primary, or takes it out.
    /// `false` (and nothing changes) over empty space.
    pub fn toggle_picked(world: &mut World, id: Option<&str>) -> bool {
        let Some(hit) = id.and_then(|id| world.entity_for(id)) else {
            return false;
        };
        let mut selection = world.selection();
        match selection.iter().position(|entity| *entity == hit) {
            Some(at) => {
                selection.remove(at);
            }
            None => selection.push(hit),
        }
        world.select_all(&selection);
        clear_instance_selection(world);
        true
    }

    /// What a released Shift-drag between `a` and `b` (normalized viewport corners) selects. With
    /// sub-objects of the one selected object already selected, the box takes that object's
    /// sub-objects, up to [`MAX_BOX_SUB_OBJECTS`]; otherwise, or when it holds none of them,
    /// it selects objects ([`Self::box_pick`]).
    pub fn box_select(&self, world: &mut World, a: Vec2, b: Vec2) {
        if let &[only] = world.selection().as_slice() {
            if live_instance_selection(world, only).is_some() {
                let hits = self.box_pick_sub_objects(world, a, b, only, MAX_BOX_SUB_OBJECTS);
                if let Some(hits) = hits.filter(|hits| !hits.set.is_empty()) {
                    select_sub_objects(world, only, hits.set, hits.truncated);
                    sync_instance_proxy(world);
                    return;
                }
            }
        }
        let picked = self.box_pick(world, a, b);
        world.select_all(&picked);
        clear_instance_selection(world);
    }

    /// The sub-object of the object id (a layer's plant) that a ray hits first: the sub-object a click
    /// on the picked object selects. None when the kind has none there, or the object has no sub-objects.
    pub fn pick_sub_object(
        &self,
        world: &World,
        origin: DVec3,
        direction: Vec3,
        id: &str,
    ) -> Option<InstanceHandle> {
        let direction = direction.normalize_or_zero();
        if direction == Vec3::ZERO {
            return None;
        }
        let entity = world.entity_for(id)?;
        let transform = world_transform_of(world, entity)?;
        pulsar_solids::legs(&pulsar_solids::passages(world), origin, direction)
            .iter()
            .find_map(|leg| {
                let view = self.view_of(leg);
                let origin = view.relative(leg.origin.to_array());
                let (origin, direction) = local_ray(transform, view, origin, leg.direction)?;
                nearest_sub_object(world, entity, origin, direction)
                    .filter(|hit| leg.along(hit.distance).is_some())
                    .map(|hit| hit.handle)
            })
    }

    /// Surface point beneath a viewport ray, ignoring the object currently
    /// being placed (and its descendants) so a live placement cannot hit
    /// itself while following the cursor. Waits for geometry that must be read;
    /// a thread that must not takes [`Self::placement_query`].
    pub fn placement_point(
        &self,
        world: &World,
        origin: DVec3,
        direction: Vec3,
        ignore_id: Option<&str>,
    ) -> Option<DVec3> {
        let hit = self
            .placement_query(world, origin, direction, ignore_id)
            .resolve()?;
        Some(origin + direction.normalize_or_zero().as_dvec3() * f64::from(hit.distance))
    }

    /// The objects whose surface a placement ray may meet ([`Self::placement_point`]);
    /// only the distance of its answer means anything.
    pub fn placement_query(
        &self,
        world: &World,
        origin: DVec3,
        direction: Vec3,
        ignore_id: Option<&str>,
    ) -> PickQuery {
        self.placement_query_without(world, origin, direction, &|entity| {
            let mut current = ignore_id.map(|_| entity);
            while let Some(candidate) = current {
                if world.stable_id_of(candidate) == ignore_id {
                    return true;
                }
                current = world.parent_of(candidate);
            }
            false
        })
    }

    /// [`Self::placement_query`] through the objects `ignored` accepts.
    pub(crate) fn placement_query_without(
        &self,
        world: &World,
        origin: DVec3,
        direction: Vec3,
        ignored: &dyn Fn(Entity) -> bool,
    ) -> PickQuery {
        let direction = direction.normalize_or_zero();
        if direction == Vec3::ZERO {
            return PickQuery::default();
        }
        let ray = Cast::new(self.view, origin, direction);
        let candidates = world
            .query::<&StableId>()
            .filter_map(|(entity, _id)| {
                if ignored(entity) {
                    return None;
                }
                if !world.is_shown(entity) || pulsar_scene_model::shown::is_aside(world, entity) {
                    return None;
                }
                let transform = world_transform_of(world, entity)?;
                let mut candidate = content_candidate(world, entity, transform, self.view, &ray)?;
                // Nothing is placed on a coarse structure: it is no surface.
                candidate.coarse = None;
                Some(candidate)
            })
            .collect();
        PickQuery { candidates }
    }
}

/// A ray of unit `direction`, from its origin in the view's coordinates and in
/// the world.
struct Cast {
    origin: Vec3,
    direction: Vec3,
    world_origin: DVec3,
}

impl Cast {
    fn new(view: View, world_origin: DVec3, direction: Vec3) -> Self {
        Self {
            origin: view.relative(world_origin.to_array()),
            direction,
            world_origin,
        }
    }
}

/// What the ray may hit of the object's content: `None` when it misses the box
/// around it, or everything in it.
fn content_candidate(
    world: &World,
    entity: Entity,
    transform: TransformValue,
    view: View,
    ray: &Cast,
) -> Option<Candidate> {
    let (min, max) = object_bounds(world, entity, transform, view)?;
    let bounds = ray_aabb(ray.origin, ray.direction, min, max)?;
    let content = test_content(world, entity, transform, view, ray);
    let hit = if content.any {
        content.hit
    } else {
        Some(bounds)
    };
    (hit.is_some() || content.coarse.is_some() || !content.deferred.is_empty()).then_some(
        Candidate {
            id: String::new(),
            yields: true,
            bounds,
            hit,
            coarse: content.coarse,
            tests: content.deferred,
        },
    )
}

/// How the ray meets an object's content.
#[derive(Default)]
struct ContentTest {
    /// Whether the object has content to test.
    any: bool,
    /// The nearest hit found so far.
    hit: Option<f32>,
    /// The nearest coarse-structure hit ([`RayTest::Coarse`]).
    coarse: Option<f32>,
    deferred: Vec<DeferredRayTest>,
}

/// The ray in the object's local space (rotation and scale undone, so the direction's length keeps a hit
/// parameter a world distance); None for a degenerate scale.
fn local_ray(
    transform: TransformValue,
    view: View,
    origin: Vec3,
    direction: Vec3,
) -> Option<(Vec3, Vec3)> {
    let rotation = rotation_matrix(transform);
    let scale = Vec3::from_array(transform.scale);
    if scale.abs().min_element() <= 1e-8 || !scale.is_finite() {
        return None;
    }
    let object_origin = view.relative(transform.position);
    let inverse = |v: Vec3| (rotation.transpose() * v) / scale;
    Some((inverse(origin - object_origin), inverse(direction)))
}

/// Test the ray against the object's content (every kind's [`crate::scene::pick::PickRegistration`]).
/// The AABB above is a broad phase only: treating it as the hit made empty
/// space inside concave meshes selectable. The ray goes into the object's
/// local space so the content's test stays well-conditioned under rotation
/// and non-uniform scale.
fn test_content(
    world: &World,
    entity: Entity,
    transform: TransformValue,
    view: View,
    ray: &Cast,
) -> ContentTest {
    let local = local_ray(transform, view, ray.origin, ray.direction);
    let (origin, direction) = local.unwrap_or((Vec3::ZERO, Vec3::Z));
    let ray = PickRay {
        origin,
        direction,
        world_origin: ray.world_origin,
        world_direction: ray.direction.as_dvec3().normalize(),
    };
    let mut content = ContentTest::default();
    local_hits(world, entity, &ray, |test| {
        content.any = true;
        // Nothing of a degenerate object can be hit.
        if local.is_none() {
            return;
        }
        // The local direction is the inverse transform of a unit world
        // direction, so a hit parameter is a world distance.
        match test {
            RayTest::Done(hit) => {
                if let Some(t) = hit.filter(|t| *t >= 0.0 && t.is_finite()) {
                    content.hit = Some(content.hit.map_or(t, |best| best.min(t)));
                }
            }
            RayTest::Coarse(t) => {
                if t >= 0.0 && t.is_finite() {
                    content.coarse = Some(content.coarse.map_or(t, |best| best.min(t)));
                }
            }
            RayTest::Deferred(test) => content.deferred.push(test),
        }
    });
    content
}

/// A ray against an icon of `size` (world units per unit of depth) facing
/// the camera at the object's position. Object scale/rotation do not affect
/// icons. Ray distance lets meshes occlude the icon.
fn icon_hit(
    view: View,
    transform: TransformValue,
    size: Vec2,
    origin: Vec3,
    direction: Vec3,
) -> Option<f32> {
    let center = view.relative(transform.position);
    let depth = (center - view.position).dot(view.forward);
    if depth <= 0.001 || depth >= view.far {
        return None;
    }
    let hit = ray_plane_intersection(origin, direction, center, view.forward)?;
    // Projection rows are scaled camera right/up in either projection mode.
    let right = view.matrix.row(0).truncate().normalize_or_zero();
    let up = view.matrix.row(1).truncate().normalize_or_zero();
    let half_size = size * (0.5 * depth);
    let offset = hit - center;
    (offset.dot(right).abs() <= half_size.x && offset.dot(up).abs() <= half_size.y)
        .then_some((hit - origin).dot(direction))
}

/// Box of what the object draws, in `view`'s coordinates: its content's
/// local boxes ([`crate::scene::pick::PickRegistration::shape`]: its enabled mesh
/// instances' bounding spheres); `None` without any.
fn object_bounds(
    world: &World,
    entity: Entity,
    transform: TransformValue,
    view: View,
) -> Option<(Vec3, Vec3)> {
    let local = local_bounds(world, entity);
    let (min, max) = local?;
    let rotation = rotation_matrix(transform);
    let scale = Vec3::from_array(transform.scale);
    let center = rotation * ((min + max) * 0.5 * scale) + view.relative(transform.position);
    let extents = rotation.abs() * ((max - min) * 0.5 * scale.abs());
    Some((center - extents, center + extents))
}

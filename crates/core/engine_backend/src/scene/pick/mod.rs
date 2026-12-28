//! The pick contract: what a kind says about the shape of its objects, for the
//! code that reads it (the viewport's picking, placement, framing, and the
//! colliders a physics body takes from the content's triangles).
//!
//! A kind registers a [`PickRegistration`]: its object's pick shape (a box, a
//! sphere, a capsule, or a shape it tests itself), optionally a ray test that
//! refines the shape, and optionally its triangles. The readers here name no
//! kind. (`docs/public/docs/engine-dev/geometry/instance-picking.md`, sections A and B.)
mod proxy;
#[cfg(feature = "render")]
mod surface;
mod volume;
#[cfg(feature = "render")]
pub use surface::Surfaces;

#[cfg(feature = "render")]
pub(crate) use proxy::proxy_of;
pub use proxy::{
    clear_instance_selection, commit_instance_edit, commit_numbered_edit, despawn_instance_proxies,
    drop_stale_instance_selection, live_instance_selection, proxy_move, select_sub_objects,
    spawn_instance_proxy, sync_instance_proxy, EditError, InstanceEdit, InstanceProxy,
};
pub use volume::{SelectionVolume, VolumeHits, VolumeRelation, MAX_BOX_SUB_OBJECTS};

use std::sync::Arc;

use glam::{DVec3, Vec3};
use pulsar_scene_model::InstanceHandle;
use pulsar_scenedb::{Entity, World};

/// An object's pick shape of one kind, in the object's local space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PickShape {
    /// An axis-aligned box.
    Box { min: Vec3, max: Vec3 },
    /// A sphere.
    Sphere { center: Vec3, radius: f32 },
    /// A capsule: the segment `a` to `b`, swollen by `radius`.
    Capsule { a: Vec3, b: Vec3, radius: f32 },
    /// A shape the kind tests itself ([`PickRegistration::hit`]); the box is only the broad phase.
    Custom { min: Vec3, max: Vec3 },
}

impl PickShape {
    /// The axis-aligned box around the shape (the broad phase).
    pub fn bounds(&self) -> (Vec3, Vec3) {
        match *self {
            Self::Box { min, max } | Self::Custom { min, max } => (min, max),
            Self::Sphere { center, radius } => {
                (center - Vec3::splat(radius), center + Vec3::splat(radius))
            }
            Self::Capsule { a, b, radius } => (
                a.min(b) - Vec3::splat(radius),
                a.max(b) + Vec3::splat(radius),
            ),
        }
    }

    /// The nearest parameter at which the ray `origin + t * direction` meets the shape, for the
    /// shapes core can test (`None` for [`Self::Custom`], and for a box, which is the broad phase's
    /// answer: a kind with only a box is picked by its box).
    pub fn ray(&self, origin: Vec3, direction: Vec3) -> Option<Option<f32>> {
        match *self {
            Self::Box { .. } | Self::Custom { .. } => None,
            Self::Sphere { center, radius } => {
                Some(ray_capsule(origin, direction, center, center, radius))
            }
            Self::Capsule { a, b, radius } => Some(ray_capsule(origin, direction, a, b, radius)),
        }
    }
}

/// [`PickRegistration::triangles`].
pub type TriangleSource = fn(
    world: &World,
    wanted: &dyn Fn(Entity) -> bool,
    visit: &mut dyn FnMut(Entity, [Vec3; 3]) -> bool,
);

/// Goes through the triangles of one object's content of one kind, in the object's local space, until
/// `visit` returns `false`. It owns what it reads, which may be on the disk: for a thread that may wait.
pub type SharedTriangles = Arc<dyn Fn(&mut dyn FnMut([Vec3; 3]) -> bool) + Send + Sync>;

/// The triangles of a kind for another thread: for a kind whose geometry is large, or not in memory.
/// Its plugin submits one beside the [`PickRegistration`] with [`PickRegistration::triangles`].
pub struct SharedTrianglesRegistration {
    /// As [`PickRegistration::origin`].
    pub origin: &'static str,
    /// The [`PickRegistration::name`] of the kind.
    pub name: &'static str,
    /// Hands `each` the content of every object that `wanted` accepts, and reads none of it.
    pub triangles: fn(
        world: &World,
        wanted: &dyn Fn(Entity) -> bool,
        each: &mut dyn FnMut(Entity, SharedTriangles),
    ),
}

impl pulsar_plugins::Contribution for SharedTrianglesRegistration {
    const CATEGORY: &'static str = "render.shared_triangles";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(SharedTrianglesRegistration);

/// What one kind shows of an object ([`shared_content`]).
pub struct SharedContent {
    pub object: Entity,
    pub triangles: SharedTriangles,
    /// The box around it in the object's local space, where its kind knows it.
    pub bounds: Option<(Vec3, Vec3)>,
}

/// A ray test that may read geometry from the disk: it owns what it reads, and
/// runs on a thread that may wait.
pub type DeferredRayTest = Box<dyn FnOnce() -> Option<f32> + Send>;

/// A kind's answer to a ray ([`PickRegistration::hit`]): the nearest hit, or
/// `None` for a miss.
pub enum RayTest {
    /// Tested, from what is in memory.
    Done(Option<f32>),
    /// The ray met only the content's coarse structure (a layer's cell), no surface of it. A click
    /// takes it when the ray meets no surface of any object, however near; placement never does.
    Coarse(f32),
    /// Still to test: the content may not be in memory. The caller's thread
    /// must not wait for the disk.
    Deferred(DeferredRayTest),
}

impl RayTest {
    /// The surface hit, waiting for the disk if need be; a [`Self::Coarse`] one is no surface.
    pub fn resolve(self) -> Option<f32> {
        match self {
            Self::Done(hit) => hit,
            Self::Coarse(_) => None,
            Self::Deferred(test) => test(),
        }
    }
}

/// The ray under the pointer, as a kind's test gets it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PickRay {
    /// In the object's local space.
    pub origin: Vec3,
    /// In the object's local space, of the length that makes a hit parameter a world distance.
    pub direction: Vec3,
    /// In the world, exactly as it was cast: for an object so large that its local space is coarse
    /// in f32 (a planet, half a metre at its ground).
    pub world_origin: DVec3,
    /// In the world, of unit length.
    pub world_direction: DVec3,
}

/// A kind's pick contract: the shape of its objects and how a ray refines it.
/// The kind's plugin root submits one (`p.add`); the readers name no kind.
pub struct PickRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id of the registration within its plugin (`"meshes"`): what the plugin catalog lists it by.
    pub name: &'static str,
    /// `object`'s pick shape of this kind in its local space; `None` when it has none (or none loaded yet).
    pub shape: fn(world: &World, object: Entity) -> Option<PickShape>,
    /// A ray against `object`'s content of this kind: `None` when it has no content to test (the
    /// shape is the answer). Absent: the shape alone decides.
    pub hit: Option<fn(world: &World, object: Entity, ray: &PickRay) -> Option<RayTest>>,
    /// Every enabled triangle of this kind in `world`, in its object's local space, until `visit`
    /// returns `false` (placement and origin code). Absent: none.
    /// Only of the objects `wanted` accepts, asked before anything of them is read.
    /// Without a [`SharedTrianglesRegistration`] beside it, a frame that makes a mesh collider
    /// goes through all of them.
    pub triangles: Option<TriangleSource>,
    /// The object's sub-objects (a layer's plants): picked and described by the kind from its own
    /// structure, as opaque handles, never as objects. Absent: the object is the pick.
    pub sub_objects: Option<&'static SubObjectFns>,
}

/// One sub-object a ray hit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PickHit {
    pub handle: InstanceHandle,
    /// World distance along the (unit) ray.
    pub distance: f32,
}

/// What a handle stands for, in its object's local space: enough for a gizmo, the inspector and a status line.
#[derive(Clone, Debug, PartialEq)]
pub struct InstanceInfo {
    pub position: [f64; 3],
    /// Euler degrees, YXZ (as `Transform`).
    pub rotation: [f32; 3],
    pub scale: [f32; 3],
    /// The box around it.
    pub bounds: (Vec3, Vec3),
    pub label: String,
}

/// How a kind answers for the sub-objects of one object. Function pointers: the editor never learns what a handle is.
pub struct SubObjectFns {
    /// What they are called, plural ("plants"), for counts in the UI.
    pub noun: &'static str,
    /// The sub-objects a ray in the object's local space hits, nearest first, at most `limit`, appended to `out`.
    pub pick_ray: fn(
        world: &World,
        object: Entity,
        origin: Vec3,
        direction: Vec3,
        limit: usize,
        out: &mut Vec<PickHit>,
    ),
    /// The sub-object behind a handle.
    pub resolve: fn(world: &World, object: Entity, handle: InstanceHandle) -> Option<InstanceInfo>,
    /// How many sub-objects the object holds.
    pub count: fn(world: &World, object: Entity) -> u64,
    /// A token of what the object's handles are counted over (the files its sub-objects were
    /// read from). When it changes, the same handle names another sub-object, and undo steps
    /// taken before are refused ([`commit_numbered_edit`]). Edits of the sub-objects and a
    /// component rebuild that keeps them leave it as it is. Absent: a handle never comes to name
    /// another sub-object.
    pub numbering: Option<fn(world: &World, object: Entity) -> u64>,
    /// The sub-objects inside a volume in the object's local space (a box select), at most
    /// `limit`, nearest first when the limit cuts. From the kind's own spatial structure, never
    /// a pass over every sub-object. Absent: a box select does not take them.
    pub pick_volume: Option<
        fn(world: &World, object: Entity, volume: &SelectionVolume, limit: usize) -> VolumeHits,
    >,
    /// Applies an edit of sub-objects and returns the edit that undoes it, whose `set` names the
    /// sub-objects as they are after this edit (handles may move). Absent: the kind does not edit
    /// them (yet), and no selection proxy stands for them.
    pub apply: Option<
        fn(
            world: &mut World,
            object: Entity,
            edit: &InstanceEdit,
        ) -> Result<InstanceEdit, EditError>,
    >,
}

/// What an object's sub-objects are and how many there are, for a count row.
pub struct SubObjectSummary {
    pub noun: &'static str,
    pub total: u64,
}

/// The count row of an object with selected sub-objects ("1 of 4,007,012 plants selected"):
/// `None` when nothing inside it is selected.
pub fn sub_object_line(world: &World, object: Entity) -> Option<String> {
    let selection = live_instance_selection(world, object)?;
    let (selected, truncated) = (selection.set.len(), selection.truncated);
    if selected == 0 {
        return None;
    }
    let summary = sub_object_summary(world, object)?;
    let row = format!(
        "{} of {} {} selected",
        grouped(selected),
        grouped(summary.total),
        summary.noun
    );
    Some(if truncated {
        format!("{row} (limit reached: the box held more, the nearest were taken)")
    } else {
        row
    })
}

/// `n` with thousands separators.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// The sub-objects `object` holds, when a kind registered any.
pub fn sub_object_summary(world: &World, object: Entity) -> Option<SubObjectSummary> {
    pulsar_plugins::registered::<PickRegistration>().find_map(|registration| {
        let fns = registration.sub_objects?;
        let total = (fns.count)(world, object);
        (total > 0).then_some(SubObjectSummary {
            noun: fns.noun,
            total,
        })
    })
}

/// Every kind's [`SubObjectFns::numbering`] of `object` as one token, to keep with a step that
/// holds handles. Asks every kind, not only one that counts sub-objects now: after a delete of all
/// of them none does.
pub fn sub_object_numbering(world: &World, object: Entity) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut token = std::collections::hash_map::DefaultHasher::new();
    for registration in pulsar_plugins::registered::<PickRegistration>() {
        if let Some(numbering) = registration.sub_objects.and_then(|fns| fns.numbering) {
            numbering(world, object).hash(&mut token);
        }
    }
    token.finish()
}

/// The sub-object functions of the kind that holds sub-objects in `object`.
pub(crate) fn sub_objects_of(world: &World, object: Entity) -> Option<&'static SubObjectFns> {
    pulsar_plugins::registered::<PickRegistration>()
        .filter_map(|registration| registration.sub_objects)
        .find(|fns| (fns.count)(world, object) > 0)
}

/// The sub-object of `object` the local ray hits first (every kind with sub-objects answers).
#[cfg(feature = "render")]
pub(crate) fn nearest_sub_object(
    world: &World,
    object: Entity,
    origin: Vec3,
    direction: Vec3,
) -> Option<PickHit> {
    let mut hits = Vec::new();
    for registration in pulsar_plugins::registered::<PickRegistration>() {
        if let Some(fns) = registration.sub_objects {
            (fns.pick_ray)(world, object, origin, direction, 1, &mut hits);
        }
    }
    hits.into_iter()
        .filter(|hit| hit.distance.is_finite() && hit.distance >= 0.0)
        .min_by(|a, b| a.distance.total_cmp(&b.distance))
}

/// What the handle stands for, from the kind that holds it.
pub fn describe_sub_object(
    world: &World,
    object: Entity,
    handle: InstanceHandle,
) -> Option<InstanceInfo> {
    pulsar_plugins::registered::<PickRegistration>()
        .find_map(|registration| (registration.sub_objects?.resolve)(world, object, handle))
}

impl pulsar_plugins::Contribution for PickRegistration {
    const CATEGORY: &'static str = "render.pick";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(PickRegistration);

/// The union of every kind's local box around `object`.
#[cfg(feature = "render")]
pub(crate) fn local_bounds(world: &World, object: Entity) -> Option<(Vec3, Vec3)> {
    pulsar_plugins::registered::<PickRegistration>()
        .filter_map(|registration| (registration.shape)(world, object).map(|shape| shape.bounds()))
        .fold(None, |union, (min, max)| {
            Some(match union {
                Some((lo, hi)) => (lo.min(min), hi.max(max)),
                None => (min, max),
            })
        })
}

/// Every kind's answer for the local ray against `object`, one per kind that has content to test;
/// kinds with nothing to test are skipped.
#[cfg(feature = "render")]
pub(crate) fn local_hits(
    world: &World,
    object: Entity,
    ray: &PickRay,
    mut answer: impl FnMut(RayTest),
) {
    for registration in pulsar_plugins::registered::<PickRegistration>() {
        let Some(shape) = (registration.shape)(world, object) else {
            continue;
        };
        let refined = match registration.hit {
            Some(hit) => hit(world, object, ray),
            None => shape.ray(ray.origin, ray.direction).map(RayTest::Done),
        };
        if let Some(result) = refined {
            answer(result);
        }
    }
}

/// Every content triangle (every kind's) of the objects in `world` that `wanted` accepts, in its
/// object's local space, until `visit` returns `false`. The geometry of an accepted object may be
/// read from the disk, so accept no more than are needed.
pub fn content_triangles(
    world: &World,
    wanted: &dyn Fn(Entity) -> bool,
    visit: &mut dyn FnMut(Entity, [Vec3; 3]) -> bool,
) {
    let going = std::cell::Cell::new(true);
    let mut forward = |object: Entity, triangle: [Vec3; 3]| {
        going.set(going.get() && visit(object, triangle));
        going.get()
    };
    for registration in pulsar_plugins::registered::<PickRegistration>() {
        if let Some(triangles) = registration.triangles {
            triangles(world, wanted, &mut forward);
        }
        if !going.get() {
            return;
        }
    }
}

/// The same triangles as [`content_triangles`], to be gone through on another thread. Those of a kind
/// without a [`SharedTrianglesRegistration`] are copied here and now.
pub fn shared_content(world: &World, wanted: &dyn Fn(Entity) -> bool) -> Vec<SharedContent> {
    let mut content = Vec::new();
    for registration in pulsar_plugins::registered::<PickRegistration>() {
        let Some(triangles) = registration.triangles else {
            continue;
        };
        let shared = pulsar_plugins::registered::<SharedTrianglesRegistration>().find(|shared| {
            (shared.origin, shared.name) == (registration.origin, registration.name)
        });
        if let Some(shared) = shared {
            (shared.triangles)(world, wanted, &mut |object, triangles| {
                let shape = (registration.shape)(world, object);
                content.push(SharedContent {
                    object,
                    triangles,
                    bounds: shape.map(|shape| shape.bounds()),
                });
            });
            continue;
        }
        let mut copies: Vec<(Entity, Vec<[Vec3; 3]>)> = Vec::new();
        triangles(world, wanted, &mut |object, triangle| {
            match copies.last_mut() {
                Some((last, copy)) if *last == object => copy.push(triangle),
                _ => copies.push((object, vec![triangle])),
            }
            true
        });
        content.extend(copies.into_iter().map(|(object, copy)| {
            let mut corners = copy.iter().flatten();
            let first = corners.next().map(|corner| (*corner, *corner));
            let bounds = first.map(|first| {
                corners.fold(first, |(min, max), corner| {
                    (min.min(*corner), max.max(*corner))
                })
            });
            SharedContent {
                object,
                triangles: Arc::new(move |visit| {
                    let _ = copy.iter().all(|triangle| visit(*triangle));
                }),
                bounds,
            }
        }));
    }
    content
}

/// The nearest parameter of the ray against the capsule `a`-`b` of `radius` (a sphere when `a == b`).
fn ray_capsule(origin: Vec3, direction: Vec3, a: Vec3, b: Vec3, radius: f32) -> Option<f32> {
    let axis = b - a;
    let to_origin = origin - a;
    let (axis_len2, axis_dot_dir, axis_dot_origin) =
        (axis.dot(axis), axis.dot(direction), axis.dot(to_origin));
    let (qa, qb, qc) = (
        axis_len2 * direction.dot(direction) - axis_dot_dir * axis_dot_dir,
        axis_len2 * direction.dot(to_origin) - axis_dot_origin * axis_dot_dir,
        axis_len2 * to_origin.dot(to_origin)
            - axis_dot_origin * axis_dot_origin
            - radius * radius * axis_len2,
    );
    let mut best: Option<f32> = None;
    let mut consider = |t: f32| {
        if t >= 0.0 && t.is_finite() {
            best = Some(best.map_or(t, |b| b.min(t)));
        }
    };
    if axis_len2 > 1e-12 && qa.abs() > 1e-12 {
        let discriminant = qb * qb - qa * qc;
        if discriminant >= 0.0 {
            let t = (-qb - discriminant.sqrt()) / qa;
            let along = axis_dot_origin + t * axis_dot_dir;
            if along >= 0.0 && along <= axis_len2 {
                consider(t);
            }
        }
    }
    // The two end caps (spheres), which also cover a degenerate axis.
    for end in [a, b] {
        let oc = origin - end;
        let (h, c) = (direction.dot(oc), oc.dot(oc) - radius * radius);
        let d2 = direction.dot(direction);
        let disc = h * h - d2 * c;
        if d2 > 1e-12 && disc >= 0.0 {
            let t = (-h - disc.sqrt()) / d2;
            let t = if t < 0.0 { (-h + disc.sqrt()) / d2 } else { t };
            consider(t);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_grouped_in_thousands() {
        for (n, text) in [
            (0, "0"),
            (999, "999"),
            (1_000, "1,000"),
            (100_000, "100,000"),
            (4_007_012, "4,007,012"),
        ] {
            assert_eq!(grouped(n), text);
        }
    }

    #[test]
    fn a_sphere_is_hit_at_its_near_surface_and_missed_beside_it() {
        let shape = PickShape::Sphere {
            center: Vec3::new(0.0, 0.0, -10.0),
            radius: 2.0,
        };
        let hit = shape.ray(Vec3::ZERO, -Vec3::Z).unwrap().unwrap();
        assert!((hit - 8.0).abs() < 1e-4, "{hit}");
        assert_eq!(shape.ray(Vec3::new(3.0, 0.0, 0.0), -Vec3::Z), Some(None));
    }

    #[test]
    fn a_capsule_is_hit_along_its_side_and_at_its_cap() {
        let shape = PickShape::Capsule {
            a: Vec3::new(0.0, -2.0, -10.0),
            b: Vec3::new(0.0, 2.0, -10.0),
            radius: 1.0,
        };
        let side = shape
            .ray(Vec3::new(0.0, 1.0, 0.0), -Vec3::Z)
            .unwrap()
            .unwrap();
        assert!((side - 9.0).abs() < 1e-4, "{side}");
        let cap = shape
            .ray(Vec3::new(0.0, 2.5, 0.0), -Vec3::Z)
            .unwrap()
            .unwrap();
        assert!(cap > 9.0 && cap < 10.0, "{cap}");
        assert_eq!(shape.ray(Vec3::new(0.0, 3.2, 0.0), -Vec3::Z), Some(None));
    }

    #[test]
    fn a_box_and_a_custom_shape_leave_the_answer_to_the_broad_phase_or_the_kind() {
        let (min, max) = (Vec3::splat(-1.0), Vec3::splat(1.0));
        assert_eq!(PickShape::Box { min, max }.ray(Vec3::ZERO, Vec3::X), None);
        assert_eq!(
            PickShape::Custom { min, max }.ray(Vec3::ZERO, Vec3::X),
            None
        );
    }
}

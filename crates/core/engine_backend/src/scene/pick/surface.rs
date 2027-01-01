//! The surface a ray meets in the scene's content, in world terms: what a tool that puts things
//! on the ground (a scatter brush) asks. It reads the pick contracts and the ground a component
//! reports (`eye_altitude`), so it names no kind of content.

use glam::{DMat4, DQuat, DVec3, Vec3};
use pulsar_scene_model::hierarchy_transform::{euler_degrees, world_matrix_of};
use pulsar_scenedb::{Entity, World};

use super::{local_bounds, local_hits, DeferredRayTest, PickRay, RayTest};
use crate::scene::{SceneWorldExt, StableId};
use crate::subsystems::render::helio_renderer::camera_ground::GroundQueries;

/// The rotation, in the degrees a transform holds, that turns an upright
/// object to stand on a surface facing `normal`: its up goes along `normal`
/// by the shortest turn.
pub fn standing_on(normal: DVec3) -> [f32; 3] {
    normal.try_normalize().map_or([0.0; 3], |up| {
        euler_degrees(DQuat::from_rotation_arc(DVec3::Y, up))
    })
}

/// One object the ray may meet: its transform and the world box of what it holds.
struct Surface {
    entity: Entity,
    into_local: DMat4,
    min: DVec3,
    max: DVec3,
}

/// The surfaces of a world, gathered once and asked many times: keep one for the samples of one
/// brush step.
pub struct Surfaces {
    objects: Vec<Surface>,
    ground: GroundQueries,
}

impl Surfaces {
    /// The shown objects' content, without the objects `ignore` accepts (what is being painted).
    pub fn collect(world: &World, ignore: &dyn Fn(Entity) -> bool) -> Self {
        let objects = world
            .query::<&StableId>()
            .filter_map(|(entity, _)| {
                if !world.is_shown(entity) || ignore(entity) {
                    return None;
                }
                let (low, high) = local_bounds(world, entity)?;
                let into_world = world_matrix_of(world, entity)?;
                if into_world.determinant().abs() < 1e-12 {
                    return None;
                }
                let (mut min, mut max) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
                for corner in 0..8 {
                    let pick = |bit: u32, a: f32, b: f32| if corner & bit == 0 { a } else { b };
                    let point = into_world.transform_point3(DVec3::new(
                        f64::from(pick(1, low.x, high.x)),
                        f64::from(pick(2, low.y, high.y)),
                        f64::from(pick(4, low.z, high.z)),
                    ));
                    min = min.min(point);
                    max = max.max(point);
                }
                Some(Surface {
                    entity,
                    into_local: into_world.inverse(),
                    min,
                    max,
                })
            })
            .collect();
        Self {
            objects,
            ground: GroundQueries::default(),
        }
    }

    /// The box around everything gathered.
    pub fn bounds(&self) -> Option<(DVec3, DVec3)> {
        self.objects.iter().fold(None, |union, object| {
            Some(match union {
                Some((min, max)) => (object.min.min(min), object.max.max(max)),
                None => (object.min, object.max),
            })
        })
    }

    /// The objects whose box, as `project` draws it, comes within `margin` pixels of `cursor`.
    pub(crate) fn near_screen(
        &self,
        cursor: glam::Vec2,
        margin: f32,
        project: impl Fn(DVec3) -> Option<glam::Vec2>,
    ) -> Vec<Entity> {
        self.objects
            .iter()
            .filter(|object| {
                let (mut low, mut high) = (glam::Vec2::INFINITY, glam::Vec2::NEG_INFINITY);
                for corner in 0..8 {
                    let pick = |bit: u32, a: f64, b: f64| if corner & bit == 0 { a } else { b };
                    let point = DVec3::new(
                        pick(1, object.min.x, object.max.x),
                        pick(2, object.min.y, object.max.y),
                        pick(4, object.min.z, object.max.z),
                    );
                    // A box that reaches behind the camera has no screen box.
                    let Some(screen) = project(point) else {
                        return false;
                    };
                    low = low.min(screen);
                    high = high.max(screen);
                }
                cursor.cmpge(low - margin).all() && cursor.cmple(high + margin).all()
            })
            .map(|object| object.entity)
            .collect()
    }

    /// The distance along the unit `direction` from `origin` to the nearest content surface, if
    /// the ray meets one. Waits for geometry that must be read.
    pub fn cast(&self, world: &World, origin: DVec3, direction: DVec3) -> Option<f64> {
        self.begin_cast(world, origin, direction)
            .resolve()
            .map(|(distance, _)| distance)
    }

    /// [`Self::cast`] in two steps, for a caller that must not wait for the disk while it
    /// holds the scene: this one tests what is in memory, and [`Cast::resolve`], which needs
    /// no world, runs the tests that read.
    pub fn begin_cast(&self, world: &World, origin: DVec3, direction: DVec3) -> Cast {
        let mut cast = Cast {
            nearest: None,
            deferred: Vec::new(),
        };
        for surface in &self.objects {
            if !meets_box(origin, direction, surface.min, surface.max) {
                continue;
            }
            let local_origin = surface.into_local.transform_point3(origin).as_vec3();
            // Not normalised: the hit parameter stays a world distance.
            let local_direction: Vec3 = surface.into_local.transform_vector3(direction).as_vec3();
            let ray = PickRay {
                origin: local_origin,
                direction: local_direction,
                world_origin: origin,
                world_direction: direction,
            };
            local_hits(world, surface.entity, &ray, |test| match test {
                RayTest::Done(hit) => cast.meet(hit, surface.entity),
                RayTest::Coarse(_) => {}
                RayTest::Deferred(test) => cast.deferred.push((surface.entity, test)),
            });
        }
        cast
    }

    /// [`Self::cast`], with the unit outward side of the surface where the ray
    /// meets it, measured by rays a little to either side. Faces the ray's
    /// origin; against the ray where the neighbours miss (an edge).
    pub fn cast_with_normal(
        &self,
        world: &World,
        origin: DVec3,
        direction: DVec3,
    ) -> Option<(f64, DVec3)> {
        let probes = probe_rays(direction);
        let distance = self.cast(world, origin, probes[0])?;
        let normal = probe_normal(origin, &probes, distance, |probe| {
            self.cast(world, origin, probes[probe])
        });
        Some((distance, normal))
    }

    /// The height of the ground straight below `from`: the higher of the content's surface and
    /// the ground a component reports.
    pub fn height_below(&mut self, world: &mut World, from: DVec3) -> Option<f64> {
        let content = self.cast(world, from, DVec3::NEG_Y).map(|t| from.y - t);
        let reported = self.reported_below(world, from).map(|t| from.y - t);
        match (content, reported) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    }

    /// Whether any component reports ground, so that [`Self::reported_below`], which needs the
    /// world for writing, is worth asking.
    pub fn reports_ground(&mut self, world: &World) -> bool {
        self.ground.reports(world)
    }

    /// How far below `from` the ground is that a component reports (negative: `from` is under
    /// it). Content answers at once, so this never waits for the disk.
    pub fn reported_below(&mut self, world: &mut World, from: DVec3) -> Option<f64> {
        self.ground.ground(world, from).altitude
    }
}

/// One ray against the surfaces: the nearest hit so far, and the tests still to run.
pub struct Cast {
    nearest: Option<(f32, Entity)>,
    deferred: Vec<(Entity, DeferredRayTest)>,
}

impl Cast {
    fn meet(&mut self, hit: Option<f32>, entity: Entity) {
        if let Some(t) = hit.filter(|t| *t >= 0.0 && t.is_finite()) {
            if self.nearest.is_none_or(|(best, _)| t < best) {
                self.nearest = Some((t, entity));
            }
        }
    }

    /// Whether [`Self::resolve`] may read from the disk.
    pub fn may_wait(&self) -> bool {
        !self.deferred.is_empty()
    }

    /// The distance to the nearest surface and the object it is of.
    pub fn resolve(mut self) -> Option<(f64, Entity)> {
        for (entity, test) in std::mem::take(&mut self.deferred) {
            self.meet(test(), entity);
        }
        self.nearest.map(|(t, entity)| (f64::from(t), entity))
    }
}

/// How far to the side, per unit along, the rays that measure a surface's side go.
const SPREAD: f64 = 1.0e-3;

/// The rays that measure a surface: `direction` itself, then one a little to
/// either side of it along two axes.
pub fn probe_rays(direction: DVec3) -> [DVec3; 5] {
    let across = direction.any_orthonormal_vector();
    let other = direction.cross(across);
    let aside = |offset: DVec3| (direction + offset * SPREAD).normalize();
    [
        direction,
        aside(across),
        aside(-across),
        aside(other),
        aside(-other),
    ]
}

/// The unit outward side of the surface `distance` along the first of `probes`, from how far
/// `reach(i)` says `probes[i]` goes. Faces `origin`; against the ray where the neighbours
/// miss (an edge).
pub fn probe_normal(
    origin: DVec3,
    probes: &[DVec3; 5],
    distance: f64,
    mut reach: impl FnMut(usize) -> Option<f64>,
) -> DVec3 {
    let direction = probes[0];
    let hit = origin + direction * distance;
    // A neighbour of the hit: `None` when it misses or lands on something
    // much nearer or farther.
    let mut neighbour = |probe: usize| {
        let at = origin + probes[probe] * reach(probe)?;
        ((at - hit).length() <= distance * SPREAD * 20.0).then_some(at - hit)
    };
    let mut side = |probe: usize| neighbour(probe).or_else(|| neighbour(probe + 1).map(|v| -v));
    side(1)
        .zip(side(3))
        .and_then(|(a, b)| a.cross(b).try_normalize())
        .map_or(-direction, |n| if n.dot(direction) > 0.0 { -n } else { n })
}

/// Whether the ray `origin + t * direction`, `t >= 0`, enters the box.
fn meets_box(origin: DVec3, direction: DVec3, min: DVec3, max: DVec3) -> bool {
    let (mut near, mut far) = (0.0_f64, f64::INFINITY);
    for axis in 0..3 {
        let (o, d) = (origin[axis], direction[axis]);
        if d == 0.0 {
            if o < min[axis] || o > max[axis] {
                return false;
            }
            continue;
        }
        let a = (min[axis] - o) / d;
        let b = (max[axis] - o) / d;
        near = near.max(a.min(b));
        far = far.min(a.max(b));
    }
    near <= far
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ray_down_meets_a_box_under_it_and_not_one_beside() {
        let (min, max) = (DVec3::new(-1.0, 0.0, -1.0), DVec3::new(1.0, 1.0, 1.0));
        assert!(meets_box(
            DVec3::new(0.0, 10.0, 0.0),
            DVec3::NEG_Y,
            min,
            max
        ));
        assert!(!meets_box(
            DVec3::new(3.0, 10.0, 0.0),
            DVec3::NEG_Y,
            min,
            max
        ));
        assert!(!meets_box(DVec3::new(0.0, 10.0, 0.0), DVec3::Y, min, max));
    }

    /// A test kind: a slab 10 across and 1 thick.
    struct Slab;

    inventory::submit! {
        crate::scene::pick::PickRegistration {
            origin: pulsar_plugins::engine_origin!(),
            name: "test.surface_slab",
            shape: |world, object| {
                world.get::<Slab>(object)?;
                Some(crate::scene::pick::PickShape::Box {
                    min: Vec3::new(-5.0, -0.5, -5.0),
                    max: Vec3::new(5.0, 0.5, 5.0),
                })
            },
            // The top face, which is what a ray from above meets.
            hit: Some(|world, object, ray| {
                world.get::<Slab>(object)?;
                let t = (0.5 - ray.origin.y) / ray.direction.y;
                let at = ray.origin + ray.direction * t;
                let on = at.x.abs() <= 5.0 && at.z.abs() <= 5.0;
                Some(crate::scene::pick::RayTest::Done(on.then_some(t)))
            }),
            triangles: None,
            sub_objects: None,
        }
    }

    /// [`Slab`] whose test has to read first.
    struct ReadSlab;

    inventory::submit! {
        crate::scene::pick::PickRegistration {
            origin: pulsar_plugins::engine_origin!(),
            name: "test.surface_read_slab",
            shape: |world, object| {
                world.get::<ReadSlab>(object)?;
                Some(crate::scene::pick::PickShape::Custom {
                    min: Vec3::new(-5.0, -0.5, -5.0),
                    max: Vec3::new(5.0, 0.5, 5.0),
                })
            },
            hit: Some(|world, object, ray| {
                world.get::<ReadSlab>(object)?;
                let t = (0.5 - ray.origin.y) / ray.direction.y;
                Some(crate::scene::pick::RayTest::Deferred(Box::new(move || Some(t))))
            }),
            triangles: None,
            sub_objects: None,
        }
    }

    // A slope inside a room that is itself turned and a long way out, as the
    // deck of a ship in its own frame is: a drop lands on the slope and stands
    // on it.
    #[test]
    fn a_drop_stands_on_a_tilted_surface_in_a_turned_frame() {
        use crate::scene::{SpawnObject, TransformValue};
        use pulsar_scene_model::hierarchy_transform::world_matrix_of;

        let mut world = World::new();
        let place = |world: &mut World, parent, position, rotation| {
            let transform = TransformValue {
                position,
                rotation,
                ..Default::default()
            };
            let spec = SpawnObject::new("o")
                .with_parent(parent)
                .with_transform(transform);
            world.spawn_object(spec).unwrap()
        };
        let far = [4.0e6, 100.0, -2.0e6];
        let frame = place(&mut world, None, far, [0.0, 40.0, 10.0]);
        let slab = place(&mut world, Some(frame), [3.0, 0.0, 0.0], [20.0, 0.0, 0.0]);
        world.insert(slab, Slab);

        let matrix = world_matrix_of(&world, slab).unwrap();
        let up = matrix.transform_vector3(DVec3::Y).normalize();
        let top = matrix.transform_point3(DVec3::new(0.0, 0.5, 0.0));

        let surfaces = Surfaces::collect(&world, &|_| false);
        let from = top + DVec3::Y * 50.0;
        let (distance, normal) = surfaces
            .cast_with_normal(&world, from, DVec3::NEG_Y)
            .expect("the slab is under the ray");
        assert!((from + DVec3::NEG_Y * distance - top).length() < 0.01);
        assert!(normal.dot(up) > 0.999, "{normal} for {up}");

        // The object stood there has its up along the slope's.
        let placed = place(&mut world, None, top.to_array(), standing_on(normal));
        let stood = world_matrix_of(&world, placed)
            .unwrap()
            .transform_vector3(DVec3::Y)
            .normalize();
        assert!(stood.dot(up) > 0.999, "{stood} for {up}");
    }

    // The test that reads is left for later: it runs with the world gone, and
    // the nearest surface and its object are the answer either way.
    #[test]
    fn a_cast_names_the_object_and_runs_the_reading_tests_later() {
        use crate::scene::{SpawnObject, TransformValue};

        let mut world = World::new();
        let at = |world: &mut World, y| {
            let transform = TransformValue {
                position: [0.0, y, 0.0],
                ..Default::default()
            };
            let spec = SpawnObject::new("slab").with_transform(transform);
            world.spawn_object(spec).unwrap()
        };
        let high = at(&mut world, 2.0);
        let low = at(&mut world, 0.0);
        world.insert(high, ReadSlab);
        world.insert(low, Slab);

        let surfaces = Surfaces::collect(&world, &|_| false);
        let cast = surfaces.begin_cast(&world, DVec3::new(0.0, 10.0, 0.0), DVec3::NEG_Y);
        assert!(cast.may_wait());
        drop(world);
        let (distance, object) = cast.resolve().unwrap();
        assert_eq!(object, high);
        assert!((distance - 7.5).abs() < 1e-4, "{distance}");
    }

    #[test]
    fn level_ground_leaves_an_object_as_it_is() {
        assert_eq!(standing_on(DVec3::Y), [0.0; 3]);
        assert_eq!(standing_on(DVec3::ZERO), [0.0; 3]);
    }
}

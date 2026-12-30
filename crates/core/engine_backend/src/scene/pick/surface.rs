//! The surface a ray meets in the scene's content, in world terms: what a tool that puts things
//! on the ground (a scatter brush) asks. It reads the pick contracts and the ground a component
//! reports (`eye_altitude`), so it names no kind of content.

use glam::{DMat4, DVec3, Vec3};
use pulsar_scene_model::hierarchy_transform::world_matrix_of;
use pulsar_scenedb::{Entity, World};

use super::{local_bounds, local_hits, PickRay};
use crate::scene::{SceneWorldExt, StableId};
use crate::subsystems::render::helio_renderer::camera_ground::GroundQueries;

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
        let mut best: Option<f32> = None;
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
            local_hits(world, surface.entity, &ray, |test| {
                if let Some(t) = test.resolve().filter(|t| *t >= 0.0 && t.is_finite()) {
                    best = Some(best.map_or(t, |b| b.min(t)));
                }
            });
        }
        best.map(f64::from)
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
        const SPREAD: f64 = 1.0e-3;
        let distance = self.cast(world, origin, direction)?;
        let hit = origin + direction * distance;
        let across = direction.any_orthonormal_vector();
        let other = direction.cross(across);
        // A neighbour of the hit: `None` when it misses or lands on something
        // much nearer or farther.
        let neighbour = |offset: DVec3| {
            let aside = (direction + offset * SPREAD).normalize();
            let at = origin + aside * self.cast(world, origin, aside)?;
            ((at - hit).length() <= distance * SPREAD * 20.0).then_some(at - hit)
        };
        let side = |axis: DVec3| neighbour(axis).or_else(|| neighbour(-axis).map(|v| -v));
        let normal = side(across)
            .zip(side(other))
            .and_then(|(a, b)| a.cross(b).try_normalize())
            .map_or(-direction, |n| if n.dot(direction) > 0.0 { -n } else { n });
        Some((distance, normal))
    }

    /// The height of the ground straight below `from`: the higher of the content's surface and
    /// the ground a component reports.
    pub fn height_below(&mut self, world: &mut World, from: DVec3) -> Option<f64> {
        let content = self.cast(world, from, DVec3::NEG_Y).map(|t| from.y - t);
        let reported = self
            .ground
            .ground(world, from)
            .altitude
            .map(|altitude| from.y - altitude);
        match (content, reported) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    }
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
}

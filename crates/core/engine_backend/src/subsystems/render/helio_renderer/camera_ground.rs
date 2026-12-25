//! The ground under a camera, as the scene's content reports it.
//!
//! Any component may report ground through its methods, called by name the
//! way scripts call them: `eye_altitude(x, y, z)` (height above the
//! ground below), `ground_up_x/_y/_z(x, y, z)` (the local vertical),
//! `ground_lift(x, y, z)` (how far a point inside solid ground must rise to
//! leave it), `clip_near(x, y, z)` and `clip_far(x, y, z)` (the clip planes
//! the content certifies around an eye). A voxel terrain reports them; the
//! renderer and cameras know no kind of content. They are asked on the
//! frame's thread, so content answers at once: roughly where it would have
//! to make ground first, and better in a later frame. A method that fails (its
//! world not built yet) reports nothing for that content.
//!
//! Cameras use them to scale their speed with altitude and stand on the
//! local vertical (the editor viewport, the game's free camera), never
//! enter solid ground (the editor camera), and clip close to the eye
//! without clipping the ground.

use glam::DVec3;
use pulsar_scene_model::attachments::ComponentOwner;
use pulsar_scenedb::{ChangeCursor, ChangeRead, ComponentChange, ComponentId, Entity, World};

/// The ground under an eye.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CameraGround {
    /// The local vertical (away from a planet's centre).
    pub up: Option<DVec3>,
    /// Height above the ground directly below.
    pub altitude: Option<f64>,
}

/// Finds the scene content reporting ground and asks it. Keep one per
/// scene: the content is found again only when something it depends on
/// changed, so a level loading or an object moving does not walk every
/// component instance.
#[derive(Default)]
pub struct GroundQueries {
    found: Option<Found>,
    scratch: Vec<ComponentChange>,
    /// How many times every component instance was walked.
    #[cfg(test)]
    walks: usize,
}

/// The instances with ground methods, and what would change them.
struct Found {
    /// The world (its address) and its revision at the last look.
    world: (usize, u64),
    /// The kinds with a ground method.
    kinds: Vec<ComponentId>,
    /// Changes of those kinds' own components.
    kind_changes: Vec<ChangeCursor>,
    /// Changes of what says whether an instance counts: its owner link (and
    /// enabled flag), and the visibility and place in the tree that say
    /// whether the owner is shown.
    state_changes: [ChangeCursor; 3],
    /// Whether an instance of any kind has ever been there. While none has,
    /// no owner, visibility or parent change can add one.
    any: bool,
    providers: Vec<(Entity, ComponentId)>,
}

impl GroundQueries {
    /// The enabled component instances of shown objects that report ground.
    fn providers(&mut self, world: &World) -> Vec<(Entity, ComponentId)> {
        let at = (world as *const World as usize, world.revision());
        if let Some(found) = &self.found {
            if found.world == at {
                return found.providers.clone();
            }
        }
        let kinds = pulsar_world_registry::components_with_method("eye_altitude");
        self.providers_of(world, kinds)
    }

    /// [`Self::providers`] of a changed world, for `kinds`.
    fn providers_of(
        &mut self,
        world: &World,
        kinds: Vec<ComponentId>,
    ) -> Vec<(Entity, ComponentId)> {
        let at = (world as *const World as usize, world.revision());
        let held = self
            .found
            .take()
            .filter(|found| found.world.0 == at.0 && found.world.1 <= at.1 && found.kinds == kinds);
        let (found, walk) = match held {
            Some(mut found) => {
                let mut kinds_changed = false;
                for cursor in &mut found.kind_changes {
                    self.scratch.clear();
                    kinds_changed |= world.read_changes(cursor, &mut self.scratch)
                        == ChangeRead::Overflowed
                        || !self.scratch.is_empty();
                }
                let mut state_changed = false;
                for cursor in &mut found.state_changes {
                    self.scratch.clear();
                    state_changed |= world.read_changes(cursor, &mut self.scratch)
                        == ChangeRead::Overflowed
                        || !self.scratch.is_empty();
                }
                found.world = at;
                found.any |= kinds_changed;
                let walk = kinds_changed || (found.any && state_changed);
                (found, walk)
            }
            None => {
                // Opened before the walk: a change made during it is read next time.
                let found = Found {
                    world: at,
                    kind_changes: kinds
                        .iter()
                        .map(|cid| world.open_change_cursor_id(*cid))
                        .collect(),
                    state_changes: [
                        world.open_change_cursor::<ComponentOwner>(),
                        world.open_change_cursor::<pulsar_scene_model::Visibility>(),
                        world.open_change_cursor::<pulsar_scene_model::Parent>(),
                    ],
                    kinds,
                    any: false,
                    providers: Vec::new(),
                };
                (found, true)
            }
        };
        let mut found = found;
        if walk && !found.kinds.is_empty() {
            profiling::profile_scope!("camera_ground: find providers");
            #[cfg(test)]
            {
                self.walks += 1;
            }
            let mut any = found.any;
            let kinds = &found.kinds;
            found.providers = world
                .query::<&ComponentOwner>()
                .flat_map(|(instance, owner)| {
                    kinds
                        .iter()
                        .filter(move |cid| world.has_component(instance, **cid))
                        .map(move |cid| (instance, owner, *cid))
                })
                .inspect(|_| any = true)
                .filter(|(_, owner, _)| {
                    owner.is_enabled() && pulsar_scene_model::shown::is_shown(world, owner.entity())
                })
                .map(|(instance, _, cid)| (instance, cid))
                .collect();
            found.any = any;
        }
        let providers = found.providers.clone();
        self.found = Some(found);
        providers
    }

    /// Whether any content reports ground, or pulls. Asking a provider needs
    /// `&mut World`, so a host checks this under the scene's read lock first
    /// and takes the write lock only when there is someone to ask: most levels
    /// have no such content, and then every query answers nothing.
    pub fn reports(&mut self, world: &World) -> bool {
        !self.providers(world).is_empty() || !pulsar_gravity::wells(world).is_empty()
    }

    /// `method(eye)` of every provider that answers.
    fn ask(&mut self, world: &mut World, method: &str, eye: DVec3) -> Vec<f64> {
        if !eye.is_finite() {
            return Vec::new();
        }
        profiling::profile_scope!("camera_ground_ask");
        self.providers(world)
            .into_iter()
            .filter_map(|provider| ask(world, provider, method, eye))
            .collect()
    }

    /// The ground under `eye`: the altitude above the nearest, and which way
    /// is up: away from the planets that pull there
    /// ([`pulsar_gravity`]), else the nearest ground's own vertical.
    pub fn ground(&mut self, world: &mut World, eye: DVec3) -> CameraGround {
        if !eye.is_finite() {
            return CameraGround::default();
        }
        let nearest = self
            .providers(world)
            .into_iter()
            .filter_map(|provider| Some((ask(world, provider, "eye_altitude", eye)?, provider)))
            .min_by(|(a, _), (b, _)| a.total_cmp(b));
        let pulled = pulsar_gravity::Gravity {
            level: DVec3::ZERO,
            wells: pulsar_gravity::wells(world),
        };
        let up = pulled.up(eye).or_else(|| {
            let (_, provider) = nearest?;
            let mut axis = |method| ask(world, provider, method, eye);
            let up = [
                axis("ground_up_x")?,
                axis("ground_up_y")?,
                axis("ground_up_z")?,
            ];
            DVec3::from(up).try_normalize()
        });
        CameraGround {
            up,
            altitude: nearest.map(|(altitude, _)| altitude),
        }
    }

    /// Where a camera at `eye` should be instead, when `eye` is inside
    /// solid ground: just above it, along the local vertical.
    pub fn lift_out_of_ground(&mut self, world: &mut World, eye: DVec3) -> Option<DVec3> {
        let lift = self
            .ask(world, "ground_lift", eye)
            .into_iter()
            .reduce(f64::max)
            .filter(|lift| *lift > 0.0)?;
        let up = self.ground(world, eye).up.unwrap_or(DVec3::Y);
        Some(eye + up * lift)
    }

    /// The clip planes the content certifies around `eye`: the nearest
    /// near and the farthest far of every provider.
    pub fn clip_range(&mut self, world: &mut World, eye: DVec3) -> Option<(f32, f32)> {
        let near = self
            .ask(world, "clip_near", eye)
            .into_iter()
            .reduce(f64::min)?;
        let far = self
            .ask(world, "clip_far", eye)
            .into_iter()
            .reduce(f64::max)?;
        let (near, far) = (near as f32, far as f32);
        (near > 0.0 && far > near).then_some((near, far))
    }
}

/// `method(eye)` of one provider, if it answers.
fn ask(
    world: &mut World,
    (instance, cid): (Entity, ComponentId),
    method: &str,
    eye: DVec3,
) -> Option<f64> {
    let mut args: Vec<Box<dyn std::any::Any>> =
        vec![Box::new(eye.x), Box::new(eye.y), Box::new(eye.z)];
    let answer = world
        .call_component_method(instance, cid, method, &mut args)
        .ok()??;
    answer
        .downcast::<f64>()
        .ok()
        .map(|v| *v)
        .filter(|v| v.is_finite())
}

/// How much faster than its base speed a camera flies over `ground`: the
/// base speed within 20 m of the ground, 50x at 1 km, orbit in seconds.
pub fn altitude_speed_scale(ground: &CameraGround) -> f64 {
    ground
        .altitude
        .map_or(1.0, |h| (h / 20.0).clamp(1.0, 1.0e6))
}

/// Whether a camera's forward is where it looks (1) or level with the ground
/// (0) over `ground`: level near the ground, as one walks; high over it, where
/// level would only ever circle the planet, one flies to what one looks at,
/// another planet too.
pub fn flight_freedom(ground: &CameraGround) -> f32 {
    const LEVEL_M: f64 = 500.0;
    const FREE_M: f64 = 5_000.0;
    ground.altitude.map_or(0.0, |altitude| {
        let t = ((altitude - LEVEL_M) / (FREE_M - LEVEL_M)).clamp(0.0, 1.0);
        (t * t * (3.0 - 2.0 * t)) as f32
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flight_is_level_near_the_ground_and_free_high_over_it() {
        let at = |altitude| flight_freedom(&CameraGround { up: None, altitude });
        assert_eq!(at(None), 0.0);
        assert_eq!(at(Some(300.0)), 0.0);
        assert_eq!(at(Some(400_000.0)), 1.0);
        let between = [600.0, 1_000.0, 2_000.0, 4_000.0].map(|h| at(Some(h)));
        assert!(between.is_sorted() && between[0] > 0.0 && between[3] < 1.0);
    }

    #[test]
    fn a_scene_without_ground_content_has_nobody_to_ask() {
        let mut world = World::new();
        world.spawn();
        assert!(!GroundQueries::default().reports(&world));
    }

    /// Every component instance is walked only when an instance of a ground
    /// kind could have come, gone or changed whether it counts.
    #[test]
    fn a_changing_world_without_ground_content_is_walked_once() {
        #[derive(Clone, Copy)]
        struct Ground;
        let kinds = || vec![pulsar_scenedb::component_id::<Ground>()];
        let mut world = World::new();
        world.attach_change_tracker(pulsar_scenedb::SharedChangeTracker::new());
        let owner = world.spawn();
        let mut queries = GroundQueries::default();
        assert!(queries.providers_of(&world, kinds()).is_empty());
        // A level loading: instances of other kinds appear.
        for _ in 0..100 {
            let instance = world.spawn();
            world.insert(instance, ComponentOwner::new(owner, true));
            assert!(queries.providers_of(&world, kinds()).is_empty());
        }
        assert_eq!(queries.walks, 1);

        let ground = world.spawn();
        world.insert(ground, ComponentOwner::new(owner, true));
        world.insert(ground, Ground);
        assert_eq!(queries.providers_of(&world, kinds()).len(), 1);
        assert_eq!(queries.walks, 2);

        // Disabled, then enabled again: both are seen.
        world.insert(ground, ComponentOwner::new(owner, false));
        assert!(queries.providers_of(&world, kinds()).is_empty());
        world.insert(ground, ComponentOwner::new(owner, true));
        assert_eq!(queries.providers_of(&world, kinds()).len(), 1);

        world.despawn(ground);
        assert!(queries.providers_of(&world, kinds()).is_empty());
    }

    #[test]
    fn speed_grows_with_altitude() {
        let at = |altitude| CameraGround { up: None, altitude };
        assert_eq!(altitude_speed_scale(&at(None)), 1.0);
        assert_eq!(altitude_speed_scale(&at(Some(2.0))), 1.0);
        assert_eq!(altitude_speed_scale(&at(Some(1_000.0))), 50.0);
    }
}

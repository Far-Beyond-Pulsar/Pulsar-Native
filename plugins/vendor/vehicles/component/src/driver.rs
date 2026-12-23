//! A session's vehicles inside the physics steps: what physics finds becomes
//! what [`vehicles_sim`] is told, and what that answers becomes pushes.
//!
//! The simulation's thread steps; the game thread sets controls and reads
//! outputs between runs, through the same lock.

use glam::{DVec3, Vec3};
use parking_lot::Mutex;
use physics_api::drive::{BodyDriver, BodyState, Member, Motion, Step, StepPush, StepScene};
use physics_api::world::{Filter, Hit, Placed, Ray, Shape};
use pulsar_scenedb::Entity;
use vehicles_sim::state::WheelImpulse;
use vehicles_sim::{
    BodyMotion, Controls, Probe, ProbeHit, ProbeShape, StepOutput, SurfaceIndex, Vehicle,
};

/// A vehicle on an object's body.
pub struct Driven {
    /// The object with the body.
    pub object: Entity,
    pub vehicle: Vehicle,
    /// Taken as they are by every step until they are set again.
    pub controls: Controls,
    /// What the last step was given.
    given: Controls,
    hits: Vec<Option<ProbeHit>>,
    /// By wheel: whom it stands on.
    ground: Vec<Option<Entity>>,
}

impl Driven {
    pub fn new(object: Entity, vehicle: Vehicle) -> Self {
        let count = vehicle.spec().wheels.len();
        Self {
            object,
            vehicle,
            controls: Controls::default(),
            given: Controls::default(),
            hits: Vec::with_capacity(count),
            ground: Vec::with_capacity(count),
        }
    }

    /// How far from the object's origin its wheels look for ground, metres.
    fn reach(&self) -> f32 {
        let wheels = self.vehicle.spec().wheels.iter();
        let reaches = wheels.map(|wheel| {
            let size = wheel.radius.hypot(wheel.width);
            wheel.mount.length() + wheel.suspension.droop + size
        });
        reaches.fold(0.0, f32::max)
    }

    fn step(&mut self, step: &Step, scene: &dyn StepScene, out: &mut Vec<StepPush>) {
        let Some(body) = scene.body(self.object) else {
            return;
        };
        // A resting vehicle whose brake is let go may roll away.
        let touched = self.controls != self.given;
        let rests = body.asleep && self.vehicle.output().resting;
        if body.motion != Motion::Dynamic || (rests && !touched) {
            return;
        }
        self.given = self.controls;
        let motion = motion(&body);
        let filter = Filter {
            ignore: &[self.object],
            ..Filter::default()
        };
        self.hits.clear();
        self.ground.clear();
        let spec = self.vehicle.spec().clone();
        for probe in self.vehicle.probes(&motion) {
            let found = cast(scene, probe, body.center_of_mass, &filter);
            self.ground.push(found.as_ref().and_then(|hit| hit.object));
            self.hits.push(found.map(|hit| {
                let surface = spec.surfaces.index(hit.surface);
                told(scene, &hit, body.center_of_mass, surface)
            }));
        }
        let step = vehicles_sim::Step {
            seconds: step.seconds,
            gravity: step.gravity,
            ..vehicles_sim::Step::default()
        };
        let output = self
            .vehicle
            .step(&step, &motion, &self.controls, &self.hits);
        let wake = touched || !output.resting;
        push(&body, self.object, output, wake, &self.ground, out);
    }
}

/// `body` as the simulation of a vehicle is told of it.
fn motion(body: &BodyState) -> BodyMotion {
    BodyMotion {
        rotation: body.rotation,
        linear: body.linear,
        angular: body.angular,
        mass: body.mass,
        inverse_inertia: body.inverse_inertia,
    }
}

fn cast(scene: &dyn StepScene, probe: &Probe, center: DVec3, filter: &Filter) -> Option<Hit> {
    let start = center + probe.start.as_dvec3();
    match probe.shape {
        ProbeShape::Point => {
            let ray = Ray::new(start, probe.direction, probe.length);
            scene.raycast(&ray, filter)
        }
        ProbeShape::Cylinder {
            radius,
            width,
            rotation,
        } => {
            let height = width;
            let wheel = Placed::at(Shape::Cylinder { radius, height }, start).rotated(rotation);
            scene.sweep(&wheel, probe.direction, probe.length, filter)
        }
    }
}

/// `hit`, from `center`, with what its ground does.
fn told(scene: &dyn StepScene, hit: &Hit, center: DVec3, surface: SurfaceIndex) -> ProbeHit {
    let ground = hit.object.and_then(|object| scene.body(object));
    let dynamic = ground.filter(|ground| ground.motion == Motion::Dynamic);
    ProbeHit {
        distance: hit.distance,
        point: (hit.point - center).as_vec3(),
        normal: hit.normal,
        surface,
        ground_velocity: ground.map_or(Vec3::ZERO, |ground| ground.velocity_at(hit.point)),
        ground_inverse_mass: dynamic.map_or(0.0, |ground| {
            let place = (hit.point - ground.center_of_mass).as_vec3();
            motion(&ground).inverse_mass_at(place, hit.normal)
        }),
    }
}

/// What `output` asks of the body, and the other half of it of the ground.
fn push(
    body: &BodyState,
    object: Entity,
    output: &StepOutput,
    wake: bool,
    ground: &[Option<Entity>],
    out: &mut Vec<StepPush>,
) {
    for (WheelImpulse { impulse, point }, ground) in output.wheels.iter().zip(ground) {
        if *impulse == Vec3::ZERO {
            continue;
        }
        let point = body.center_of_mass + point.as_dvec3();
        out.push(StepPush::at(object, *impulse, point).waking(wake));
        if let Some(ground) = ground {
            out.push(StepPush::at(*ground, -*impulse, point).waking(wake));
        }
    }
    let air = output.air;
    if air.linear != Vec3::ZERO || air.angular != Vec3::ZERO {
        let air_push = StepPush::on(object, air.linear).twisting(air.angular);
        out.push(air_push.waking(wake));
    }
}

/// Every vehicle of a session, for physics to call.
#[derive(Default)]
pub struct VehicleDriver {
    /// In the order they are stepped; their pushes come out in it.
    pub vehicles: Mutex<Vec<Driven>>,
}

impl BodyDriver for VehicleDriver {
    fn name(&self) -> &'static str {
        "vehicles.drive"
    }

    fn members(&self, out: &mut Vec<Member>) {
        out.extend(self.vehicles.lock().iter().map(|driven| Member {
            object: driven.object,
            reach: driven.reach(),
        }));
    }

    fn step(&self, step: &Step, scene: &dyn StepScene, out: &mut Vec<StepPush>) {
        for driven in self.vehicles.lock().iter_mut() {
            driven.step(step, scene, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use glam::{Mat3, Quat};
    use physics_api::world::{Found, LayerMask};
    use pulsar_scenedb::World;
    use vehicles_sim::BodyImpulse;

    use super::*;

    /// A raft at rest 1000 km out, with a body of its own on it.
    struct Raft {
        raft: Entity,
        car: Entity,
        swept: Mutex<Option<Placed>>,
    }

    const FAR: DVec3 = DVec3::new(1.0e6, 0.0, 0.0);

    fn state(position: DVec3, linear: Vec3) -> BodyState {
        BodyState {
            position,
            rotation: Quat::IDENTITY,
            center_of_mass: position,
            linear,
            angular: Vec3::ZERO,
            mass: 500.0,
            inverse_inertia: Mat3::ZERO,
            motion: Motion::Dynamic,
            asleep: false,
        }
    }

    impl StepScene for Raft {
        fn body(&self, object: Entity) -> Option<BodyState> {
            let raft = (object == self.raft).then(|| state(FAR, Vec3::X));
            raft.or_else(|| (object == self.car).then(|| state(FAR + DVec3::Y, Vec3::ZERO)))
        }
        fn layers(&self, _names: &str) -> LayerMask {
            LayerMask::ALL
        }
        fn raycast(&self, ray: &Ray, filter: &Filter) -> Option<Hit> {
            assert_eq!(filter.ignore, [self.car]);
            Some(Hit {
                found: Found {
                    object: Some(self.raft),
                    component: None,
                    layers: LayerMask::ALL,
                    surface: "ice",
                },
                point: ray.origin - DVec3::Y * 0.75,
                normal: Vec3::Y,
                distance: 0.75,
            })
        }
        fn sweep(&self, shape: &Placed, _: Vec3, _: f32, _: &Filter) -> Option<Hit> {
            *self.swept.lock() = Some(*shape);
            None
        }
    }

    fn raft() -> Raft {
        let mut world = World::new();
        Raft {
            raft: world.spawn(),
            car: world.spawn(),
            swept: Mutex::default(),
        }
    }

    #[test]
    fn a_hit_far_from_the_origin_is_told_from_the_centre_of_mass() {
        let scene = raft();
        let center = FAR + DVec3::Y;
        let probe = Probe {
            start: Vec3::new(0.25, 0.0, -1.5),
            direction: Vec3::NEG_Y,
            length: 1.0,
            shape: ProbeShape::Point,
        };
        let filter = Filter {
            ignore: &[scene.car],
            ..Filter::default()
        };
        let hit = cast(&scene, &probe, center, &filter).unwrap();
        let told = told(&scene, &hit, center, SurfaceIndex(1));
        assert_eq!(told.point, Vec3::new(0.25, -0.75, -1.5));
        assert_eq!(told.ground_velocity, Vec3::X);
        assert_eq!(told.ground_inverse_mass, 1.0 / 500.0);

        // A wheel lies along its axle: the cylinder's Y is turned to X.
        let rotation = Quat::from_rotation_arc(Vec3::Y, Vec3::X);
        let wheel = Probe {
            shape: ProbeShape::Cylinder {
                radius: 0.3,
                width: 0.2,
                rotation,
            },
            ..probe
        };
        assert!(cast(&scene, &wheel, center, &filter).is_none());
        let swept = scene.swept.lock().unwrap();
        assert_eq!(swept.rotation, rotation);
        assert_eq!(
            swept.shape,
            Shape::Cylinder {
                radius: 0.3,
                height: 0.2
            }
        );
    }

    #[test]
    fn what_carries_a_wheel_gets_the_other_half_of_its_push() {
        let scene = raft();
        let body = scene.body(scene.car).unwrap();
        let output = StepOutput {
            wheels: vec![
                WheelImpulse {
                    impulse: Vec3::Y * 40.0,
                    point: Vec3::X,
                },
                WheelImpulse::default(),
            ],
            air: BodyImpulse {
                linear: Vec3::Z,
                angular: Vec3::X,
            },
            ..StepOutput::default()
        };
        let mut out = Vec::new();
        push(
            &body,
            scene.car,
            &output,
            false,
            &[Some(scene.raft), None],
            &mut out,
        );
        let at = body.center_of_mass + DVec3::X;
        assert_eq!(
            out,
            [
                StepPush::at(scene.car, Vec3::Y * 40.0, at).waking(false),
                StepPush::at(scene.raft, Vec3::Y * -40.0, at).waking(false),
                StepPush::on(scene.car, Vec3::Z)
                    .twisting(Vec3::X)
                    .waking(false),
            ]
        );
    }

    #[test]
    fn a_vehicle_steps_with_physics() {
        let scene = raft();
        let spec = std::sync::Arc::new(vehicles_sim::sample::hatchback());
        let driver = VehicleDriver::default();
        let vehicle = Vehicle::new(spec.clone()).unwrap();
        driver.vehicles.lock().push(Driven::new(scene.car, vehicle));
        let mut members = Vec::new();
        driver.members(&mut members);
        assert_eq!(members[0].object, scene.car);
        let lowest = spec.wheels[0].mount.length() + spec.wheels[0].radius;
        assert!(members[0].reach > lowest, "{members:?}");

        let step = Step {
            index: 0,
            seconds: 1.0 / 60.0,
            gravity: Vec3::Y * -9.81,
        };
        driver.step(&step, &scene, &mut Vec::new());
        let vehicles = driver.vehicles.lock();
        let hits = &vehicles[0].hits;
        assert_eq!(hits.len(), 4);
        let surface = hits[0].unwrap().surface;
        assert_eq!(spec.surfaces.name(surface), "ice");
    }
}

//! A session's vehicles inside the physics steps: what physics finds becomes
//! what [`vehicles_sim`] is told, and what that answers becomes pushes.
//!
//! The simulation's thread owns the vehicles. The game thread never waits for
//! a step: it leaves vehicles that come and go in a list, a [`Wish`] behind a
//! lock of its own, and reads what the last step left in [`Shown`].
//!
//! # Repeatability
//!
//! Wishes are taken once a frame, before the frame's steps, vehicles are
//! stepped each from its own state and the scene as the step finds it, and
//! their pushes come out in the order of their objects, on however many
//! threads they were worked out.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use glam::{DVec3, Vec3};
use parking_lot::Mutex;
use physics_api::drive::{BodyDriver, BodyState, Member, Motion, Step, StepPush, StepScene};
use physics_api::world::{Filter, Hit, Placed, Ray, Shape};
use pulsar_scenedb::Entity;
use rayon::prelude::*;
use vehicles_sim::state::WheelImpulse;
use vehicles_sim::{
    BodyMotion, Probe, ProbeHit, ProbeShape, Readout, StepOutput, SurfaceIndex, Vehicle,
    VehicleSpec, VehicleState, WheelReadout,
};

use crate::events::{Happening, Watch};
use crate::settings::Settings;
use crate::wish::Wish;

/// Happenings kept for a game thread that does not come for them.
const MOST_HAPPENINGS: usize = 64;

/// How a wheel stood at the end of a step.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WheelPose {
    /// Radians, positive to the right.
    pub steer: f32,
    /// How far it has turned, radians, 0 to 2 pi.
    pub angle: f32,
    /// Metres from full droop.
    pub compression: f32,
    /// Radians per second.
    pub speed: f32,
}

/// What a vehicle's last step left for the game thread.
#[derive(Clone, Debug)]
pub struct Shown {
    /// Steps so far; the same number: nothing new.
    pub steps: u64,
    /// How long the last one was, seconds.
    pub seconds: f32,
    /// What to go on from ([`Vehicle::restore`]).
    pub state: VehicleState,
    pub readout: Readout,
    /// By wheel: load, slip, skid speed, ... For sounds and effects too.
    pub wheels: Vec<WheelReadout>,
    /// By wheel: where it touches the ground, in the world.
    pub contacts: Vec<Option<DVec3>>,
    /// By wheel, a step earlier.
    pub before: Vec<WheelPose>,
    happened: Vec<Happening>,
}

impl Shown {
    pub fn pose(&self, wheel: usize) -> WheelPose {
        let state = self.state.wheels.get(wheel);
        let steer = self.wheels.get(wheel).map_or(0.0, |wheel| wheel.steer);
        state.map_or_else(WheelPose::default, |state| WheelPose {
            steer,
            angle: state.angle,
            compression: state.compression,
            speed: state.speed,
        })
    }
}

/// What the two threads share of one vehicle.
#[derive(Debug)]
pub struct Link {
    pub spec: Arc<VehicleSpec>,
    wish: Mutex<Wish>,
    shown: Mutex<Shown>,
}

impl Link {
    fn new(vehicle: &Vehicle) -> Self {
        let spec = vehicle.spec().clone();
        let count = spec.wheels.len();
        let mut shown = Shown {
            steps: 0,
            seconds: 0.0,
            state: vehicle.state().clone(),
            readout: Readout {
                gear: vehicle.state().gear.gear,
                engine: vehicle.state().engine.mode,
                engine_speed: vehicle.state().engine.speed,
                ..Readout::default()
            },
            wheels: vec![WheelReadout::default(); count],
            contacts: vec![None; count],
            before: vec![WheelPose::default(); count],
            happened: Vec::with_capacity(MOST_HAPPENINGS),
        };
        for wheel in 0..count {
            shown.wheels[wheel].steer =
                vehicles_sim::steer::wheel_angle(&spec, wheel, shown.state.steer);
            shown.before[wheel] = shown.pose(wheel);
        }
        Self {
            spec,
            wish: Mutex::default(),
            shown: Mutex::new(shown),
        }
    }

    /// Asked for from the next frame's steps on.
    pub fn ask(&self, wish: Wish) {
        *self.wish.lock() = wish;
    }

    /// Look at the last step. The simulation waits meanwhile: be brief.
    pub fn look<R>(&self, look: impl FnOnce(&Shown) -> R) -> R {
        look(&self.shown.lock())
    }

    pub fn state(&self) -> VehicleState {
        self.look(|shown| shown.state.clone())
    }

    /// Take what happened since the last call.
    pub fn happened(&self, out: &mut Vec<Happening>) {
        out.append(&mut self.shown.lock().happened);
    }
}

/// A vehicle on an object's body.
pub struct Driven {
    /// The object with the body.
    pub object: Entity,
    pub vehicle: Vehicle,
    pub link: Arc<Link>,
    /// As of this frame.
    wish: Wish,
    /// What the last step was given.
    given: Wish,
    reach: f32,
    watch: Watch,
    hits: Vec<Option<ProbeHit>>,
    /// By wheel: whom it stands on.
    ground: Vec<Option<Entity>>,
    pushes: Vec<StepPush>,
    /// It was simulated in the last step.
    moving: bool,
}

impl Driven {
    pub fn new(object: Entity, vehicle: Vehicle) -> Self {
        let count = vehicle.spec().wheels.len();
        let state = vehicle.state();
        Self {
            object,
            link: Arc::new(Link::new(&vehicle)),
            wish: Wish::default(),
            given: Wish::default(),
            reach: reach(vehicle.spec()),
            watch: Watch::new(count, state.engine.mode, state.gear.gear),
            hits: Vec::with_capacity(count),
            ground: Vec::with_capacity(count),
            // Each wheel pushes the body and the ground, and the air pushes too.
            pushes: Vec::with_capacity(count * 2 + 1),
            moving: true,
            vehicle,
        }
    }

    fn step(&mut self, step: &Step, inner_rate: f32, scene: &dyn StepScene) {
        self.pushes.clear();
        self.moving = false;
        let Some(body) = scene.body(self.object) else {
            return;
        };
        // A resting vehicle whose brake is let go may roll away.
        let touched = self.wish != self.given;
        let rests = body.asleep && self.vehicle.output().resting;
        if body.motion != Motion::Dynamic || (rests && !touched) {
            return;
        }
        self.moving = true;
        self.given = self.wish;
        let motion = motion(&body);
        let controls = self.wish.controls(&self.vehicle, motion.forward_speed());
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
            inner_rate,
        };
        let output = self.vehicle.step(&step, &motion, &controls, &self.hits);
        let wake = touched || !output.resting;
        push(
            &body,
            self.object,
            output,
            wake,
            &self.ground,
            &mut self.pushes,
        );
        self.show(&body, step.seconds);
    }

    /// Leave the step's outcome for the game thread.
    fn show(&mut self, body: &BodyState, seconds: f32) {
        let output = self.vehicle.output();
        let mut shown = self.link.shown.lock();
        let shown = &mut *shown;
        for wheel in 0..shown.before.len() {
            shown.before[wheel] = shown.pose(wheel);
        }
        shown.steps += 1;
        shown.seconds = seconds;
        shown.state.copy_from(self.vehicle.state());
        shown.readout = output.readout;
        shown.wheels.copy_from_slice(&output.readouts);
        for ((contact, hit), wheel) in shown.contacts.iter_mut().zip(&self.hits).zip(&shown.wheels)
        {
            let touching = hit.filter(|_| wheel.on_ground);
            *contact = touching.map(|hit| body.center_of_mass + hit.point.as_dvec3());
        }
        let happened = &mut shown.happened;
        self.watch.step(output, seconds, |happening| {
            if happened.len() < MOST_HAPPENINGS {
                happened.push(happening);
            }
        });
    }
}

/// How far from the object's origin the wheels of `spec` look for ground,
/// metres.
fn reach(spec: &VehicleSpec) -> f32 {
    let reaches = spec.wheels.iter().map(|wheel| {
        let size = wheel.radius.hypot(wheel.width);
        wheel.mount.length() + wheel.suspension.droop + size
    });
    reaches.fold(0.0, f32::max)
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

/// A vehicle that comes or goes.
enum Change {
    Join(Box<Driven>),
    Leave(Arc<Link>),
}

/// Every vehicle of a session, for physics to call.
#[derive(Default)]
pub struct VehicleDriver {
    /// Left by the game thread, taken before a frame's steps.
    changes: Mutex<Vec<Change>>,
    /// The simulation's, by object: the order their pushes come out in.
    vehicles: Mutex<Vec<Driven>>,
    /// [`Settings::inner_rate`]'s bits; 0 before anyone set it.
    inner_rate: AtomicU32,
    parallel_from: AtomicUsize,
}

impl VehicleDriver {
    /// Drive `vehicle` from the next frame on.
    pub fn join(&self, vehicle: Driven) {
        self.changes.lock().push(Change::Join(Box::new(vehicle)));
    }

    /// Let go of the vehicle behind `link`.
    pub fn leave(&self, link: Arc<Link>) {
        self.changes.lock().push(Change::Leave(link));
    }

    pub fn set(&self, settings: &Settings) {
        let rate = settings.inner_rate.to_bits();
        self.inner_rate.store(rate, Ordering::Relaxed);
        let from = settings.parallel_from;
        self.parallel_from.store(from, Ordering::Relaxed);
    }
}

impl BodyDriver for VehicleDriver {
    fn name(&self) -> &'static str {
        "vehicles.drive"
    }

    fn members(&self, out: &mut Vec<Member>) {
        let mut vehicles = self.vehicles.lock();
        for change in self.changes.lock().drain(..) {
            match change {
                Change::Join(driven) => {
                    let after = driven.object.bits();
                    let at = vehicles.partition_point(|other| other.object.bits() <= after);
                    vehicles.insert(at, *driven);
                }
                Change::Leave(link) => vehicles.retain(|d| !Arc::ptr_eq(&d.link, &link)),
            }
        }
        for driven in vehicles.iter_mut() {
            driven.wish = *driven.link.wish.lock();
            out.push(Member {
                object: driven.object,
                reach: driven.reach,
            });
        }
    }

    fn step(&self, step: &Step, scene: &dyn StepScene, out: &mut Vec<StepPush>) {
        let mut vehicles = self.vehicles.lock();
        let inner_rate = match self.inner_rate.load(Ordering::Relaxed) {
            0 => Settings::default().inner_rate,
            bits => f32::from_bits(bits),
        };
        let moving = vehicles.iter().filter(|driven| driven.moving).count();
        if moving >= self.parallel_from.load(Ordering::Relaxed).max(2) {
            let share = vehicles
                .len()
                .div_ceil(rayon::current_num_threads().max(1) * 2)
                .max(2);
            vehicles.par_chunks_mut(share).for_each(|vehicles| {
                for driven in vehicles {
                    driven.step(step, inner_rate, scene);
                }
            });
        } else {
            for driven in vehicles.iter_mut() {
                driven.step(step, inner_rate, scene);
            }
        }
        for driven in vehicles.iter() {
            out.extend_from_slice(&driven.pushes);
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
        /// How far below a probe's start its deck is, metres.
        below: f32,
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
                point: ray.origin - DVec3::Y * f64::from(self.below),
                normal: Vec3::Y,
                distance: self.below,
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
            below: 0.75,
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
        let car = Driven::new(scene.car, vehicle);
        let link = car.link.clone();
        driver.join(car);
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
        drop(vehicles);
        assert_eq!(link.look(|shown| shown.steps), 1);

        driver.leave(link);
        members.clear();
        driver.members(&mut members);
        assert_eq!(members, []);
    }

    #[test]
    fn many_vehicles_push_the_same_on_any_number_of_threads() {
        // Near enough for the wheels to stand on it.
        let scene = Raft {
            below: 0.4,
            ..raft()
        };
        let pushes = |parallel_from| {
            let driver = VehicleDriver::default();
            driver.set(&Settings {
                parallel_from,
                ..Settings::default()
            });
            for index in 0..40 {
                let spec = std::sync::Arc::new(vehicles_sim::sample::hatchback());
                let car = Driven::new(scene.car, Vehicle::new(spec).unwrap());
                car.link.ask(Wish {
                    steer: index as f32 / 40.0,
                    throttle: 1.0,
                    engine_on: true,
                    automatic: true,
                    ..Wish::default()
                });
                driver.join(car);
            }
            driver.members(&mut Vec::new());
            let mut all = Vec::new();
            for index in 0..30 {
                let step = Step {
                    index,
                    seconds: 1.0 / 60.0,
                    gravity: Vec3::Y * -9.81,
                };
                driver.step(&step, &scene, &mut all);
            }
            all
        };
        let one_by_one = pushes(1000);
        assert!(!one_by_one.is_empty());
        assert!(one_by_one == pushes(1));
    }
}

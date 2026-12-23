//! A vehicle alone on a test track, without an engine or a scene: for this
//! crate's tests, and for what an editor says about a vehicle.
//!
//! [`Bench`] steps one; [`run`] drives one of the five [`Test`]s from start to
//! end, and [`compare`] does it before and after a change.

use std::f32::consts::{PI, TAU};
use std::sync::Arc;

use glam::{Mat3, Quat, Vec2, Vec3};

use crate::gearbox;
use crate::spec::{SpecError, SurfaceIndex, VehicleSpec};
use crate::state::{
    BodyMotion, Controls, EngineMode, Probe, ProbeHit, ProbeShape, Readout, Selector, Step,
    StepOutput, VehicleState, WheelReadout,
};
use crate::step::Vehicle;

/// The ground of a bench. The vehicle starts at the origin, looking along -Z:
/// a `distance` is from the origin that way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Track {
    /// Level up to `distance`, then rising by `slope` radians.
    Slope { distance: f32, slope: f32 },
    /// Level, and `height` metres higher from `distance` on.
    Kerb { distance: f32, height: f32 },
    /// Level but for a ramp from `distance` on, `length` metres long and
    /// `height` high, that ends in a drop back to the ground.
    Kicker {
        distance: f32,
        length: f32,
        height: f32,
    },
    /// Waves across the way, `height` metres from low to high and `length`
    /// metres from one to the next.
    Bumps { height: f32, length: f32 },
}

/// The most corners a stretch of ground is drawn with.
const CORNERS: usize = 33;

/// A stretch of ground as `[distance, height]` corners.
struct Profile {
    corners: [Vec2; CORNERS],
    count: usize,
}

impl Profile {
    fn push(&mut self, at: f32, height: f32) {
        if self.count < CORNERS {
            self.corners[self.count] = Vec2::new(at, height);
            self.count += 1;
        }
    }

    fn segments(&self) -> impl Iterator<Item = (Vec2, Vec2)> {
        self.corners[..self.count]
            .windows(2)
            .map(|pair| (pair[0], pair[1]))
    }

    fn height(&self, at: f32) -> f32 {
        let mut height = self.corners[0].y;
        for (a, b) in self.segments() {
            if at >= a.x && at <= b.x && b.x > a.x {
                height = a.y + (b.y - a.y) * (at - a.x) / (b.x - a.x);
            }
        }
        height
    }
}

impl Track {
    pub const LEVEL: Self = Self::Slope {
        distance: 0.0,
        slope: 0.0,
    };

    /// The height of the ground `at` metres along the way.
    fn height(self, at: f32) -> f32 {
        match self {
            Self::Slope { distance, slope } => (at - distance).max(0.0) * slope.tan(),
            Self::Kerb { distance, height } => {
                if at >= distance {
                    height
                } else {
                    0.0
                }
            }
            Self::Kicker {
                distance,
                length,
                height,
            } => {
                let up = (at - distance) / length;
                if (0.0..1.0).contains(&up) {
                    height * up
                } else {
                    0.0
                }
            }
            Self::Bumps { height, length } => 0.5 * height * (1.0 - (TAU * at / length).cos()),
        }
    }

    /// The corners from `low` to `high`.
    fn profile(self, low: f32, high: f32) -> Profile {
        let mut out = Profile {
            corners: [Vec2::ZERO; CORNERS],
            count: 0,
        };
        if let Self::Bumps { .. } = self {
            for i in 0..CORNERS {
                let at = low + (high - low) * i as f32 / (CORNERS - 1) as f32;
                out.push(at, self.height(at));
            }
            return out;
        }
        out.push(low, self.height(low));
        let within = |at: f32| at > low && at < high;
        match self {
            Self::Slope { distance, .. } => {
                if within(distance) {
                    out.push(distance, 0.0);
                }
            }
            Self::Kerb { distance, height } => {
                if within(distance) {
                    out.push(distance, 0.0);
                    out.push(distance, height);
                }
            }
            Self::Kicker {
                distance,
                length,
                height,
            } => {
                if within(distance) {
                    out.push(distance, 0.0);
                }
                if within(distance + length) {
                    out.push(distance + length, height);
                    out.push(distance + length, 0.0);
                }
            }
            Self::Bumps { .. } => {}
        }
        out.push(high, self.height(high));
        out
    }
}

/// Where the ground is met: how far along, where (distance, height) and the
/// way out of it.
type Met = (f32, Vec2, Vec2);

/// A segment's way out of the ground.
fn out_of(a: Vec2, b: Vec2) -> Vec2 {
    (b - a).perp().normalize_or(Vec2::Y)
}

/// A line from `from` along `way` (both distance, height).
fn cast(profile: &Profile, from: Vec2, way: Vec2, length: f32) -> Option<Met> {
    if from.y <= profile.height(from.x) {
        let ground = Vec2::new(from.x, profile.height(from.x));
        return Some((0.0, ground, -way.normalize_or(Vec2::NEG_Y)));
    }
    let mut first: Option<Met> = None;
    for (a, b) in profile.segments() {
        let along = b - a;
        let cross = way.perp_dot(along);
        if cross.abs() < 1.0e-9 {
            continue;
        }
        let far = (a - from).perp_dot(along) / cross;
        let on = (a - from).perp_dot(way) / cross;
        let hit = (0.0..=length).contains(&far) && (-1.0e-5..=1.0 + 1.0e-5).contains(&on);
        if hit && first.is_none_or(|(d, ..)| far < d) {
            first = Some((far, from + way * far, out_of(a, b)));
        }
    }
    first
}

/// A circle of `radius` moved from `from` along `way`.
fn sweep(profile: &Profile, from: Vec2, way: Vec2, length: f32, radius: f32) -> Option<Met> {
    let mut far = 0.0;
    for _ in 0..64 {
        let at = from + way * far;
        let mut near = (f32::INFINITY, Vec2::ZERO, Vec2::Y);
        for (a, b) in profile.segments() {
            let along = b - a;
            let on = ((at - a).dot(along) / along.length_squared().max(1.0e-12)).clamp(0.0, 1.0);
            let point = a + along * on;
            let distance = at.distance(point);
            if distance < near.0 {
                near = (distance, point, out_of(a, b));
            }
        }
        let (mut distance, point, face) = near;
        let inside = at.y < profile.height(at.x);
        let normal = if inside {
            distance = -distance;
            face
        } else {
            (at - point).try_normalize().unwrap_or(face)
        };
        let gap = distance - radius;
        if gap <= 1.0e-4 {
            return Some((far, point, normal));
        }
        far += gap;
        if far > length {
            break;
        }
    }
    None
}

/// The answer of `track` to one probe of a body whose centre of mass is at
/// `centre`.
fn ground(track: Track, probe: &Probe, centre: Vec3, surface: SurfaceIndex) -> Option<ProbeHit> {
    let start = centre + probe.start;
    // Everything of the tracks runs across the way: distance is -z.
    let way = Vec2::new(-probe.direction.z, probe.direction.y);
    let from = Vec2::new(-start.z, start.y);
    let to = from + way * probe.length;
    let around = match probe.shape {
        ProbeShape::Point => 0.01,
        ProbeShape::Cylinder { radius, .. } => radius * 1.5,
    };
    let profile = track.profile(from.x.min(to.x) - around, from.x.max(to.x) + around);
    let place = |x: f32, at: Vec2| Vec3::new(x, at.y, -at.x);
    let (distance, point, normal) = match probe.shape {
        ProbeShape::Point => {
            let (far, point, normal) = cast(&profile, from, way, probe.length)?;
            let x = start.x + probe.direction.x * far;
            (far, place(x, point), normal)
        }
        ProbeShape::Cylinder {
            radius,
            width,
            rotation,
        } => {
            // The two faces of the wheel: on a lean one touches first.
            let half = rotation * Vec3::Y * (0.5 * width);
            let face = |side: f32| {
                let start = start + half * side;
                let from = Vec2::new(-start.z, start.y);
                let met = sweep(&profile, from, way, probe.length, radius)?;
                let x = start.x + probe.direction.x * met.0;
                Some((met.0, place(x, met.1), met.2))
            };
            match (face(1.0), face(-1.0)) {
                (Some(a), Some(b)) if (a.0 - b.0).abs() < 1.0e-3 => {
                    (a.0.min(b.0), (a.1 + b.1) * 0.5, a.2)
                }
                (Some(a), Some(b)) => {
                    if a.0 < b.0 {
                        a
                    } else {
                        b
                    }
                }
                (a, b) => a.or(b)?,
            }
        }
    };
    Some(ProbeHit {
        distance,
        point: point - centre,
        normal: Vec3::new(0.0, normal.y, -normal.x),
        surface,
        ground_velocity: Vec3::ZERO,
        ground_inverse_mass: 0.0,
    })
}

/// One rigid body on a vehicle's wheels. The body itself touches nothing.
pub struct Bench {
    vehicle: Vehicle,
    pub track: Track,
    /// Under every wheel.
    pub surface: SurfaceIndex,
    /// The centre of mass, metres.
    pub position: Vec3,
    pub rotation: Quat,
    /// m/s.
    pub linear: Vec3,
    /// rad/s, world axes.
    pub angular: Vec3,
    /// How much time has passed, seconds.
    pub time: f64,
    /// Room for the answers to the probes.
    hits: Vec<Option<ProbeHit>>,
}

impl Bench {
    /// Standing on its springs on `track`, engine off.
    pub fn new(spec: Arc<VehicleSpec>, track: Track) -> Result<Self, SpecError> {
        spec.check()?;
        // Laid along the ground under its first and last wheel.
        let (mut front, mut back) = (f32::INFINITY, f32::NEG_INFINITY);
        for wheel in &spec.wheels {
            front = front.min(wheel.mount.z);
            back = back.max(wheel.mount.z);
        }
        let (near, far) = (track.height(-back), track.height(-front));
        let base = back - front;
        let rise = if base > 0.01 {
            (far - near) / base
        } else {
            0.0
        };
        let rotation = Quat::from_rotation_x(rise.atan());
        let lift = near + rise * back;
        let position = rotation * spec.body.center_of_mass + Vec3::Y * lift;
        let hits = Vec::with_capacity(spec.wheels.len());
        Ok(Self {
            vehicle: Vehicle::new(spec)?,
            track,
            surface: SurfaceIndex::DEFAULT,
            position,
            rotation,
            linear: Vec3::ZERO,
            angular: Vec3::ZERO,
            time: 0.0,
            hits,
        })
    }

    pub fn vehicle(&mut self) -> &mut Vehicle {
        &mut self.vehicle
    }

    pub fn body(&self) -> BodyMotion {
        let spec = self.vehicle.spec().body;
        let turn = Mat3::from_quat(self.rotation);
        BodyMotion {
            rotation: self.rotation,
            linear: self.linear,
            angular: self.angular,
            mass: spec.mass,
            inverse_inertia: turn * Mat3::from_diagonal(spec.inertia.recip()) * turn.transpose(),
        }
    }

    /// One step of everything: ground, vehicle, body.
    pub fn step(&mut self, controls: &Controls, step: &Step) -> &StepOutput {
        // Its fields are anyone's to set.
        self.position = finite(self.position);
        self.linear = finite(self.linear).clamp_length_max(1.0e4);
        self.angular = finite(self.angular).clamp_length_max(100.0);
        if !(self.rotation.is_finite() && self.rotation.length_squared() > 0.5) {
            self.rotation = Quat::IDENTITY;
        }
        let body = self.body();
        self.hits.clear();
        let (track, surface, position) = (self.track, self.surface, self.position);
        self.hits.extend(
            self.vehicle
                .probes(&body)
                .iter()
                .map(|probe| ground(track, probe, position, surface)),
        );
        let dt = step.seconds;
        if dt > 0.0 && dt.is_finite() {
            self.time += f64::from(dt);
            self.vehicle.step(step, &body, controls, &self.hits);
            self.integrate(step);
        }
        self.vehicle.output()
    }

    /// The body's part: impulses, gravity, then the motion.
    fn integrate(&mut self, step: &Step) {
        let dt = step.seconds;
        let body = self.body();
        let output = self.vehicle.output();
        let mut linear = output.air.linear;
        let mut turning = output.air.angular;
        for wheel in &output.wheels {
            linear += wheel.impulse;
            turning += wheel.point.cross(wheel.impulse);
        }
        self.linear += linear / body.mass + step.gravity * dt;
        self.angular += body.inverse_inertia * turning;

        // The gyroscopic term, implicit (one Newton step, body axes), so a
        // tumbling body gains no energy.
        let inertia = Mat3::from_diagonal(self.vehicle.spec().body.inertia);
        let spin = self.rotation.inverse() * self.angular;
        let momentum = inertia * spin;
        let skew = |v: Vec3| {
            Mat3::from_cols(
                Vec3::new(0.0, v.z, -v.y),
                Vec3::new(-v.z, 0.0, v.x),
                Vec3::new(v.y, -v.x, 0.0),
            )
        };
        let jacobian = inertia + (skew(spin) * inertia - skew(momentum)) * dt;
        let residual = spin.cross(momentum) * dt;
        if jacobian.determinant().abs() > 0.0 {
            let spin = spin - jacobian.inverse() * residual;
            self.angular = self.rotation * spin;
        }

        // Bounded whatever goes in.
        self.linear = finite(self.linear).clamp_length_max(1.0e4);
        self.angular = finite(self.angular).clamp_length_max(100.0);
        self.position = finite(self.position + self.linear * dt);
        self.rotation = (Quat::from_scaled_axis(self.angular * dt) * self.rotation).normalize();
    }

    /// Put it on its way at `speed` m/s, wheels rolling, engine running and
    /// in the gear for it.
    fn start(&mut self, speed: f32) {
        let spec = self.vehicle.spec().clone();
        let mut state = VehicleState::rolling(&spec, speed);
        if let Some(drive) = &spec.drive {
            state.engine.mode = EngineMode::Running;
            state.engine.speed = drive.engine.idle;
            if speed > 0.0 {
                let gearbox = &drive.gearbox;
                let radius = driven_radius(&spec);
                let easy = gearbox.eco_speed + 0.25 * (gearbox.power_speed - gearbox.eco_speed);
                let top = gearbox.forward.len().min(127) as i8;
                let gear = (1..top)
                    .find(|&gear| speed / radius * gearbox::ratio(gearbox, gear) <= easy)
                    .unwrap_or(top);
                let turning = speed / radius * gearbox::ratio(gearbox, gear);
                state.engine.speed = turning.clamp(drive.engine.idle, drive.engine.limit);
                state.gear.gear = gear;
                state.gear.engaged = 1.0;
                state.gear.held = gearbox.hold_time;
            }
        }
        self.vehicle.restore(&state);
        self.linear = self.rotation * Vec3::NEG_Z * speed;
    }
}

fn finite(v: Vec3) -> Vec3 {
    if v.is_finite() {
        v
    } else {
        Vec3::ZERO
    }
}

fn driven_radius(spec: &VehicleSpec) -> f32 {
    let driven = spec
        .wheels
        .iter()
        .find(|wheel| spec.axles[wheel.axle].drive_share > 0.0);
    driven.or(spec.wheels.first()).map_or(0.3, |w| w.radius)
}

/// What a vehicle is tried with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Test {
    /// Round a circle, faster and faster: which end lets go first.
    Corner,
    /// Over a kicker: whether it bottoms out.
    Jump,
    /// Full pedal from speed: how far it takes to stop.
    Brake,
    /// Full throttle from rest: how long to 100 km/h.
    Launch,
    /// Full throttle from rest on a steep climb.
    Hill,
}

impl Test {
    pub const ALL: [Self; 5] = [
        Self::Corner,
        Self::Jump,
        Self::Brake,
        Self::Launch,
        Self::Hill,
    ];

    /// How the test goes.
    pub fn course(self) -> Course {
        let (track, speed, driver, seconds) = match self {
            Self::Corner => {
                let circle = Driver::Circle {
                    radius: 25.0,
                    gain: 1.0,
                };
                (Track::LEVEL, 8.0, circle, 13.0)
            }
            Self::Jump => {
                let kicker = Track::Kicker {
                    distance: 10.0,
                    length: 5.0,
                    height: 0.3,
                };
                (kicker, KMH_60, Driver::Hold, 3.6)
            }
            Self::Brake => (Track::LEVEL, KMH_100, Driver::Stop { after: 0.3 }, 6.0),
            Self::Launch => (Track::LEVEL, 0.0, Driver::Go, 14.0),
            Self::Hill => {
                // A 35 % grade, from well behind the start.
                let climb = Track::Slope {
                    distance: -20.0,
                    slope: 0.35_f32.atan(),
                };
                (climb, 0.0, Driver::Go, 7.0)
            }
        };
        Course {
            track,
            speed,
            driver,
            seconds,
        }
    }
}

/// How long the handbrake is kept on to start on a climb, seconds.
const HILL_START: f32 = 0.8;

const KMH_60: f32 = 60.0 / 3.6;
const KMH_100: f32 = 100.0 / 3.6;

/// A test as numbers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Course {
    pub track: Track,
    /// The vehicle's speed at the start, m/s, its wheels rolling and in the
    /// gear for it.
    pub speed: f32,
    pub driver: Driver,
    /// When it ends at the latest.
    pub seconds: f32,
}

/// Who drives: the same every time, going only by what the vehicle does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Driver {
    /// Steers to stay on a circle to the right of `radius` metres, `gain` m/s
    /// faster every second.
    Circle { radius: f32, gain: f32 },
    /// Straight on, at the speed it started with.
    Hold,
    /// Straight on, with the full brake pedal `after` seconds.
    Stop { after: f32 },
    /// Straight on, at full throttle.
    Go,
}

impl Driver {
    fn controls(self, bench: &Bench, spec: &VehicleSpec, start: f32, time: f32) -> Controls {
        let forward = bench.rotation * Vec3::NEG_Z;
        let speed = bench.linear.dot(forward);
        // Clockwise from -Z seen from above, so right is positive.
        let heading = forward.x.atan2(-forward.z);
        let hold = |target: f32| ((target - speed) * 0.8 + 0.1).clamp(0.0, 1.0);
        // Back to the line it started on.
        let straight = -1.5 * heading - 0.1 * bench.position.x / (1.0 + 0.1 * speed.abs());
        let mut controls = Controls {
            selector: Selector::Drive,
            engine_on: true,
            ..Controls::default()
        };
        let angle = match self {
            Self::Circle { radius, gain } => {
                let out = Vec2::new(bench.position.x - radius, bench.position.z);
                let off = out.length() - radius;
                // The circle's way here: clockwise about (radius, 0).
                let tangent = (-out.y).atan2(-out.x);
                let mut error = (tangent - heading) % TAU;
                if error > PI {
                    error -= TAU;
                } else if error < -PI {
                    error += TAU;
                }
                let base = wheelbase(spec) / radius;
                let turning = bench.angular.dot(Vec3::NEG_Y);
                let want = speed / radius;
                controls.throttle = hold(start + gain * time);
                // A driver adds no more lock than the tires can use.
                let most = base.atan() + 2.0 * front_peak(spec);
                (base.atan() + 0.8 * error + 0.05 * off + 0.1 * (want - turning)).clamp(-most, most)
            }
            Self::Hold => {
                controls.throttle = hold(start);
                straight
            }
            Self::Stop { after } => {
                if time < after {
                    controls.throttle = hold(start);
                } else {
                    controls.brake = 1.0;
                }
                straight
            }
            Self::Go => {
                controls.throttle = 1.0;
                // A hill start: the handbrake until the clutch has taken up.
                if forward.y > 0.05 && time < HILL_START {
                    controls.handbrake = 1.0;
                }
                straight
            }
        };
        let most = spec.steering.max_angle.at(bench.linear.length());
        if most > 0.0 {
            controls.steer = (angle / most).clamp(-1.0, 1.0);
        }
        controls
    }
}

fn wheelbase(spec: &VehicleSpec) -> f32 {
    let front = spec
        .wheels
        .iter()
        .map(|w| w.mount.z)
        .fold(f32::INFINITY, f32::min);
    (spec.steering.pivot - front).abs().max(0.1)
}

fn front_peak(spec: &VehicleSpec) -> f32 {
    spec.wheels.first().map_or(0.14, |w| w.tire.peak_angle)
}

/// A run from start to end.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub outcome: Outcome,
    /// In order of time, evenly apart.
    pub samples: Vec<Sample>,
    /// Every wheel of every sample ([`Run::wheel`]).
    pub wheels: Vec<WheelReadout>,
}

impl Run {
    /// Wheel `wheel` at sample `sample`.
    pub fn wheel(&self, sample: usize, wheel: usize) -> Option<&WheelReadout> {
        let count = self.wheels.len().checked_div(self.samples.len())?;
        let place = sample.checked_mul(count)?.checked_add(wheel)?;
        (wheel < count).then(|| self.wheels.get(place)).flatten()
    }
}

/// A moment of a run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    /// Seconds since the start.
    pub time: f32,
    /// Of the centre of mass, metres.
    pub position: Vec3,
    pub rotation: Quat,
    pub readout: Readout,
}

/// What a run showed. Lists are by axle.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Corner {
        /// The most it held while still on the circle, in g.
        grip: f32,
        /// How far it leaned then, radians.
        lean: f32,
        /// How much of their grip the front tires used then, over the rear
        /// ones: above 1 the front lets go first and it runs wide, below 1
        /// the rear does and it spins.
        balance: f32,
        /// It turned round.
        spun: bool,
        rolled_over: bool,
        /// The longest a wheel was off the ground, seconds.
        lifted: f32,
    },
    Jump {
        /// All wheels off the ground, seconds.
        air_time: f32,
        /// The furthest a wheel went past its bump stop, metres; 0: it had
        /// room left.
        bottomed: Vec<f32>,
    },
    Brake {
        /// From pressing the pedal; `None`: it did not stop.
        distance: Option<f32>,
        /// The share of the time a wheel stood still while the vehicle moved.
        locked: Vec<f32>,
        /// ABS let go of a brake.
        abs_worked: bool,
    },
    Launch {
        /// To 100 km/h; `None`: it never got there.
        seconds: Option<f32>,
        /// At the end, m/s.
        speed: f32,
    },
    Hill {
        /// How far up it got, metres along the climb; negative: it rolled
        /// back.
        climbed: f32,
        /// The engine stalled.
        stalled: bool,
    },
}

/// The settling time at the start of a run is not part of it.
const SETTLE: f32 = 1.0;

/// Drives `spec` through `test` on `surface`. The same spec gives the same
/// run. Takes a small part of the time it covers, but not none: for a worker
/// thread.
pub fn run(spec: Arc<VehicleSpec>, test: Test, surface: SurfaceIndex) -> Result<Run, SpecError> {
    let course = test.course();
    let mut bench = Bench::new(spec.clone(), course.track)?;
    bench.surface = surface;
    let step = Step::default();
    let dt = step.seconds;

    // Settle on the springs, holding the brakes, then set off.
    let held = Controls {
        brake: 1.0,
        engine_on: false,
        ..Controls::default()
    };
    for _ in 0..(SETTLE / dt) as usize {
        bench.step(&held, &step);
    }
    bench.linear = Vec3::ZERO;
    bench.angular = Vec3::ZERO;
    bench.time = 0.0;
    bench.start(course.speed);

    let steps = (course.seconds / dt).round() as usize;
    let wheels = spec.wheels.len();
    let axles = spec.axles.len();
    let mut result = Run {
        outcome: Outcome::Launch {
            seconds: None,
            speed: 0.0,
        },
        samples: Vec::with_capacity(steps),
        wheels: Vec::with_capacity(steps * wheels),
    };

    let origin = bench.position;
    let mut grip = 0.0f32;
    let mut smooth = 0.0f32;
    let mut lean = 0.0f32;
    let mut balance = 1.0f32;
    let (mut spun, mut rolled, mut stalled, mut abs_worked) = (false, false, false, false);
    let (mut lifted, mut lifting) = (0.0f32, vec![0.0f32; wheels]);
    let mut air_time = 0.0;
    let mut bottomed = vec![0.0f32; axles];
    let mut pedal_at: Option<Vec3> = None;
    let mut distance = None;
    let mut braking = 0.0;
    let mut locked = vec![0.0f32; axles];
    let mut reached = None;
    let mut before = bench.linear.length();

    for i in 0..steps {
        let time = i as f32 * dt;
        let controls = course.driver.controls(&bench, &spec, course.speed, time);
        let output = bench.step(&controls, &step);
        let readout = output.readout;
        result.wheels.extend_from_slice(&output.readouts);
        result.samples.push(Sample {
            time: time + dt,
            position: bench.position,
            rotation: bench.rotation,
            readout,
        });
        let now = &result.wheels[result.wheels.len() - wheels..];
        let up = bench.rotation * Vec3::Y;
        let speed = bench.linear.length();
        let forward = bench.rotation * Vec3::NEG_Z;

        rolled |= up.y < 0.25;
        stalled |= readout.engine == EngineMode::Stalled;
        if speed > 3.0 && bench.linear.normalize_or_zero().dot(forward) < 0.0 {
            spun = true;
        }
        for (w, wheel) in now.iter().enumerate() {
            lifting[w] = if wheel.on_ground {
                0.0
            } else {
                lifting[w] + dt
            };
            lifted = lifted.max(lifting[w]);
            let spring = &spec.wheels[w].suspension;
            let past = wheel.compression - (spring.bump + spring.droop);
            let axle = spec.wheels[w].axle;
            bottomed[axle] = bottomed[axle].max(past);
        }
        if readout.grounded_wheels == 0 {
            air_time += dt;
        }

        if let Driver::Circle { radius, .. } = course.driver {
            let out = Vec2::new(bench.position.x - radius, bench.position.z);
            // Held over a quarter of a second, so a jolt is not grip.
            smooth += (readout.acceleration.y - smooth) * (dt / 0.25);
            if (out.length() - radius).abs() < 2.0 && !spun && !rolled && smooth > grip {
                grip = smooth;
                let right = bench.rotation * Vec3::X;
                lean = right.y.clamp(-1.0, 1.0).asin().abs();
                let used = |front: bool| {
                    let ends = now
                        .iter()
                        .zip(&spec.wheels)
                        .filter(|(_, w)| (w.mount.z < spec.body.center_of_mass.z) == front);
                    let (sum, count) =
                        ends.fold((0.0, 0.0), |(s, c), (r, _)| (s + r.grip_used, c + 1.0));
                    sum / f32::max(count, 1.0)
                };
                let rear = used(false);
                balance = if rear > 1.0e-3 {
                    used(true) / rear
                } else {
                    1.0
                };
            }
        }

        if let Driver::Stop { after } = course.driver {
            if time >= after && distance.is_none() {
                let from = *pedal_at.get_or_insert(bench.position);
                braking += dt;
                if speed > 1.5 {
                    for (w, wheel) in now.iter().enumerate() {
                        let spec_wheel = &spec.wheels[w];
                        if (wheel.speed * spec_wheel.radius).abs() < 0.5 {
                            let of_axle = spec.wheels_of(spec_wheel.axle).count() as f32;
                            locked[spec_wheel.axle] += dt / of_axle;
                        }
                    }
                }
                abs_worked |= bench
                    .vehicle
                    .state()
                    .wheels
                    .iter()
                    .any(|wheel| wheel.released > 0.01);
                if speed < 0.2 {
                    let way = bench.position - from;
                    distance = Some(Vec2::new(way.x, way.z).length());
                }
            }
        }

        let ahead = readout.forward_speed;
        if reached.is_none() && ahead >= KMH_100 && course.speed < KMH_100 {
            // Between this sample and the last.
            let part = if ahead > before {
                (KMH_100 - before) / (ahead - before)
            } else {
                1.0
            };
            reached = Some(time + part.clamp(0.0, 1.0) * dt);
        }
        before = ahead;

        if rolled || (test == Test::Brake && distance.is_some()) {
            break;
        }
    }

    let end = result.samples.last().map_or(origin, |s| s.position);
    result.outcome = match test {
        Test::Corner => Outcome::Corner {
            grip,
            lean,
            balance,
            spun,
            rolled_over: rolled,
            lifted,
        },
        Test::Jump => Outcome::Jump { air_time, bottomed },
        Test::Brake => {
            for share in &mut locked {
                *share = (*share / f32::max(braking, dt)).min(1.0);
            }
            Outcome::Brake {
                distance,
                locked,
                abs_worked,
            }
        }
        Test::Launch => Outcome::Launch {
            seconds: reached,
            speed: result
                .samples
                .last()
                .map_or(0.0, |s| s.readout.forward_speed),
        },
        Test::Hill => {
            let up = match course.track {
                Track::Slope { slope, .. } => Vec3::new(0.0, slope.sin(), -slope.cos()),
                _ => Vec3::NEG_Z,
            };
            Outcome::Hill {
                climbed: (end - origin).dot(up),
                stalled,
            }
        }
    };
    Ok(result)
}

/// The same test before and after a change.
#[derive(Clone, Debug, PartialEq)]
pub struct Comparison {
    pub before: Run,
    pub after: Run,
}

/// [`run`] for both. An editor that still has the earlier run keeps it and
/// runs only the new one.
pub fn compare(
    before: Arc<VehicleSpec>,
    after: Arc<VehicleSpec>,
    test: Test,
    surface: SurfaceIndex,
) -> Result<Comparison, SpecError> {
    Ok(Comparison {
        before: run(before, test, surface)?,
        after: run(after, test, surface)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample;

    #[test]
    fn a_runs_wheels_are_found_by_sample() {
        let spec = Arc::new(sample::hatchback());
        for test in Test::ALL {
            let run = run(spec.clone(), test, SurfaceIndex::DEFAULT).unwrap();
            assert_eq!(run.wheel(run.samples.len(), 0), None);
        }
        let sample = Sample {
            time: 0.0,
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            readout: Readout::default(),
        };
        let wheel = |load| WheelReadout {
            load,
            ..WheelReadout::default()
        };
        let mut run = run(spec, Test::Hill, SurfaceIndex::DEFAULT).unwrap();
        run.samples = vec![sample; 2];
        run.wheels = [0.0, 1.0, 2.0, 3.0].map(wheel).to_vec();
        assert_eq!(run.wheel(1, 0).unwrap().load, 2.0);
        assert_eq!(run.wheel(0, 2), None);
        assert_eq!(run.wheel(2, 0), None);
    }
}

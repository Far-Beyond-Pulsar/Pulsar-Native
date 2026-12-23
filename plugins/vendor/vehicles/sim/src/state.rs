//! What goes into a step, what it leaves for the next, and what comes out.

use std::f32::consts::TAU;

use glam::{Mat3, Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::spec::{SurfaceIndex, VehicleSpec};

// ── In ──────────────────────────────────────────────────────────────────────

/// One fixed step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    /// The time it covers. 0 or less changes nothing.
    pub seconds: f32,
    /// Metres per second squared.
    pub gravity: Vec3,
    /// Tires and driveline are solved in smaller steps, at least this many a
    /// second: a wheel is too light for the body's. Below about 200 Hz a
    /// wheel's speed starts to swing.
    pub inner_rate: f32,
}

impl Default for Step {
    fn default() -> Self {
        Self {
            seconds: 1.0 / 60.0,
            gravity: Vec3::new(0.0, -9.81, 0.0),
            inner_rate: 480.0,
        }
    }
}

impl Step {
    /// How many smaller steps, and how long each is, seconds.
    pub fn inner(&self) -> (u32, f32) {
        // A hair less, so 1/60 s at 480 Hz is 8 and not 9.
        let count = (self.seconds * self.inner_rate - 1.0e-3)
            .ceil()
            .clamp(1.0, 64.0);
        (count as u32, self.seconds / count)
    }
}

/// The body at the start of a step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyMotion {
    /// From body axes to the world's.
    pub rotation: Quat,
    /// Velocity of the centre of mass, m/s.
    pub linear: Vec3,
    /// Radians per second about each world axis.
    pub angular: Vec3,
    /// Kilograms.
    pub mass: f32,
    /// How easily it turns about each world axis, 1 / (kg m²).
    pub inverse_inertia: Mat3,
}

impl BodyMotion {
    /// How fast the body moves at `place` (from the centre of mass, world
    /// axes), m/s.
    pub fn velocity_at(&self, place: Vec3) -> Vec3 {
        self.linear + self.angular.cross(place)
    }

    /// How easily a push at `place` along `direction` (one long) moves that
    /// place that way, 1/kg: more than `1 / mass`, since the body also turns.
    pub fn inverse_mass_at(&self, place: Vec3, direction: Vec3) -> f32 {
        let arm = place.cross(direction);
        1.0 / self.mass + arm.dot(self.inverse_inertia * arm)
    }

    /// Speed along the vehicle's own forward, m/s; negative backwards.
    pub fn forward_speed(&self) -> f32 {
        self.linear.dot(self.rotation * Vec3::NEG_Z)
    }

    fn is_finite(&self) -> bool {
        self.rotation.is_finite()
            && self.linear.is_finite()
            && self.angular.is_finite()
            && self.inverse_inertia.is_finite()
            && self.mass.is_finite()
            && self.mass > 0.0
    }
}

/// What the driver does. The same controls may hold for many steps: nothing
/// here is an event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Controls {
    /// 0 to 1.
    pub throttle: f32,
    /// 0 to 1.
    pub brake: f32,
    /// -1 (left) to 1 (right).
    pub steer: f32,
    /// 0 to 1.
    pub handbrake: f32,
    /// The clutch pedal: 0 released, 1 pressed (nothing is passed on).
    pub clutch: f32,
    pub selector: Selector,
    /// The key. Turning it on starts the engine; one that stalled starts
    /// again once it was turned off and on.
    pub engine_on: bool,
}

/// What the gear lever asks for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Selector {
    #[default]
    Neutral,
    /// Forwards; the gearbox picks the gear.
    Drive,
    /// Backwards; the gearbox picks the gear. It waits until the vehicle
    /// has all but stopped.
    Reverse,
    /// This gear ([`GearState::gear`]'s numbers). "One up" is one more than
    /// the gear shown, asked for once by whoever hears the button.
    Gear(i8),
}

impl Controls {
    /// Every number a number and inside its range.
    pub fn tidy(self) -> Self {
        let clean = |value: f32, low: f32| {
            if value.is_finite() {
                value.clamp(low, 1.0)
            } else {
                0.0
            }
        };
        Self {
            throttle: clean(self.throttle, 0.0),
            brake: clean(self.brake, 0.0),
            steer: clean(self.steer, -1.0),
            handbrake: clean(self.handbrake, 0.0),
            clutch: clean(self.clutch, 0.0),
            ..self
        }
    }
}

/// Where to look for the ground of one wheel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Probe {
    /// Where it starts, from the centre of mass in world axes: the wheel's
    /// centre pushed up all the way.
    pub start: Vec3,
    /// Down the strut, one long, world axes.
    pub direction: Vec3,
    /// How far to look, metres.
    pub length: f32,
    pub shape: ProbeShape,
}

/// What to move along a [`Probe`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ProbeShape {
    Point,
    /// The wheel. `rotation` turns a cylinder that stands along +Y to lie
    /// along the wheel's axle.
    Cylinder {
        radius: f32,
        width: f32,
        rotation: Quat,
    },
}

/// What a probe met first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProbeHit {
    /// How far along the probe, metres; 0 when it started inside.
    pub distance: f32,
    /// Where it touches, from the centre of mass in world axes.
    pub point: Vec3,
    /// Out of the ground, one long. Against the probe when it started inside.
    pub normal: Vec3,
    pub surface: SurfaceIndex,
    /// How fast the ground moves at the point, m/s.
    pub ground_velocity: Vec3,
    /// How easily a push along the normal moves the ground there, 1/kg; 0 for
    /// ground that nothing moves.
    pub ground_inverse_mass: f32,
}

impl ProbeHit {
    fn is_finite(&self) -> bool {
        self.distance.is_finite()
            && self.point.is_finite()
            && self.normal.is_finite()
            && self.ground_velocity.is_finite()
            && self.ground_inverse_mass.is_finite()
    }
}

/// Whether a step can start from these: a body that is torn apart, or ground
/// that is nowhere, must not reach the state.
pub(crate) fn usable(body: &BodyMotion, step: &Step) -> bool {
    body.is_finite() && step.gravity.is_finite() && step.seconds.is_finite() && step.seconds > 0.0
}

/// `hit`, unless it is not made of numbers.
pub(crate) fn solid(hit: Option<ProbeHit>) -> Option<ProbeHit> {
    hit.filter(ProbeHit::is_finite)
}

// ── Kept ────────────────────────────────────────────────────────────────────

/// Everything a step leaves for the next. The body's own motion is whoever
/// simulates the body's to keep.
///
/// Plain numbers: written down and read back in any `serde` format that keeps
/// `f32`s whole, the vehicle goes on bit for bit. For a saved game, a
/// rewind or a network snapshot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VehicleState {
    /// The steering angle now, before each axle's share, radians; positive
    /// to the right.
    pub steer: f32,
    pub engine: EngineState,
    pub gear: GearState,
    /// As [`VehicleSpec::wheels`].
    pub wheels: Vec<WheelState>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EngineState {
    pub mode: EngineMode,
    /// Of the crankshaft, rad/s, never negative.
    pub speed: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EngineMode {
    #[default]
    Off,
    Running,
    /// It was turned too slowly. [`Controls::engine_on`] has to go off before
    /// it starts again.
    Stalled,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GearState {
    /// 0 neutral, 1 the first forward gear, -1 the first reverse one. During
    /// a shift, the gear it goes to.
    pub gear: i8,
    /// Seconds until the shift is done; 0: it is.
    pub shifting: f32,
    /// Seconds since the last shift ended.
    pub held: f32,
    /// How far the clutch is closed, 0 to 1.
    pub engaged: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WheelState {
    /// How fast it spins, rad/s; positive rolls forwards.
    pub speed: f32,
    /// How far it has turned, radians, 0 to 2π.
    pub angle: f32,
    /// How far its spring is compressed, metres from full droop.
    pub compression: f32,
    /// How far the tire's tread is dragged from its place, forwards and to
    /// the right, metres. This is what lets a parked tire hold.
    pub stretch: Vec2,
    /// How far ABS has let go of the brake: 0 not at all, 1 fully.
    pub released: f32,
}

impl VehicleState {
    /// A vehicle standing on its springs, its engine off.
    pub fn at_rest(spec: &VehicleSpec) -> Self {
        let wheels = spec.wheels.iter().map(|wheel| WheelState {
            compression: wheel.suspension.droop,
            ..WheelState::default()
        });
        Self {
            steer: 0.0,
            engine: EngineState::default(),
            gear: GearState::default(),
            wheels: wheels.collect(),
        }
    }

    /// Already moving: the wheels roll at `speed` m/s, for a vehicle that is
    /// put into the world on its way.
    pub fn rolling(spec: &VehicleSpec, speed: f32) -> Self {
        let mut state = Self::at_rest(spec);
        for (wheel, spec) in state.wheels.iter_mut().zip(&spec.wheels) {
            wheel.speed = speed / spec.radius;
        }
        state
    }

    /// Become `other` without allocating, for a rewind.
    pub fn copy_from(&mut self, other: &Self) {
        self.wheels.clear();
        self.wheels.extend_from_slice(&other.wheels);
        (self.steer, self.engine, self.gear) = (other.steer, other.engine, other.gear);
    }

    /// Whether it can be `spec`'s: as many wheels, a gear it has, nothing but
    /// numbers. A saved game or a message may hold anything.
    pub fn fits(&self, spec: &VehicleSpec) -> bool {
        let gearbox = spec.drive.as_ref().map(|drive| &drive.gearbox);
        let gears = gearbox.map_or((0, 0), |g| (g.reverse.len(), g.forward.len()));
        let gear = i32::from(self.gear.gear);
        let own = [
            self.steer,
            self.engine.speed,
            self.gear.shifting,
            self.gear.held,
            self.gear.engaged,
        ];
        self.wheels.len() == spec.wheels.len()
            && (-(gears.0 as i32)..=gears.1 as i32).contains(&gear)
            && own.iter().all(|v| v.is_finite())
            && self.wheels.iter().all(WheelState::is_finite)
    }
}

impl WheelState {
    pub(crate) fn turn(&mut self, seconds: f32) {
        self.angle = (self.angle + self.speed * seconds).rem_euclid(TAU);
    }

    fn is_finite(&self) -> bool {
        let own = [self.speed, self.angle, self.compression, self.released];
        own.iter().all(|v| v.is_finite()) && self.stretch.is_finite()
    }
}

// ── Out ─────────────────────────────────────────────────────────────────────

/// What a step asks of the body and shows to everyone else.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StepOutput {
    /// By wheel: what the ground pushes the body with. The ground gets the
    /// opposite at the same place. Zero for a wheel in the air.
    pub wheels: Vec<WheelImpulse>,
    /// What the air does to the body.
    pub air: BodyImpulse,
    /// Nobody drives and nothing moves: the body may come to rest, and need
    /// not be stepped again until something wakes it.
    pub resting: bool,
    pub readout: Readout,
    /// By wheel.
    pub readouts: Vec<WheelReadout>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WheelImpulse {
    /// Newton-seconds, world axes.
    pub impulse: Vec3,
    /// Where it acts, from the centre of mass in world axes.
    pub point: Vec3,
}

/// A push on the centre of mass and a twist, world axes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BodyImpulse {
    /// Newton-seconds.
    pub linear: Vec3,
    /// Newton-metre-seconds.
    pub angular: Vec3,
}

impl BodyImpulse {
    /// Adds an impulse at `place`, from the centre of mass.
    pub fn add_at(&mut self, impulse: Vec3, place: Vec3) {
        self.linear += impulse;
        self.angular += place.cross(impulse);
    }
}

/// How the vehicle does: for a dashboard, scripts, sounds and editors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Readout {
    /// m/s, whichever way it moves.
    pub speed: f32,
    /// m/s along its own forward.
    pub forward_speed: f32,
    pub engine: EngineMode,
    /// Of the crankshaft, rad/s.
    pub engine_speed: f32,
    /// What the engine puts out, N m; negative while it brakes.
    pub engine_torque: f32,
    /// What it could put out at this speed, N m.
    pub engine_full_torque: f32,
    /// How far the throttle is open after idle control, the limiter and
    /// traction control, 0 to 1. What the engine sounds like, not the pedal.
    pub throttle: f32,
    /// [`GearState::gear`].
    pub gear: i8,
    pub shifting: bool,
    /// Wheels that touch the ground.
    pub grounded_wheels: u32,
    /// What the wheels and the air do to the body, in g: forwards and to the
    /// right.
    pub acceleration: Vec2,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WheelReadout {
    pub on_ground: bool,
    pub surface: SurfaceIndex,
    /// What presses it on the ground, N.
    pub load: f32,
    /// Spring compression, metres from full droop.
    pub compression: f32,
    /// How fast the spring is being compressed, m/s: how hard it landed, in
    /// the step it touches down.
    pub compression_speed: f32,
    /// Tread speed over ground speed, less one.
    pub slip: f32,
    /// Between where it points and where it goes, radians.
    pub slip_angle: f32,
    /// How much of its peak it uses: past 1 it slides.
    pub grip_used: f32,
    /// How fast the tread is dragged over the ground, m/s: what a skid is
    /// heard and seen by.
    pub skid_speed: f32,
    /// Forwards and to the right, N.
    pub force: Vec2,
    /// The steering angle of this wheel, radians, positive to the right.
    pub steer: f32,
    /// How fast it spins, rad/s.
    pub speed: f32,
    /// How far it has turned, radians.
    pub angle: f32,
    /// From the driveline, N m.
    pub drive_torque: f32,
    /// What the brakes could hold after ABS, N m.
    pub brake_torque: f32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample;

    #[test]
    fn the_inner_rate_is_at_least_what_was_asked() {
        let inner = |hz: f32| {
            let step = Step {
                seconds: 1.0 / hz,
                ..Step::default()
            };
            step.inner().0
        };
        assert_eq!([30.0, 60.0, 120.0, 500.0].map(inner), [16, 8, 4, 1]);
        assert_eq!(inner(100.0), 5);
    }

    #[test]
    fn a_place_off_centre_moves_more_easily() {
        let body = BodyMotion {
            rotation: Quat::IDENTITY,
            linear: Vec3::ZERO,
            angular: Vec3::ZERO,
            mass: 2.0,
            inverse_inertia: Mat3::from_diagonal(Vec3::splat(0.25)),
        };
        assert_eq!(body.inverse_mass_at(Vec3::Y * 3.0, Vec3::Y), 0.5);
        assert_eq!(body.inverse_mass_at(Vec3::X * 2.0, Vec3::Y), 1.5);
    }

    #[test]
    fn a_state_survives_being_written_down_and_must_fit() {
        let spec = sample::hatchback();
        let mut state = VehicleState::rolling(&spec, 10.0);
        state.wheels[1].stretch = Vec2::new(0.1, 1.0 / 3.0);
        let text = serde_json::to_string(&state).unwrap();
        let read: VehicleState = serde_json::from_str(&text).unwrap();
        assert_eq!(read, state);
        assert!(read.fits(&spec));

        let mut copy = VehicleState::at_rest(&spec);
        copy.copy_from(&state);
        assert_eq!(copy, state);

        state.gear.gear = 6;
        assert!(!state.fits(&spec));
        state.gear.gear = 0;
        state.engine.speed = f32::NAN;
        assert!(!state.fits(&spec));
        copy.wheels.pop();
        assert!(!copy.fits(&spec));
    }

    #[test]
    fn controls_are_brought_into_range() {
        let tidy = Controls {
            throttle: 3.0,
            steer: -7.0,
            brake: f32::NAN,
            ..Controls::default()
        }
        .tidy();
        assert_eq!((tidy.throttle, tidy.steer, tidy.brake), (1.0, -1.0, 0.0));
    }
}

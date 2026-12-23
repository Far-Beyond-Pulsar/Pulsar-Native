//! What a vehicle is: everything the simulation needs of it that no step
//! changes. The asset crate makes a [`VehicleSpec`] from files; nothing here
//! knows a file.

use glam::Vec3;
use serde::{Deserialize, Serialize};

/// Straight lines between points, level beyond the first and the last.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Curve(
    /// `[at, value]`, in rising order of `at`. None: 0 everywhere.
    pub Vec<[f32; 2]>,
);

impl Curve {
    /// The same `value` everywhere.
    pub fn level(value: f32) -> Self {
        Self(vec![[0.0, value]])
    }

    pub fn at(&self, at: f32) -> f32 {
        let after = self.0.partition_point(|point| point[0] <= at);
        match (
            after.checked_sub(1).map(|i| self.0[i]),
            self.0.get(after).copied(),
        ) {
            (Some([x0, y0]), Some([x1, y1])) => y0 + (y1 - y0) * (at - x0) / (x1 - x0),
            (Some([_, y]), None) | (None, Some([_, y])) => y,
            (None, None) => 0.0,
        }
    }

    /// The largest value of any point; 0 without points.
    pub fn peak(&self) -> f32 {
        let largest = self.0.iter().map(|point| point[1]).reduce(f32::max);
        largest.unwrap_or(0.0)
    }

    fn is_ordered(&self) -> bool {
        self.0.iter().flatten().all(|v| v.is_finite())
            && self.0.windows(2).all(|pair| pair[0][0] < pair[1][0])
    }
}

/// A whole vehicle.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VehicleSpec {
    pub body: BodySpec,
    /// Front to back.
    pub axles: Vec<AxleSpec>,
    /// Every wheel, by axle and then left to right. A wheel's index here is
    /// its index everywhere: probes, state, output.
    pub wheels: Vec<WheelSpec>,
    /// What turns the driven wheels; `None` for a trailer.
    pub drive: Option<DriveSpec>,
    pub steering: SteeringSpec,
    pub assists: AssistSpec,
    pub aero: AeroSpec,
    pub surfaces: SurfaceNames,
}

/// The body the wheels carry, wheels included.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BodySpec {
    /// Kilograms.
    pub mass: f32,
    /// In body axes, from the object's origin. Lower and further back leans
    /// and dives less.
    pub center_of_mass: Vec3,
    /// How hard it is to turn about each body axis through the centre of
    /// mass, kg m². A step reads the simulated body's instead
    /// ([`crate::BodyMotion::inverse_inertia`]); this is what the body is
    /// given at the start, and what the bench uses.
    pub inertia: Vec3,
}

/// Wheels on one line across the vehicle, and what they share.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AxleSpec {
    /// How much of the steering angle its wheels take: 1 steers fully, 0 not
    /// at all, negative the other way (a steered rear axle).
    pub steer: f32,
    /// Torque each of its wheels' brakes holds at full pedal, N m.
    pub brake_torque: f32,
    /// The same at full handbrake, N m.
    pub handbrake_torque: f32,
    /// Its share of the gearbox's torque, 0 to 1; all axles' add up to 1, or
    /// to 0 without a [`DriveSpec`].
    pub drive_share: f32,
    /// What couples its wheels to each other when it is driven.
    pub differential: Differential,
    /// How strongly a wheel pushed up further than the one across lifts it
    /// too, newtons per metre of difference. Leans less in turns, and passes
    /// a bump from one side to the other.
    pub anti_roll: f32,
}

/// One wheel with its tire and its spring.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WheelSpec {
    /// Its axle's index in [`VehicleSpec::axles`].
    pub axle: usize,
    /// The wheel's centre while the vehicle stands at rest, in body axes from
    /// the object's origin.
    pub mount: Vec3,
    /// Of the tire's outside, unloaded.
    pub radius: f32,
    pub width: f32,
    /// How hard it is to spin up, about its axle, kg m²: wheel, tire and
    /// brake disc.
    pub inertia: f32,
    pub contact: ContactKind,
    pub suspension: SuspensionSpec,
    pub tire: TireSpec,
}

/// How the ground under a wheel is found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContactKind {
    /// A cylinder as large as the wheel, moved along the strut: rolls over
    /// kerbs and small gaps.
    #[default]
    Cylinder,
    /// One line through the wheel's centre. Several times cheaper; drops into
    /// gaps and jumps up kerbs.
    Ray,
}

/// A wheel's spring, damper and the way it moves.
///
/// Compression is measured from full droop, where the wheel hangs lowest: 0
/// there, [`droop`](Self::droop) at rest, `droop + bump` at the bump stop.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SuspensionSpec {
    /// The way the wheel moves up, in body axes, one long. `+Y` for most.
    pub up: Vec3,
    /// How far the wheel rises above its place at rest.
    pub bump: f32,
    /// How far it falls below its place at rest.
    pub droop: f32,
    /// Spring force per metre of compression, N/m.
    pub stiffness: f32,
    /// Spring force at full droop, N. With `stiffness * droop` it carries the
    /// load at rest. Negative: the spring is loose before the wheel hangs
    /// lowest.
    pub preload: f32,
    /// Damper force per m/s while the wheel moves up, N s/m.
    pub bump_damping: f32,
    /// The same while it moves down.
    pub rebound_damping: f32,
    /// Extra force past the bump stop, newtons per square metre past it.
    pub bump_stop: f32,
    /// The part of the body's mass this wheel carries at rest, kg.
    pub sprung_mass: f32,
}

/// What a tire holds, and how it lets go.
///
/// Slip is how much faster or slower the tread moves than the ground, as a
/// share of the speed over it; slip angle is the angle between where the
/// wheel points and where it goes. Grip rises with both to a peak, then falls
/// to what a sliding tire holds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TireSpec {
    /// Peak force over load, forward and sideways, at
    /// [`reference_load`](Self::reference_load) on a surface of grip 1.
    pub grip: [f32; 2],
    /// The slip at which the forward force peaks: 0.1 is 10 %.
    pub peak_slip: f32,
    /// The slip angle at which the sideways force peaks, radians.
    pub peak_angle: f32,
    /// The share of the peak force a sliding tire keeps, 0 to 0.98.
    pub slide: f32,
    /// How much grip is lost with load: at twice the reference load, this
    /// share of it.
    pub load_sensitivity: f32,
    /// The load the grip is given at, N.
    pub reference_load: f32,
    /// How far the tire rolls until a change of slip shows as force, metres.
    pub relaxation: f32,
    /// Force that slows a rolling tire, over its load.
    pub rolling_resistance: f32,
    /// By [`SurfaceIndex`]: as many as [`VehicleSpec::surfaces`] has names.
    pub surfaces: Vec<SurfaceGrip>,
}

/// What a tire makes of a surface.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SurfaceGrip {
    /// Multiplies [`TireSpec::grip`].
    pub grip: f32,
    /// Multiplies [`TireSpec::rolling_resistance`].
    pub rolling: f32,
    /// Force against the wheel's way over the ground, newtons per m/s: what
    /// deep snow, mud or sand takes to push aside.
    pub drag: f32,
}

impl Default for SurfaceGrip {
    fn default() -> Self {
        Self {
            grip: 1.0,
            rolling: 1.0,
            drag: 0.0,
        }
    }
}

/// A surface, by its place in [`SurfaceNames`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SurfaceIndex(pub u16);

impl SurfaceIndex {
    /// What a surface without a name of its own counts as.
    pub const DEFAULT: Self = Self(0);
}

/// The names of the surfaces a vehicle's tires know, so that a step only
/// handles indices. The first is what any other name counts as.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceNames(pub Vec<String>);

impl SurfaceNames {
    /// The index of `name`, or [`SurfaceIndex::DEFAULT`].
    pub fn index(&self, name: &str) -> SurfaceIndex {
        let found = self.0.iter().position(|known| known == name);
        SurfaceIndex(found.unwrap_or(0) as u16)
    }

    pub fn name(&self, index: SurfaceIndex) -> &str {
        let known = self.0.get(usize::from(index.0)).or(self.0.first());
        known.map_or("default", String::as_str)
    }
}

impl Default for SurfaceNames {
    fn default() -> Self {
        Self(vec!["default".into()])
    }
}

/// From the engine to the driven axles.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DriveSpec {
    pub engine: EngineSpec,
    /// `None`: the engine turns the gearbox without one (an electric motor).
    pub clutch: Option<ClutchSpec>,
    pub gearbox: GearboxSpec,
    /// What couples the driven axles to each other, when there are several.
    pub center_differential: Differential,
}

/// An engine or an electric motor. Speeds are the crankshaft's, in radians
/// per second (rpm times 2π/60, [`crate::engine::from_rpm`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EngineSpec {
    /// Torque at full throttle over speed, N m.
    pub torque: Curve,
    /// Torque that slows it with the throttle closed, over speed, N m, not
    /// negative: friction and pumping, or what a motor regenerates.
    pub drag: Curve,
    /// How hard it is to spin up, flywheel included, kg m².
    pub inertia: f32,
    /// The speed it holds by itself without throttle; 0: it stops (a motor).
    pub idle: f32,
    /// Past this speed it gets no fuel.
    pub limit: f32,
    /// Below this speed it stops running; 0: never (a motor).
    pub stall: f32,
}

/// Joins engine and gearbox by friction.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClutchSpec {
    /// The most it passes on when fully closed, N m.
    pub max_torque: f32,
    /// How long it takes to close after a shift or from standing, seconds.
    pub engage_time: f32,
    /// It opens by itself before the engine would stall, and for shifts. When
    /// not, only the pedal opens it.
    pub automatic: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GearboxSpec {
    /// Turns of the gearbox's input for one of its output, first gear first.
    pub forward: Vec<f32>,
    /// The same for the reverse gears, as positive numbers.
    pub reverse: Vec<f32>,
    /// Turns of the gearbox's output for one of the wheels.
    pub final_ratio: f32,
    /// The share of the torque that reaches the wheels, 0 to 1.
    pub efficiency: f32,
    /// How long a shift interrupts the drive, seconds.
    pub shift_time: f32,
    /// The least time an automatic box stays in a gear, seconds.
    pub hold_time: f32,
    /// The engine speed an automatic box shifts up at with a barely open
    /// throttle, rad/s.
    pub eco_speed: f32,
    /// The same at full throttle, rad/s.
    pub power_speed: f32,
}

/// What couples two sides that share a torque.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Differential {
    /// Both always get the same torque, however fast each turns.
    #[default]
    Open,
    /// The slower side can get more, up to a limit.
    LimitedSlip {
        /// The limit without any drive, N m.
        preload: f32,
        /// The share of the driving torque added to it.
        power: f32,
        /// The share of the engine's braking torque added to it.
        coast: f32,
    },
    /// Both turn at the same speed.
    Locked,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SteeringSpec {
    /// The largest angle of the wheels at full input over the speed, radians
    /// over m/s.
    pub max_angle: Curve,
    /// How fast the wheels turn, radians per second.
    pub rate: f32,
    /// How much further the inner wheel turns than the outer: 1 as each one's
    /// circle asks for, 0 both the same.
    pub ackermann: f32,
    /// How much of the body's slide the wheels steer against by themselves,
    /// 0 to 1.
    pub counter_steer: f32,
    /// Where along the body (z, body axes) the axis lies that the vehicle
    /// turns about when slow: its unsteered axle, or between several.
    pub pivot: f32,
}

/// Help the driver gets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssistSpec {
    /// Lets go of a brake whose wheel is about to lock.
    pub abs: bool,
    /// Takes throttle back while a driven wheel spins.
    pub traction_control: bool,
    /// Holds the brakes while the vehicle stands and no pedal is pressed.
    pub auto_hold: bool,
}

/// What the air does. It is always still.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AeroSpec {
    /// Drag coefficient times frontal area, m².
    pub drag_area: f32,
    /// Where the drag acts, in body axes from the object's origin.
    pub center: Vec3,
    pub downforce: Vec<Downforce>,
}

/// A wing, or an axle's part of the body's shape.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Downforce {
    /// Where it pushes, in body axes from the object's origin.
    pub at: Vec3,
    /// Its coefficient times its area, m²; negative lifts.
    pub area: f32,
}

/// Why a spec cannot be simulated. What is merely unwise (a vehicle that tips
/// over) is the asset crate's to say.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SpecError {
    #[error("the vehicle has no wheels")]
    NoWheels,
    #[error("wheel {0} is on an axle that does not exist")]
    NoSuchAxle(usize),
    #[error("wheel {0} knows another number of surfaces than the vehicle")]
    Surfaces(usize),
    #[error("{0} must be a number above 0")]
    NotPositive(&'static str),
    #[error("{0} is not a number, or out of its range")]
    OutOfRange(&'static str),
    #[error("the points of {0} are not in rising order")]
    Unordered(&'static str),
}

impl VehicleSpec {
    /// The wheels of axle `axle`, with their indices.
    pub fn wheels_of(&self, axle: usize) -> impl Iterator<Item = (usize, &WheelSpec)> {
        let wheels = self.wheels.iter().enumerate();
        wheels.filter(move |(_, wheel)| wheel.axle == axle)
    }

    /// Whether a step may divide by, look up and index what is here. The step
    /// itself checks nothing again.
    pub fn check(&self) -> Result<(), SpecError> {
        fn positive(name: &'static str, values: &[f32]) -> Result<(), SpecError> {
            let fine = values.iter().all(|v| v.is_finite() && *v > 0.0);
            fine.then_some(()).ok_or(SpecError::NotPositive(name))
        }
        fn within(
            name: &'static str,
            values: &[f32],
            low: f32,
            high: f32,
        ) -> Result<(), SpecError> {
            // An infinite bound lets no infinite value through.
            let fine = values
                .iter()
                .all(|v| v.is_finite() && (low..=high).contains(v));
            fine.then_some(()).ok_or(SpecError::OutOfRange(name))
        }
        fn ordered(name: &'static str, curve: &Curve) -> Result<(), SpecError> {
            let fine = curve.is_ordered();
            fine.then_some(()).ok_or(SpecError::Unordered(name))
        }
        const ANY: f32 = f32::INFINITY;

        positive("the mass", &[self.body.mass])?;
        within(
            "the centre of mass",
            &self.body.center_of_mass.to_array(),
            -ANY,
            ANY,
        )?;
        positive("the inertia", &self.body.inertia.to_array())?;

        if self.wheels.is_empty() {
            return Err(SpecError::NoWheels);
        }
        if self.surfaces.0.is_empty() {
            return Err(SpecError::Surfaces(0));
        }
        for (index, wheel) in self.wheels.iter().enumerate() {
            if wheel.axle >= self.axles.len() {
                return Err(SpecError::NoSuchAxle(index));
            }
            let (spring, tire) = (&wheel.suspension, &wheel.tire);
            if tire.surfaces.len() != self.surfaces.0.len() {
                return Err(SpecError::Surfaces(index));
            }
            within("a wheel's mount", &wheel.mount.to_array(), -ANY, ANY)?;
            positive("a wheel's size", &[wheel.radius, wheel.width])?;
            positive("a wheel's inertia", &[wheel.inertia])?;
            within("a strut's direction", &[spring.up.length()], 0.999, 1.001)?;
            within("a strut's travel", &[spring.bump, spring.droop], 0.0, ANY)?;
            positive("a strut's travel", &[spring.bump + spring.droop])?;
            positive("a spring's stiffness", &[spring.stiffness])?;
            within("a spring's preload", &[spring.preload], -ANY, ANY)?;
            let damping = [
                spring.bump_damping,
                spring.rebound_damping,
                spring.bump_stop,
            ];
            within("a damper", &damping, 0.0, ANY)?;
            positive("the mass on a wheel", &[spring.sprung_mass])?;
            within("a tire's grip", &tire.grip, 0.0, ANY)?;
            positive(
                "a tire's slip at its peak",
                &[tire.peak_slip, tire.peak_angle],
            )?;
            within("a tire's angle at its peak", &[tire.peak_angle], 0.0, 1.5)?;
            within("a tire's sliding grip", &[tire.slide], 0.0, 0.98)?;
            within(
                "a tire's load sensitivity",
                &[tire.load_sensitivity],
                0.0,
                1.0,
            )?;
            positive("a tire's load", &[tire.reference_load])?;
            positive("a tire's relaxation", &[tire.relaxation])?;
            within(
                "a tire's rolling resistance",
                &[tire.rolling_resistance],
                0.0,
                ANY,
            )?;
            for on in &tire.surfaces {
                within("a surface", &[on.grip, on.rolling, on.drag], 0.0, ANY)?;
            }
        }
        for axle in &self.axles {
            within("an axle's steering", &[axle.steer], -1.0, 1.0)?;
            within(
                "an axle's brakes",
                &[axle.brake_torque, axle.handbrake_torque],
                0.0,
                ANY,
            )?;
            within("an axle's anti-roll bar", &[axle.anti_roll], 0.0, ANY)?;
            within("an axle's drive", &[axle.drive_share], 0.0, 1.0)?;
            axle.differential.check()?;
        }
        let shares: f32 = self.axles.iter().map(|axle| axle.drive_share).sum();
        let whole = if self.drive.is_some() { 1.0 } else { 0.0 };
        within(
            "the axles' shares of the drive",
            &[shares],
            whole - 0.001,
            whole + 0.001,
        )?;

        if let Some(drive) = &self.drive {
            drive.center_differential.check()?;
            let engine = &drive.engine;
            ordered("the torque curve", &engine.torque)?;
            ordered("the engine's drag curve", &engine.drag)?;
            within("the engine's drag", &[engine.drag.lowest()], 0.0, ANY)?;
            positive("the engine's inertia", &[engine.inertia])?;
            positive("the engine's limit", &[engine.limit])?;
            within(
                "the engine's idle and stall speeds",
                &[engine.idle, engine.stall],
                0.0,
                engine.limit,
            )?;
            if let Some(clutch) = &drive.clutch {
                positive("the clutch's torque", &[clutch.max_torque])?;
                within("the clutch's time", &[clutch.engage_time], 0.0, ANY)?;
            }
            let gearbox = &drive.gearbox;
            positive("a gear", &gearbox.forward)?;
            positive("a reverse gear", &gearbox.reverse)?;
            positive(
                "the final ratio",
                &[gearbox.final_ratio, gearbox.efficiency],
            )?;
            within("the gearbox's efficiency", &[gearbox.efficiency], 0.0, 1.0)?;
            within(
                "the gearbox's times",
                &[gearbox.shift_time, gearbox.hold_time],
                0.0,
                ANY,
            )?;
            within(
                "the shift speeds",
                &[gearbox.eco_speed, gearbox.power_speed],
                0.0,
                ANY,
            )?;
            let gears = gearbox.forward.len().max(gearbox.reverse.len());
            within("the number of gears", &[gears as f32], 0.0, 127.0)?;
        }

        let steering = &self.steering;
        ordered("the steering angles", &steering.max_angle)?;
        within(
            "a steering angle",
            &[steering.max_angle.lowest(), steering.max_angle.peak()],
            0.0,
            1.5,
        )?;
        positive("the steering rate", &[steering.rate])?;
        within(
            "the steering help",
            &[steering.ackermann, steering.counter_steer],
            0.0,
            1.0,
        )?;
        within("the steering's pivot", &[steering.pivot], -ANY, ANY)?;

        within("the drag area", &[self.aero.drag_area], 0.0, ANY)?;
        within("the drag's place", &self.aero.center.to_array(), -ANY, ANY)?;
        for wing in &self.aero.downforce {
            within(
                "a wing",
                &[wing.at.x, wing.at.y, wing.at.z, wing.area],
                -ANY,
                ANY,
            )?;
        }
        Ok(())
    }
}

impl Curve {
    fn lowest(&self) -> f32 {
        let lowest = self.0.iter().map(|point| point[1]).reduce(f32::min);
        lowest.unwrap_or(0.0)
    }
}

impl Differential {
    fn check(&self) -> Result<(), SpecError> {
        match *self {
            Self::LimitedSlip {
                preload,
                power,
                coast,
            } if [preload, power, coast]
                .iter()
                .any(|v| !v.is_finite() || *v < 0.0) =>
            {
                Err(SpecError::OutOfRange("a differential's limit"))
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample;

    #[test]
    fn a_curve_is_straight_between_points_and_level_outside() {
        let curve = Curve(vec![[1.0, 10.0], [3.0, 30.0]]);
        assert_eq!(
            [0.0, 1.0, 2.0, 3.0, 9.0].map(|x| curve.at(x)),
            [10.0, 10.0, 20.0, 30.0, 30.0]
        );
        assert_eq!(Curve::default().at(1.0), 0.0);
        assert_eq!(Curve::level(4.0).at(-1.0), 4.0);
    }

    #[test]
    fn an_unknown_surface_is_the_first() {
        let names = SurfaceNames(vec!["default".into(), "ice".into()]);
        assert_eq!(names.index("ice"), SurfaceIndex(1));
        assert_eq!(names.index("lava"), SurfaceIndex::DEFAULT);
        assert_eq!(names.name(SurfaceIndex(9)), "default");
    }

    type Breaking = fn(&mut VehicleSpec);

    #[test]
    fn what_a_step_would_choke_on_is_refused() {
        assert_eq!(sample::hatchback().check(), Ok(()));
        let broken: [(Breaking, SpecError); 6] = [
            (|s| s.wheels.clear(), SpecError::NoWheels),
            (|s| s.wheels[2].axle = 9, SpecError::NoSuchAxle(2)),
            (|s| s.surfaces.0.push("mud".into()), SpecError::Surfaces(0)),
            (
                |s| s.body.mass = f32::NAN,
                SpecError::NotPositive("the mass"),
            ),
            (
                |s| s.axles[1].drive_share = 0.5,
                SpecError::OutOfRange("the axles' shares of the drive"),
            ),
            (
                |s| s.drive.as_mut().unwrap().engine.torque.0.reverse(),
                SpecError::Unordered("the torque curve"),
            ),
        ];
        for (break_it, why) in broken {
            let mut spec = sample::hatchback();
            break_it(&mut spec);
            assert_eq!(spec.check(), Err(why));
        }
    }

    #[test]
    fn a_spec_survives_being_written_down() {
        let spec = sample::hatchback();
        let text = serde_json::to_string(&spec).unwrap();
        assert_eq!(serde_json::from_str::<VehicleSpec>(&text).unwrap(), spec);
    }
}

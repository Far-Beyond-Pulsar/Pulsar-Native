//! A vehicle alone on a test track, without an engine or a scene: for this
//! crate's tests, and for what an editor says about a vehicle.
//!
//! [`Bench`] steps one; [`run`] drives one of the five [`Test`]s from start to
//! end, and [`compare`] does it before and after a change.
//!
//! Interface only (phase V2 builds it): until then the body hangs still and a
//! run says that nothing happened.

use std::sync::Arc;

use glam::{Mat3, Quat, Vec3};

use crate::spec::{SpecError, SurfaceIndex, VehicleSpec};
use crate::state::{BodyMotion, Controls, Readout, Step, StepOutput, WheelReadout};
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

impl Track {
    pub const LEVEL: Self = Self::Slope {
        distance: 0.0,
        slope: 0.0,
    };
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
}

impl Bench {
    /// Standing on its springs on `track`, engine off.
    pub fn new(spec: Arc<VehicleSpec>, track: Track) -> Result<Self, SpecError> {
        let position = spec.body.center_of_mass;
        Ok(Self {
            vehicle: Vehicle::new(spec)?,
            track,
            surface: SurfaceIndex::DEFAULT,
            position,
            rotation: Quat::IDENTITY,
            linear: Vec3::ZERO,
            angular: Vec3::ZERO,
            time: 0.0,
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
        let body = self.body();
        self.time += f64::from(step.seconds);
        self.vehicle.step(step, &body, controls, &[])
    }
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
                // A 35 % grade.
                let climb = Track::Slope {
                    distance: 0.0,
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

/// Drives `spec` through `test` on `surface`. The same spec gives the same
/// run. Takes a small part of the time it covers, but not none: for a worker
/// thread.
pub fn run(spec: Arc<VehicleSpec>, test: Test, _surface: SurfaceIndex) -> Result<Run, SpecError> {
    spec.check()?;
    let axles = vec![0.0; spec.axles.len()];
    let outcome = match test {
        Test::Corner => Outcome::Corner {
            grip: 0.0,
            lean: 0.0,
            balance: 1.0,
            spun: false,
            rolled_over: false,
            lifted: 0.0,
        },
        Test::Jump => Outcome::Jump {
            air_time: 0.0,
            bottomed: axles,
        },
        Test::Brake => Outcome::Brake {
            distance: None,
            locked: axles,
            abs_worked: false,
        },
        Test::Launch => Outcome::Launch {
            seconds: None,
            speed: 0.0,
        },
        Test::Hill => Outcome::Hill {
            climbed: 0.0,
            stalled: false,
        },
    };
    Ok(Run {
        outcome,
        samples: Vec::new(),
        wheels: Vec::new(),
    })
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

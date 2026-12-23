//! Engine, clutch, gearbox and differentials as one: from the throttle to a
//! torque on every wheel.
//!
//! The driven axles share the gearbox's output through the centre
//! differential, and each axle's wheels its part through the axle's. An open
//! differential is only the split of the torque; what a clutch, a limited or
//! locked differential and the engine's own friction add are constraints on
//! the speeds at the end of the part (`J v = 0`), each with the most torque it
//! can hold. They are solved together by projected Gauss-Seidel on the
//! accumulated torques, in one fixed order a fixed number of times, so no
//! coupling has a stiffness to blow up and the same input gives the same bits.

use crate::coupling::Side;
use crate::spec::{ClutchSpec, DriveSpec, EngineSpec, VehicleSpec};
use crate::state::{EngineMode, EngineState, GearState};
use crate::{differential, engine as motor, gearbox};

/// How often every constraint is solved.
const PASSES: u32 = 12;

/// How far from idle to the power shift speed the engine is when an automatic
/// clutch is closed fully.
const BITE_REVS: f32 = 0.3;
/// The launch clutch passes this much of what the engine gives, at most: more
/// than all of it, so the engine settles where the clutch's bite holds it.
const BITE_RESERVE: f32 = 1.3;

/// The least inertia counted, kg m².
const LEAST_INERTIA: f32 = 1.0e-3;

/// The fastest anything turns, rad/s: a bound for absurd inputs only.
const FASTEST: f32 = 1.0e5;

/// Room to work in, made once: a step allocates nothing.
#[derive(Clone, Debug, Default)]
pub struct Scratch {
    /// By wheel: its share of the gearbox's output.
    share: Vec<f32>,
    /// By wheel: its speed at the end of the part, and 1 over its inertia.
    speed: Vec<f32>,
    give: Vec<f32>,
    /// Couplings between wheels, axles' first, then the centre's.
    joints: Vec<Joint>,
    /// The joints' rows of `J`: wheel and factor.
    terms: Vec<(usize, f32)>,
}

#[derive(Clone, Copy, Debug)]
struct Joint {
    start: usize,
    end: usize,
    /// The axle whose differential this is; `None`: the centre's.
    axle: Option<usize>,
    /// Of the gearbox's output that comes into this differential.
    share: f32,
    /// What it moves, N m.
    torque: f32,
}

impl Scratch {
    pub fn new(spec: &VehicleSpec) -> Self {
        let count = spec.wheels.len();
        let mut this = Self {
            share: vec![0.0; count],
            speed: vec![0.0; count],
            give: vec![0.0; count],
            joints: Vec::new(),
            terms: Vec::new(),
        };
        // The driven axles that have wheels.
        let driven: Vec<usize> = (0..spec.axles.len())
            .filter(|&axle| spec.axles[axle].drive_share > 0.0)
            .filter(|&axle| spec.wheels_of(axle).next().is_some())
            .collect();
        for &axle in &driven {
            let wheels: Vec<usize> = spec.wheels_of(axle).map(|(index, _)| index).collect();
            let share = spec.axles[axle].drive_share;
            for &wheel in &wheels {
                this.share[wheel] = share / wheels.len() as f32;
            }
            for pair in wheels.windows(2) {
                let start = this.terms.len();
                this.terms.extend([(pair[0], 1.0), (pair[1], -1.0)]);
                this.joint(start, Some(axle), share);
            }
        }
        for pair in driven.windows(2) {
            let start = this.terms.len();
            for (axle, way) in [(pair[0], 1.0), (pair[1], -1.0)] {
                let count = spec.wheels_of(axle).count() as f32;
                let wheels = spec.wheels_of(axle);
                this.terms
                    .extend(wheels.map(|(index, _)| (index, way / count)));
            }
            this.joint(start, None, 1.0);
        }
        this
    }

    fn joint(&mut self, start: usize, axle: Option<usize>, share: f32) {
        self.joints.push(Joint {
            start,
            end: self.terms.len(),
            axle,
            share,
            torque: 0.0,
        });
    }
}

/// What the driveline goes by for a part of a step.
#[derive(Clone, Copy, Debug)]
pub struct Drive<'a> {
    pub spec: &'a VehicleSpec,
    /// The vehicle's [`VehicleSpec::drive`].
    pub drive: &'a DriveSpec,
    /// The pedal, less what traction control takes back, 0 to 1.
    pub throttle: f32,
    pub gear: &'a GearState,
    /// By wheel; its torque is what the ground turns it with. Brakes are not
    /// in it.
    pub wheels: &'a [Side],
    /// Of this part of the step.
    pub seconds: f32,
}

/// What the engine did.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Driven {
    /// [`crate::Readout::throttle`].
    pub throttle: f32,
    /// [`crate::Readout::engine_torque`].
    pub engine_torque: f32,
}

fn finite(value: f32, most: f32) -> f32 {
    if value.is_finite() {
        value.clamp(-most, most)
    } else {
        0.0
    }
}

/// The share of its torque an automatic clutch may pass so that the engine
/// does not stall, like a centrifugal clutch: it takes up as the engine revs,
/// or as the road turns the gearbox fast enough to keep the engine running.
/// The pedal does not move the bite point: the engine revs to where the clutch
/// takes what it gives, and less pedal (or traction control) then always means
/// less torque on the wheels.
///
/// `given` is what the engine puts out now, as a share of the clutch's torque:
/// while the clutch is the launch clutch (the road does not turn the gearbox
/// fast enough) it passes little more than that, so a closed throttle takes
/// the torque off the wheels at once, not when the engine has slowed down.
fn bite(
    engine: &EngineSpec,
    power_speed: f32,
    engine_speed: f32,
    input_speed: f32,
    given: f32,
) -> f32 {
    let idle = engine.idle;
    if idle <= 0.0 {
        return 1.0;
    }
    let full = idle * 1.25 + BITE_REVS * (power_speed - idle).max(0.0);
    let by_engine = (engine_speed - idle) / (full - idle);
    let by_road = (input_speed - idle) / (full - idle);
    by_engine
        .min(given * BITE_RESERVE)
        .max(by_road)
        .clamp(0.0, 1.0)
}

/// Turns the engine for a part of a step and writes each wheel's torque, N m,
/// to `torques`. A wheel on an axle without a share gets 0. An engine turned
/// below its stall speed stalls here.
pub fn advance(
    drive: &Drive<'_>,
    engine: &mut EngineState,
    scratch: &mut Scratch,
    torques: &mut [f32],
) -> Driven {
    torques.fill(0.0);
    let count = drive.wheels.len();
    let seconds = drive.seconds;
    if !(seconds > 0.0 && seconds.is_finite())
        || scratch.share.len() != count
        || torques.len() != count
    {
        return Driven::default();
    }
    let DriveSpec {
        engine: spec,
        clutch,
        gearbox: box_spec,
        center_differential,
    } = drive.drive;

    // The wheels as they would turn with nothing joining them.
    let mut input = 0.0;
    for (index, side) in drive.wheels.iter().enumerate() {
        let give = 1.0 / side.inertia.max(LEAST_INERTIA);
        let speed = finite(side.speed, FASTEST);
        scratch.give[index] = give;
        let free = speed + seconds * finite(side.torque, motor::MOST_TORQUE) * give;
        scratch.speed[index] = finite(free, FASTEST);
        input += scratch.share[index] * speed;
    }
    let ratio = finite(gearbox::ratio(box_spec, drive.gear.gear), 1.0e4);
    let input = input * ratio;
    let efficiency = box_spec.efficiency.clamp(0.01, 1.0);

    let running = engine.mode == EngineMode::Running;
    let mut speed = finite(engine.speed, FASTEST).max(0.0);
    // A running engine behind a clutch turns one way. A motor on the gearbox,
    // and a dead engine, are turned whichever way the wheels go.
    let either_way = clutch.is_none() || !running;
    if either_way && ratio != 0.0 && input < 0.0 {
        speed = -speed;
    }

    let shifting = drive.gear.shifting > 0.0;
    let engaged = if ratio == 0.0 || shifting {
        0.0
    } else {
        drive.gear.engaged.clamp(0.0, 1.0)
    };
    let mut pedal = finite(drive.throttle, 1.0).max(0.0);
    if shifting && ratio != 0.0 {
        // Rev matching: a blip when the next gear turns faster, else the fuel
        // is cut so the engine falls towards it.
        let short = input - speed.abs();
        pedal = (short / from_idle(spec)).clamp(0.0, 1.0);
    } else if ratio != 0.0 && clutch.is_some_and(|clutch| clutch.automatic) {
        // No flare while the clutch closes again.
        pedal *= engaged;
    }
    let now = EngineState {
        mode: engine.mode,
        speed: speed.abs(),
    };
    let open = motor::throttle(spec, &now, pedal);
    let (full, drag) = motor::curves(spec, speed.abs());
    let torque = motor::torque(spec, &now, open);

    // The most the clutch passes now.
    let capacity = match clutch {
        _ if engaged <= 0.0 => 0.0,
        None => f32::INFINITY,
        Some(ClutchSpec {
            max_torque,
            automatic,
            ..
        }) => {
            let bite = if !automatic {
                1.0
            } else if running {
                let given = (open * full - (1.0 - open) * drag) / max_torque.max(1.0);
                bite(spec, box_spec.power_speed, speed, input, given)
            } else {
                0.0
            };
            max_torque * engaged * bite
        }
    };

    let engine_give = 1.0 / spec.inertia.max(LEAST_INERTIA);
    let friction_limit = (1.0 - open) * drag;
    let mut engine_speed = speed + seconds * open * full * engine_give;

    // Losses take from whichever side receives.
    let mut reflected = 0.0;
    let mut output = 0.0;
    for index in 0..count {
        let share = scratch.share[index];
        reflected += share * share * scratch.give[index];
        output += share * scratch.speed[index];
    }
    // Which way the torque will go, the engine's friction included.
    let unjoined = engine_speed - seconds * friction_limit * engine_give;
    let passed = if unjoined >= ratio * output {
        efficiency
    } else {
        1.0 / efficiency
    };
    let clutch_ease = seconds * (engine_give + passed * ratio * ratio * reflected);

    let mut clutch_torque = 0.0_f32;
    let mut friction = 0.0_f32;
    for joint in &mut scratch.joints {
        joint.torque = 0.0;
    }
    for _ in 0..PASSES {
        // The engine's friction, a brake on the crankshaft.
        let wanted = friction - engine_speed / (seconds * engine_give);
        let held = wanted.clamp(-friction_limit, friction_limit);
        engine_speed += seconds * (held - friction) * engine_give;
        friction = held;

        if capacity > 0.0 {
            let mut output = 0.0;
            for index in 0..count {
                output += scratch.share[index] * scratch.speed[index];
            }
            let slip = engine_speed - ratio * output;
            let held = (clutch_torque + slip / clutch_ease).clamp(-capacity, capacity);
            let more = held - clutch_torque;
            clutch_torque = held;
            engine_speed -= seconds * more * engine_give;
            for index in 0..count {
                let on_wheel = passed * ratio * scratch.share[index] * more;
                scratch.speed[index] += seconds * on_wheel * scratch.give[index];
            }
        }

        for joint in &mut scratch.joints {
            let kind = match joint.axle {
                Some(axle) => &drive.spec.axles[axle].differential,
                None => center_differential,
            };
            let through = clutch_torque * ratio.abs() * passed * joint.share;
            let limit = differential::limit(kind, through);
            if limit <= 0.0 {
                continue;
            }
            let terms = &scratch.terms[joint.start..joint.end];
            let (mut slip, mut ease) = (0.0, 0.0);
            for &(wheel, factor) in terms {
                slip += factor * scratch.speed[wheel];
                ease += factor * factor * scratch.give[wheel];
            }
            let held = (joint.torque - slip / (seconds * ease)).clamp(-limit, limit);
            let more = held - joint.torque;
            joint.torque = held;
            for &(wheel, factor) in terms {
                scratch.speed[wheel] += seconds * factor * more * scratch.give[wheel];
            }
        }
    }

    for index in 0..count {
        torques[index] = passed * ratio * scratch.share[index] * clutch_torque;
    }
    for joint in &scratch.joints {
        for &(wheel, factor) in &scratch.terms[joint.start..joint.end] {
            torques[wheel] += factor * joint.torque;
        }
    }
    for torque in torques.iter_mut() {
        *torque = finite(*torque, motor::MOST_TORQUE);
    }

    let engine_speed = finite(engine_speed, FASTEST);
    engine.speed = if either_way {
        engine_speed.abs()
    } else {
        engine_speed.max(0.0)
    };
    if running && spec.stall > 0.0 && engine.speed < spec.stall {
        engine.mode = EngineMode::Stalled;
    }
    Driven {
        throttle: open,
        engine_torque: torque,
    }
}

/// The speed difference that opens the throttle fully to rev-match, rad/s.
fn from_idle(engine: &EngineSpec) -> f32 {
    (engine.idle * 0.5).max(motor::from_rpm(300.0))
}

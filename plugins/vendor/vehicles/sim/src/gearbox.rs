//! Gears, when they change, and the clutch that opens for it.
//!
//! The automatic box follows the usual shift map: the upshift speed rises
//! with the throttle, the downshift point lies 10 % below it, and a least time
//! separates two shifts.

use crate::engine;
use crate::spec::{DriveSpec, GearboxSpec};
use crate::state::{Controls, EngineMode, EngineState, GearState, Selector};

/// Reverse waits until the vehicle goes forward slower than this, m/s.
const ALL_BUT_STOPPED: f32 = 1.0;
/// Drive takes a gear while the vehicle rolls back no faster than this, m/s:
/// pulling away on a hill.
const ROLLS_BACK: f32 = 3.0;
/// Slower than this, m/s, the box goes straight down to the gear to start in.
const STANDING: f32 = 0.5;
/// The downshift point, over the upshift point.
const DOWN: f32 = 0.9;
/// From this much throttle a downshift skips to the lowest gear that fits.
const KICK_DOWN: f32 = 0.95;
/// From this throttle an upshift is made only when the next gear can hold the
/// speed; on a climb steeper than [`CLIMB`], at any throttle.
const HEAVY: f32 = 0.6;
/// Gravity against the way, m/s² (a climb of some 2 %).
const CLIMB: f32 = 0.2;
/// What the next gear has to have to spare beyond holding the speed, m/s²:
/// for the tires' slip and a road that is not even.
const SPARE: f32 = 0.25;
/// The downshift point, over the upshift point, on a climb this gear pulls up:
/// wider, so that the speed a shift loses does not send it straight back.
const DOWN_HELD: f32 = 0.75;

/// What a gearbox goes by when it picks a gear.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Driving {
    /// Of the engine, rad/s.
    pub engine_speed: f32,
    /// The driven wheels' mean, by their share of the torque, rad/s.
    pub wheel_speed: f32,
    /// Of the vehicle along its own forward, m/s.
    pub forward_speed: f32,
    /// A driven wheel spins: its speed says nothing about the vehicle's.
    pub spinning: bool,
    /// What this gear gives at the present speed and throttle, less air and
    /// rolling, m/s², the way the gear drives ([`pull`]).
    pub pull: f32,
    /// The same for the next gear up.
    pub next_pull: f32,
    /// Gravity along its own forward, m/s²: negative on a climb.
    pub grade: f32,
}

/// Follows the lever once a step of `seconds`: picks the gear, times the
/// shift, and closes or opens the clutch ([`GearState::engaged`]), pedal
/// included.
pub fn advance(
    drive: &DriveSpec,
    controls: &Controls,
    driving: &Driving,
    seconds: f32,
    state: &mut GearState,
) {
    let seconds = if seconds.is_finite() {
        seconds.max(0.0)
    } else {
        0.0
    };
    if state.shifting > 0.0 {
        state.shifting = (state.shifting - seconds).max(0.0);
        if state.shifting <= 1.0e-6 {
            state.shifting = 0.0;
            state.held = 0.0;
        }
    } else {
        state.held = (state.held + seconds).min(1.0e3);
    }

    match controls.selector {
        Selector::Neutral => begin(drive, state, 0),
        Selector::Drive => automatic(drive, controls, driving, state, 1),
        Selector::Reverse => automatic(drive, controls, driving, state, -1),
        Selector::Gear(gear) => by_hand(drive, driving, state, gear),
    }

    let pedal = controls.clutch.clamp(0.0, 1.0);
    state.engaged = if state.gear == 0 || state.shifting > 0.0 {
        0.0
    } else {
        match drive.clutch {
            None => 1.0,
            Some(clutch) if !clutch.automatic => 1.0 - pedal,
            Some(clutch) => {
                let closed = if clutch.engage_time > 0.0 {
                    state.engaged + seconds / clutch.engage_time
                } else {
                    1.0
                };
                closed.clamp(0.0, 1.0 - pedal)
            }
        }
    };
}

/// What `gear` would give a vehicle of `mass` on driven wheels of `radius` at
/// `speed` m/s and `throttle`, less `resist` (air and rolling), m/s², the way
/// the gear drives; 0 for a gear there is not. From the engine's curves alone,
/// so it is known before a shift is made.
pub fn pull(
    drive: &DriveSpec,
    gear: i8,
    speed: f32,
    throttle: f32,
    radius: f32,
    mass: f32,
    resist: f32,
) -> f32 {
    let turns = ratio(&drive.gearbox, gear).abs();
    if turns == 0.0 {
        return 0.0;
    }
    let state = EngineState {
        mode: EngineMode::Running,
        speed: speed.abs() / radius * turns,
    };
    let open = engine::throttle(&drive.engine, &state, throttle);
    let torque = engine::torque(&drive.engine, &state, open);
    torque * turns * drive.gearbox.efficiency / radius / mass - resist
}

/// Starts the shift to `gear`, unless it is in it.
fn begin(drive: &DriveSpec, state: &mut GearState, gear: i8) {
    if gear == state.gear {
        return;
    }
    state.gear = gear;
    state.engaged = 0.0;
    state.held = 0.0;
    state.shifting = if gear == 0 {
        0.0
    } else {
        drive.gearbox.shift_time.max(0.0)
    };
}

fn automatic(
    drive: &DriveSpec,
    controls: &Controls,
    driving: &Driving,
    state: &mut GearState,
    way: i8,
) {
    let gearbox = &drive.gearbox;
    let gears = if way < 0 {
        &gearbox.reverse
    } else {
        &gearbox.forward
    };
    let count = gears.len().min(127) as i8;
    if count == 0 {
        return begin(drive, state, 0);
    }
    let throttle = controls.throttle.clamp(0.0, 1.0);
    let limit = drive.engine.limit;
    let up = gearbox.eco_speed + (gearbox.power_speed - gearbox.eco_speed) * throttle;
    let up = up.min(limit * 0.98);
    let wheels = driving.wheel_speed.abs();
    // The engine's speed in gear `place` at the wheels' speed now.
    let turns = |place: i8| wheels * ratio(gearbox, way * place).abs();
    // The lowest gear that stays under `speed`, the highest without one.
    let lowest_under = |speed: f32| {
        (1..count)
            .find(|&place| turns(place) < speed)
            .unwrap_or(count)
    };
    let toward = driving.forward_speed * f32::from(way);

    if state.gear.signum() != way {
        let most_against = if way < 0 { ALL_BUT_STOPPED } else { ROLLS_BACK };
        if toward < -most_against {
            return begin(drive, state, 0);
        }
        let place = if up > 0.0 && toward > STANDING {
            lowest_under(up)
        } else {
            1
        };
        return begin(drive, state, way * place);
    }

    let place = state.gear.unsigned_abs().min(count as u8) as i8;
    let standing = driving.forward_speed.abs() < STANDING && !driving.spinning;
    // Locked wheels say nothing about the vehicle either.
    let locked = driving.forward_speed.abs() > 2.0 && wheels < 0.5 * driving.forward_speed.abs();
    if state.shifting > 0.0 || locked || up <= 0.0 {
        return;
    }
    let hold = gearbox.hold_time.max(0.0);
    let speed = turns(place);
    let against = -driving.grade * f32::from(way);
    let climbing = against > CLIMB;
    // The next gear holds the present speed, or it does not matter much.
    let next_holds = !(climbing || throttle >= HEAVY) || driving.next_pull - against > SPARE;
    // This gear holds it: no reason to leave it for a little speed lost.
    let kept = climbing && throttle > 0.0 && driving.pull - against > 0.0;
    let down = if kept { DOWN_HELD } else { DOWN };
    let may = state.held >= hold;
    if place < count && may && !driving.spinning && speed > up && next_holds {
        begin(drive, state, way * (place + 1));
    } else if place > 1 && !driving.spinning && (standing || may) && turns(place - 1) < down * up {
        let to = if standing || throttle >= KICK_DOWN {
            lowest_under(down * up).min(place - 1)
        } else {
            place - 1
        };
        begin(drive, state, way * to);
    }
}

fn by_hand(drive: &DriveSpec, driving: &Driving, state: &mut GearState, gear: i8) {
    if gear == 0 {
        return begin(drive, state, 0);
    }
    let ratio = self::ratio(&drive.gearbox, gear);
    let against = (gear < 0 && driving.forward_speed > ALL_BUT_STOPPED)
        || (gear > 0 && driving.forward_speed < -ROLLS_BACK);
    // A box that works its own clutch refuses a downshift that would over-rev.
    let over_rev = gear.signum() == state.gear.signum()
        && gear.unsigned_abs() < state.gear.unsigned_abs()
        && drive.clutch.is_none_or(|clutch| clutch.automatic)
        && driving.wheel_speed.abs() * ratio.abs() > drive.engine.limit * 1.1;
    if ratio != 0.0 && !against && !over_rev {
        begin(drive, state, gear);
    }
}

/// Turns of the engine for one of the wheels in `gear`, negative for reverse;
/// 0 in neutral and for a gear there is not.
pub fn ratio(gearbox: &GearboxSpec, gear: i8) -> f32 {
    let place = usize::from(gear.unsigned_abs());
    let (gears, way) = if gear < 0 {
        (&gearbox.reverse, -1.0)
    } else {
        (&gearbox.forward, 1.0)
    };
    let gear = place.checked_sub(1).and_then(|place| gears.get(place));
    gear.map_or(0.0, |ratio| way * ratio * gearbox.final_ratio)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample;

    #[test]
    fn a_gear_has_a_ratio_and_neutral_has_none() {
        let gearbox = sample::hatchback().drive.unwrap().gearbox;
        let ratios = [-2, -1, 0, 1, 5, 6].map(|gear| ratio(&gearbox, gear));
        assert_eq!(ratios, [0.0, -3.3 * 4.1, 0.0, 3.6 * 4.1, 0.82 * 4.1, 0.0]);
    }
}

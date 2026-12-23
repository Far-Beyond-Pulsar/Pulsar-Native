//! Engine, clutch, gearbox and differentials on a rolling road: the wheels
//! carry the vehicle's mass themselves, so nothing here needs a tire.

use vehicles_sim::coupling::Side;
use vehicles_sim::driveline::{self, Drive, Scratch};
use vehicles_sim::engine::{self, from_rpm, to_rpm};
use vehicles_sim::gearbox::{self, Driving};
use vehicles_sim::sample;
use vehicles_sim::spec::{ClutchSpec, Curve, Differential, DriveSpec, VehicleSpec};
use vehicles_sim::state::{Controls, EngineMode, EngineState, GearState, Selector};

const STEP: f32 = 1.0 / 60.0;
const PARTS: u32 = 8;
const HEAVY: f32 = 1.0e9;

fn close(a: f32, b: f32, share: f32) -> bool {
    (a - b).abs() <= share * b.abs().max(1.0e-3)
}

/// One part of the driveline with wheels that nothing moves but it.
fn once(spec: &VehicleSpec, gear: i8, rpm: f32, throttle: f32, wheels: &[Side]) -> Vec<f32> {
    let drive = spec.drive.as_ref().unwrap();
    let mut engine = EngineState {
        mode: EngineMode::Running,
        speed: from_rpm(rpm),
    };
    let state = GearState {
        gear,
        engaged: 1.0,
        ..GearState::default()
    };
    let mut torques = vec![0.0; wheels.len()];
    driveline::advance(
        &Drive {
            spec,
            drive,
            throttle,
            gear: &state,
            wheels,
            seconds: STEP / PARTS as f32,
        },
        &mut engine,
        &mut Scratch::new(spec),
        &mut torques,
    );
    torques
}

fn side(speed: f32, inertia: f32) -> Side {
    Side {
        speed,
        inertia,
        torque: 0.0,
    }
}

#[test]
fn wheel_torque_in_each_gear_is_the_curve_times_the_ratios() {
    let spec = sample::hatchback();
    let drive = spec.drive.as_ref().unwrap();
    for gear in [-1, 1, 2, 3, 4, 5] {
        let ratio = gearbox::ratio(&drive.gearbox, gear);
        let wheel = from_rpm(4500.0) / ratio;
        let torques = once(&spec, gear, 4500.0, 1.0, &[side(wheel, HEAVY); 4]);
        let total: f32 = torques.iter().sum();
        let hand = 180.0 * ratio * 0.92;
        println!("gear {gear}: {total:.1} Nm at the wheels, by hand {hand:.1}");
        assert!(close(total, hand, 0.01), "{total} {hand}");
        assert!(close(torques[0], torques[1], 0.001));
        assert_eq!(torques[2..], [0.0, 0.0]);
    }
}

#[test]
fn off_throttle_the_wheels_are_braked_by_the_drag_curve() {
    let spec = sample::hatchback();
    let drive = spec.drive.as_ref().unwrap();
    let ratio = gearbox::ratio(&drive.gearbox, 2);
    let torques = once(
        &spec,
        2,
        4000.0,
        0.0,
        &[side(from_rpm(4000.0) / ratio, HEAVY); 4],
    );
    let total: f32 = torques.iter().sum();
    let drag = drive.engine.drag.at(from_rpm(4000.0));
    // Back-driven: the losses brake too.
    let hand = -drag * ratio / 0.92;
    println!("coasting in 2nd: {total:.1} Nm, by hand {hand:.1}");
    assert!(close(total, hand, 0.02), "{total} {hand}");
}

/// The wheels after `seconds` of the driveline alone, and the last torques.
/// `ground` turns each wheel.
fn spin(
    spec: &VehicleSpec,
    speeds: &mut [f32; 4],
    inertia: f32,
    ground: [f32; 4],
    throttle: f32,
    gear: i8,
    seconds: f32,
) -> [f32; 4] {
    let drive = spec.drive.as_ref().unwrap();
    let mut scratch = Scratch::new(spec);
    let state = GearState {
        gear,
        engaged: 1.0,
        ..GearState::default()
    };
    let mut engine = EngineState {
        mode: EngineMode::Running,
        speed: ((speeds[0] + speeds[1]) / 2.0 * gearbox::ratio(&drive.gearbox, gear))
            .max(drive.engine.idle),
    };
    let h = STEP / PARTS as f32;
    let mut torques = [0.0; 4];
    for _ in 0..(seconds / h) as usize {
        let wheels: Vec<Side> = (0..4)
            .map(|i| Side {
                speed: speeds[i],
                inertia,
                torque: ground[i],
            })
            .collect();
        let of = Drive {
            spec,
            drive,
            throttle,
            gear: &state,
            wheels: &wheels,
            seconds: h,
        };
        driveline::advance(&of, &mut engine, &mut scratch, &mut torques);
        for i in 0..4 {
            speeds[i] += h * (torques[i] + ground[i]) / inertia;
        }
    }
    torques
}

fn with_front(kind: Differential) -> VehicleSpec {
    let mut spec = sample::hatchback();
    spec.axles[0].differential = kind;
    spec
}

#[test]
fn an_open_differential_gives_both_wheels_the_same() {
    // The left wheel has nothing to hold it, the right one all.
    let spec = with_front(Differential::Open);
    let mut speeds = [30.0, 5.0, 0.0, 0.0];
    let torques = spin(
        &spec,
        &mut speeds,
        5.0,
        [-20.0, -600.0, 0.0, 0.0],
        1.0,
        2,
        0.5,
    );
    println!("open: torques {torques:?}, speeds {speeds:?}");
    assert!(close(torques[0], torques[1], 0.001));
    assert!(speeds[0] - speeds[1] > 20.0);
}

#[test]
fn a_locked_differential_keeps_both_wheels_at_one_speed() {
    let spec = with_front(Differential::Locked);
    let mut speeds = [30.0, 10.0, 0.0, 0.0];
    let torques = spin(
        &spec,
        &mut speeds,
        5.0,
        [-20.0, -600.0, 0.0, 0.0],
        1.0,
        2,
        0.5,
    );
    println!("locked: torques {torques:?}, speeds {speeds:?}");
    assert!((speeds[0] - speeds[1]).abs() < 0.05);
    // What holds one wheel back comes from the other.
    assert!(close(torques[1] - torques[0], 580.0, 0.02));
}

#[test]
fn a_locked_differential_moves_momentum_and_makes_none() {
    let spec = with_front(Differential::Locked);
    let mut speeds = [30.0, 10.0, 0.0, 0.0];
    // In neutral: only the differential acts.
    spin(&spec, &mut speeds, 5.0, [0.0; 4], 0.0, 0, 0.1);
    println!("locked, in neutral: {speeds:?}");
    assert!((speeds[0] - 20.0).abs() < 1.0e-3 && (speeds[1] - 20.0).abs() < 1.0e-3);
}

#[test]
fn a_limited_slip_differential_moves_its_limit_and_no_more() {
    for (preload, power, throttle) in [(120.0, 0.0, 0.0), (40.0, 0.3, 1.0)] {
        let spec = with_front(Differential::LimitedSlip {
            preload,
            power,
            coast: 0.0,
        });
        let mut speeds = [60.0, 5.0, 0.0, 0.0];
        let torques = spin(&spec, &mut speeds, 50.0, [0.0; 4], throttle, 2, STEP);
        let input = torques[0] + torques[1];
        let limit = preload + power * input.abs();
        let moved = (torques[1] - torques[0]) / 2.0;
        println!("limited slip: input {input:.0} Nm, moved {moved:.1}, limit {limit:.1}");
        assert!(close(moved, limit, 0.03), "{moved} {limit}");
        assert!(speeds[0] - speeds[1] < 55.0);
    }
}

#[test]
fn all_wheel_drive_splits_by_share_and_a_locked_centre_holds_the_axles_together() {
    let mut spec = sample::hatchback();
    spec.axles[0].drive_share = 0.4;
    spec.axles[1].drive_share = 0.6;
    let torques = once(
        &spec,
        1,
        4500.0,
        1.0,
        &[side(from_rpm(4500.0) / 14.76, HEAVY); 4],
    );
    println!("40:60 open centre: {torques:?}");
    assert!(close(torques[2] / torques[0], 1.5, 0.001));

    spec.center_of_drive(Differential::Locked);
    let mut speeds = [30.0, 30.0, 10.0, 10.0];
    spin(
        &spec,
        &mut speeds,
        5.0,
        [-300.0, -300.0, 0.0, 0.0],
        0.5,
        3,
        0.5,
    );
    println!("locked centre: {speeds:?}");
    assert!((speeds[0] - speeds[2]).abs() < 0.1);
}

trait Centre {
    fn center_of_drive(&mut self, kind: Differential);
}

impl Centre for VehicleSpec {
    fn center_of_drive(&mut self, kind: Differential) {
        self.drive.as_mut().unwrap().center_differential = kind;
    }
}

// ── The rolling road ────────────────────────────────────────────────────────

struct Road {
    spec: VehicleSpec,
    scratch: Scratch,
    engine: EngineState,
    gear: GearState,
    /// Of every wheel, rad/s.
    speed: f32,
    /// Sine of the climb.
    slope: f32,
    /// Changes of gear so far.
    shifts: Vec<i8>,
    time: f32,
}

const MASS: f32 = 1300.0;
const RADIUS: f32 = 0.31;

impl Road {
    fn new(spec: VehicleSpec) -> Self {
        let scratch = Scratch::new(&spec);
        Self {
            spec,
            scratch,
            engine: EngineState::default(),
            gear: GearState::default(),
            speed: 0.0,
            slope: 0.0,
            shifts: Vec::new(),
            time: 0.0,
        }
    }

    fn velocity(&self) -> f32 {
        self.speed * RADIUS
    }

    fn pull(&self, drive: &DriveSpec, gear: i8, throttle: f32) -> f32 {
        let v = self.velocity();
        let resist = 0.4 * v * v / MASS + 0.013 * 9.81;
        gearbox::pull(drive, gear, v, throttle, RADIUS, MASS, resist)
    }

    /// One step, and what the engine did last in it.
    fn step(&mut self, controls: Controls) -> driveline::Driven {
        let drive = self.spec.drive.clone().unwrap();
        engine::switch(&drive.engine, controls.engine_on, &mut self.engine);
        let driving = Driving {
            engine_speed: self.engine.speed,
            wheel_speed: self.speed,
            forward_speed: self.velocity(),
            spinning: false,
            grade: -9.81 * self.slope,
            pull: self.pull(&drive, self.gear.gear, controls.throttle),
            next_pull: self.pull(
                &drive,
                self.gear.gear + self.gear.gear.signum(),
                controls.throttle,
            ),
        };
        let before = self.gear.gear;
        gearbox::advance(&drive, &controls, &driving, STEP, &mut self.gear);
        if self.gear.gear != before {
            self.shifts.push(self.gear.gear);
        }
        // The vehicle's mass, felt at the driven wheels.
        let inertia = 1.0 + MASS * RADIUS * RADIUS / 2.0;
        let h = STEP / PARTS as f32;
        let mut driven = driveline::Driven::default();
        let mut torques = [0.0; 4];
        for _ in 0..PARTS {
            let v = self.velocity();
            let resist = 0.4 * v * v + 0.013 * MASS * 9.81 * v.clamp(-1.0, 1.0);
            let ground = -(resist + MASS * 9.81 * self.slope) * RADIUS / 2.0;
            let wheel = Side {
                speed: self.speed,
                inertia,
                torque: ground,
            };
            driven = driveline::advance(
                &Drive {
                    spec: &self.spec,
                    drive: &drive,
                    throttle: controls.throttle,
                    gear: &self.gear,
                    wheels: &[wheel; 4],
                    seconds: h,
                },
                &mut self.engine,
                &mut self.scratch,
                &mut torques,
            );
            self.speed += h * (torques[0] + ground) / inertia;
            if controls.brake > 0.0 {
                let free = Side {
                    speed: self.speed,
                    inertia,
                    torque: 0.0,
                };
                let held = vehicles_sim::coupling::hold(free, controls.brake * 1800.0, h);
                self.speed += h * held / inertia;
            }
        }
        self.time += STEP;
        driven
    }

    fn run(&mut self, controls: Controls, seconds: f32) {
        for _ in 0..(seconds / STEP) as usize {
            self.step(controls);
        }
    }
}

fn going(throttle: f32) -> Controls {
    Controls {
        throttle,
        selector: Selector::Drive,
        engine_on: true,
        ..Controls::default()
    }
}

#[test]
fn an_idling_engine_holds_its_speed() {
    let mut road = Road::new(sample::hatchback());
    road.run(
        Controls {
            engine_on: true,
            ..Controls::default()
        },
        3.0,
    );
    println!("idle: {:.0} rpm", to_rpm(road.engine.speed));
    assert!(close(to_rpm(road.engine.speed), 850.0, 0.02));
    assert_eq!(road.engine.mode, EngineMode::Running);
}

#[test]
fn an_automatic_clutch_pulls_away_without_stalling() {
    for throttle in [0.0, 0.05, 0.1, 0.4, 1.0] {
        let mut road = Road::new(sample::hatchback());
        let mut lowest = f32::INFINITY;
        for step in 0..180 {
            road.step(going(throttle));
            if step > 2 {
                lowest = lowest.min(to_rpm(road.engine.speed));
            }
        }
        println!(
            "throttle {throttle}: {:.2} m/s after 3 s, engine never under {lowest:.0} rpm",
            road.velocity()
        );
        assert_eq!(road.engine.mode, EngineMode::Running);
        assert!(lowest > 750.0);
        // By hand, 1st gear: some 35 Nm at 40 % is 1.1 m/s^2, 160 Nm flat
        // out 5 m/s^2.
        if throttle == 0.0 {
            assert!(road.velocity() < 0.01, "standing");
        } else {
            assert!(
                throttle < 0.1 || road.velocity() > 0.1,
                "a light pedal moves it"
            );
        }
        if throttle == 0.4 {
            assert!(road.velocity() > 2.0);
        }
        if throttle == 1.0 {
            assert!(road.velocity() > 8.0);
        }
    }
}

#[test]
fn a_dumped_manual_clutch_stalls_and_wants_the_key_again() {
    let mut spec = sample::hatchback();
    let drive = spec.drive.as_mut().unwrap();
    drive.clutch = Some(ClutchSpec {
        automatic: false,
        ..drive.clutch.unwrap()
    });
    let mut road = Road::new(spec);
    let first = Controls {
        selector: Selector::Gear(1),
        engine_on: true,
        clutch: 1.0,
        ..Controls::default()
    };
    road.run(first, 1.0);
    road.run(
        Controls {
            clutch: 0.0,
            ..first
        },
        1.0,
    );
    println!("dumped clutch: {:?}", road.engine.mode);
    assert_eq!(road.engine.mode, EngineMode::Stalled);
    road.run(first, 0.5);
    assert_eq!(road.engine.mode, EngineMode::Stalled);
    road.step(Controls {
        engine_on: false,
        ..first
    });
    road.step(first);
    assert_eq!(road.engine.mode, EngineMode::Running);
}

#[test]
fn a_full_throttle_run_goes_up_through_the_gears_once_each() {
    let mut road = Road::new(sample::hatchback());
    let mut at = Vec::new();
    let mut hundred = None;
    let (mut before, mut last, mut jolt) = (0, 0.0, 0.0_f32);
    for _ in 0..(40.0 / STEP) as usize {
        road.step(going(1.0));
        if road.gear.gear != before {
            if before > 0 {
                at.push(to_rpm(last));
            }
            before = road.gear.gear;
        } else if road.gear.shifting == 0.0 && road.time > 1.0 {
            jolt = jolt.max((road.engine.speed - last).abs());
        }
        last = road.engine.speed;
        hundred = hundred.or((road.velocity() > 100.0 / 3.6).then_some(road.time));
    }
    println!(
        "gears {:?}, shifted up at {at:.0?} rpm, 0-100 km/h {hundred:?} s, {:.1} m/s after 40 s",
        road.shifts,
        road.velocity()
    );
    assert_eq!(road.shifts, [1, 2, 3, 4, 5][..road.shifts.len()]);
    assert!(road.shifts.len() >= 4);
    assert!(at.iter().all(|rpm| (5800.0..6700.0).contains(rpm)));
    let hundred = hundred.unwrap();
    assert!((8.0..15.0).contains(&hundred), "{hundred}");
    // The engine's speed changes smoothly while a gear is in: under 400 rpm a step.
    assert!(to_rpm(jolt) < 400.0, "{}", to_rpm(jolt));
}

#[test]
fn a_steady_throttle_does_not_hunt_between_gears() {
    for (slope, throttle) in [
        (0.0, 0.15),
        (0.0, 0.5),
        (0.0, 1.0),
        (0.05, 0.4),
        (0.1, 1.0),
        (0.2, 1.0),
        (0.33, 1.0),
    ] {
        let mut road = Road::new(sample::hatchback());
        road.slope = slope;
        road.run(going(throttle), 60.0);
        let early = road.shifts.len();
        road.run(going(throttle), 60.0);
        let late = road.shifts.len() - early;
        // A shift down again, after one up.
        let back = road
            .shifts
            .windows(2)
            .filter(|pair| pair[1] < pair[0])
            .count();
        println!(
            "slope {slope}, throttle {throttle}: {early} shifts in the first minute, {late} in the second, {back} of them down, {:.1} m/s in gear {}",
            road.velocity(),
            road.gear.gear
        );
        // A steady throttle on a steady road never goes back down.
        assert_eq!(back, 0, "slope {slope}, throttle {throttle}");
    }
}

/// The hatchback with `power` times the torque, after a minute up `slope` at
/// `throttle` and then another: the gear, and the shifts of the second.
fn climb(power: f32, slope: f32, throttle: f32) -> (i8, Vec<i8>, f32) {
    let mut spec = sample::hatchback();
    let drive = spec.drive.as_mut().unwrap();
    for point in &mut drive.engine.torque.0 {
        point[1] *= power;
    }
    drive.clutch.as_mut().unwrap().max_torque *= power;
    let mut road = Road::new(spec);
    road.slope = slope;
    road.run(going(throttle), 60.0);
    let early = road.shifts.len();
    road.run(going(throttle), 60.0);
    (
        road.gear.gear,
        road.shifts[early..].to_vec(),
        road.velocity(),
    )
}

#[test]
fn a_climb_the_next_gear_cannot_hold_is_taken_in_one_gear() {
    // By hand: 33 % asks 3.24 m/s^2, 2nd gives at most
    // 180 Nm * 8.61 * 0.92 / 0.31 / 1300 = 3.54, too little to spare.
    let (gear, shifts, speed) = climb(1.0, 0.33, 1.0);
    println!("33 %: gear {gear}, {speed:.1} m/s, shifts in the second minute {shifts:?}");
    assert_eq!(gear, 1);
    assert!(shifts.is_empty(), "{shifts:?}");

    let (strong, shifts, fast) = climb(2.0, 0.33, 1.0);
    println!("33 %, twice the torque: gear {strong}, {fast:.1} m/s, {shifts:?}");
    assert!(strong >= 3 && fast > 1.5 * speed);
    assert!(shifts.is_empty(), "{shifts:?}");
}

#[test]
fn a_downhill_run_does_not_stay_in_a_low_gear() {
    for throttle in [0.0, 0.3] {
        let (gear, shifts, speed) = climb(1.0, -0.15, throttle);
        println!("15 % down, throttle {throttle}: gear {gear} at {speed:.1} m/s, {shifts:?}");
        assert!(gear >= 4, "{gear}");
        assert!(shifts.is_empty(), "{shifts:?}");
    }
}

#[test]
fn a_kick_down_works_on_a_climb() {
    let mut road = Road::new(sample::hatchback());
    road.slope = 0.05;
    road.run(going(0.7), 15.0);
    road.run(going(0.25), 30.0);
    let cruising = road.gear.gear;
    let speed = road.velocity();
    road.run(going(1.0), 1.0);
    let kicked = road.gear.gear;
    road.run(going(1.0), 10.0);
    println!(
        "kick-down on 5 %: {cruising} to {kicked}, {speed:.1} to {:.1} m/s",
        road.velocity()
    );
    assert!(kicked < cruising);
    assert!(road.velocity() > speed + 5.0);
}

#[test]
fn lifting_shifts_up_flooring_it_kicks_down_and_stopping_ends_in_first() {
    let mut road = Road::new(sample::hatchback());
    road.run(going(0.5), 30.0);
    let cruising = road.gear.gear;
    road.run(going(1.0), 1.0);
    let kicked = road.gear.gear;
    road.run(going(0.0), 3.0);
    let lifted = road.gear.gear;
    let mut stop = going(0.0);
    stop.brake = 1.0;
    road.run(stop, 8.0);
    println!(
        "cruise {cruising}, floored {kicked}, lifted {lifted}, stopped {}, gears {:?}",
        road.gear.gear, road.shifts
    );
    assert!(kicked < cruising);
    assert!(lifted > kicked);
    assert_eq!(road.gear.gear, 1);
    assert!(road.velocity().abs() < 1.0e-3);
    assert_eq!(road.engine.mode, EngineMode::Running);
}

#[test]
fn reverse_waits_for_the_vehicle_to_stop() {
    let mut road = Road::new(sample::hatchback());
    road.run(going(0.6), 4.0);
    let back = Controls {
        selector: Selector::Reverse,
        ..going(0.0)
    };
    road.step(back);
    assert_eq!(road.gear.gear, 0);
    let mut stop = back;
    stop.brake = 1.0;
    road.run(stop, 6.0);
    assert_eq!(road.gear.gear, -1);
    road.run(
        Controls {
            throttle: 0.5,
            ..back
        },
        3.0,
    );
    println!("reversing at {:.2} m/s", road.velocity());
    assert!(road.velocity() < -2.0);
    assert_eq!(road.engine.mode, EngineMode::Running);
}

#[test]
fn an_electric_motor_with_one_gear_starts_reverses_and_regenerates() {
    let mut spec = sample::hatchback();
    let drive = spec.drive.as_mut().unwrap();
    drive.clutch = None;
    drive.engine.idle = 0.0;
    drive.engine.stall = 0.0;
    drive.engine.limit = from_rpm(12_000.0);
    drive.engine.inertia = 0.05;
    drive.engine.torque = Curve(vec![
        [0.0, 250.0],
        [from_rpm(4000.0), 250.0],
        [from_rpm(12_000.0), 90.0],
    ]);
    drive.engine.drag = Curve::level(30.0);
    drive.gearbox.forward = vec![2.2];
    drive.gearbox.reverse = vec![2.2];
    let mut road = Road::new(spec);
    road.run(going(0.0), 2.0);
    assert_eq!(road.velocity(), 0.0, "a motor does not creep");
    road.run(going(1.0), 6.0);
    let fast = road.velocity();
    let motor = road.engine.speed;
    assert!(close(motor, road.speed * 2.2 * 4.1, 0.01));
    road.run(going(0.0), 2.0);
    let slowed = road.velocity();
    println!("electric: {fast:.1} m/s after 6 s, {slowed:.1} after 2 s of lifting");
    assert!(fast > 20.0 && slowed < fast - 1.5);
    let mut stop = going(0.0);
    stop.brake = 1.0;
    road.run(stop, 10.0);
    road.run(
        Controls {
            selector: Selector::Reverse,
            ..going(0.4)
        },
        3.0,
    );
    println!("electric reverse: {:.1} m/s", road.velocity());
    assert!(road.velocity() < -3.0);
    assert!(road.engine.speed >= 0.0);
    assert_eq!(road.engine.mode, EngineMode::Running);
}

#[test]
fn a_stiff_driveline_and_absurd_numbers_stay_finite() {
    let mut spec = sample::hatchback();
    let drive = spec.drive.as_mut().unwrap();
    drive.engine.inertia = 1.0e-9;
    drive.engine.torque = Curve::level(1.0e30);
    drive.clutch.as_mut().unwrap().max_torque = 1.0e30;
    drive.gearbox.forward = vec![1.0e6; 5];
    spec.axles[0].differential = Differential::Locked;
    let mut road = Road::new(spec);
    for step in 0..600 {
        let driven = road.step(going(if step % 90 < 45 { 1.0 } else { 0.0 }));
        assert!(road.speed.is_finite() && road.engine.speed.is_finite());
        assert!(driven.engine_torque.is_finite() && driven.throttle.is_finite());
    }
    let wheels = [
        side(f32::NAN, 0.0),
        side(1.0e38, 1.0e-30),
        side(0.0, 1.0),
        side(0.0, 1.0),
    ];
    let torques = once(&sample::hatchback(), 1, f32::MAX, f32::NAN, &wheels);
    assert!(
        torques.iter().all(|torque| torque.is_finite()),
        "{torques:?}"
    );
}

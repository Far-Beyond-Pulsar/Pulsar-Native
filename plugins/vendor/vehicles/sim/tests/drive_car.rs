//! The powertrain and the assists in a whole car on the bench: top speed,
//! ABS, traction control and two of the bench's tests.

use std::sync::Arc;

use glam::Vec3;
use vehicles_sim::bench::{run, Bench, Outcome, Test, Track};
use vehicles_sim::engine::from_rpm;
use vehicles_sim::spec::{Curve, VehicleSpec};
use vehicles_sim::{sample, Controls, Selector, Step, SurfaceIndex, VehicleState};

const G: f32 = 9.81;

fn bench(spec: VehicleSpec, track: Track) -> Bench {
    Bench::new(Arc::new(spec), track).unwrap()
}

fn drive(throttle: f32) -> Controls {
    Controls {
        throttle,
        selector: Selector::Drive,
        engine_on: true,
        ..Controls::default()
    }
}

/// The hatchback on ground of `grip`.
fn on(grip: f32) -> VehicleSpec {
    let mut spec = sample::hatchback();
    for wheel in &mut spec.wheels {
        wheel.tire.surfaces[0].grip = grip;
    }
    spec
}

#[test]
fn top_speed_is_where_power_meets_drag() {
    // 100 kW at any engine speed it runs at, 90 % of it to the wheels,
    // CdA 0.65, rolling 0.013, 1500 kg: 90 kW = (0.398 v^2 + 191 N) v gives
    // v = 58.3 m/s.
    let mut spec = sample::hatchback();
    spec.body.mass = 1500.0;
    for wheel in &mut spec.wheels {
        wheel.suspension.sprung_mass *= 1500.0 / 1300.0;
        wheel.suspension.preload *= 1500.0 / 1300.0;
        wheel.suspension.stiffness *= 1500.0 / 1300.0;
    }
    let drive_spec = spec.drive.as_mut().unwrap();
    drive_spec.gearbox.efficiency = 0.9;
    let power = [
        3000.0, 3500.0, 4000.0, 4500.0, 5000.0, 5500.0, 6000.0, 6500.0, 7000.0,
    ];
    drive_spec.engine.torque = Curve(
        power
            .map(|rpm| [from_rpm(rpm), 100_000.0 / from_rpm(rpm)])
            .to_vec(),
    );
    let mut bench = bench(spec.clone(), Track::LEVEL);
    let start = 45.0;
    let mut state = VehicleState::rolling(&spec, start);
    state.engine = vehicles_sim::state::EngineState {
        mode: vehicles_sim::state::EngineMode::Running,
        speed: from_rpm(4000.0),
    };
    assert!(bench.vehicle().restore(&state));
    bench.linear = Vec3::NEG_Z * start;
    let step = Step::default();
    for _ in 0..(90 * 60) {
        bench.step(&drive(1.0), &step);
    }
    let speed = bench.linear.length();
    println!("top speed {speed:.2} m/s, by hand 58.3");
    assert!((speed - 58.3).abs() < 0.02 * 58.3, "{speed}");
}

/// Braking from 80 km/h: the distance, and the least a wheel turned of the
/// speed over the ground while the car did more than 5 m/s.
fn brake(spec: VehicleSpec, hz: f32) -> (f32, f32) {
    let speed = 80.0 / 3.6;
    let radius = spec.wheels[0].radius;
    let mut bench = bench(spec.clone(), Track::LEVEL);
    assert!(bench
        .vehicle()
        .restore(&VehicleState::rolling(&spec, speed)));
    bench.linear = Vec3::NEG_Z * speed;
    let at = bench.position;
    let step = Step {
        seconds: 1.0 / hz,
        ..Step::default()
    };
    let pedal = Controls {
        brake: 1.0,
        ..Controls::default()
    };
    let mut least = 1.0_f32;
    for i in 0..(30.0 * hz) as usize {
        let out = bench.step(&pedal, &step);
        let now = out.readout.forward_speed;
        if now > 5.0 && i as f32 > 0.3 * hz {
            for wheel in &out.readouts {
                least = least.min(wheel.speed * radius / now);
            }
        }
        if bench.linear.length() < 0.1 {
            break;
        }
    }
    ((bench.position - at).length(), least)
}

#[test]
fn abs_keeps_the_wheels_turning_on_dry_wet_and_ice() {
    for grip in [1.0, 0.6, 0.12] {
        let mut spec = on(grip);
        let (locked, stood) = brake(spec.clone(), 60.0);
        spec.assists.abs = true;
        let (held, least) = brake(spec.clone(), 60.0);
        let (slow_rate, _) = brake(spec, 30.0);
        let ideal = (80.0_f32 / 3.6).powi(2) / (2.0 * G * grip);
        println!(
            "grip {grip}: ideal {ideal:.1} m, locked {locked:.1}, ABS {held:.1} ({slow_rate:.1} at 30 Hz), slowest wheel {:.0} %",
            least * 100.0
        );
        assert!(stood < 0.05);
        // Brief dips on ice, never a stop; hardly any with grip.
        assert!(least > if grip > 0.5 { 0.7 } else { 0.05 }, "{least}");
        // Pedal, pitch and tire build-up are a larger share of a short stop
        // than of the 100 km/h one the plan bounds (handling.rs).
        assert!(
            held < 1.15 * ideal && held < 0.93 * locked,
            "{held} {ideal}"
        );
        assert!((slow_rate - held).abs() < 0.04 * held);
    }
}

/// Full throttle from rest on `track` for 7 s: how far, and the widest swing
/// of a driven wheel's torque within half a second in one gear, after 1.5 s,
/// as a share of its mean then.
fn launch(spec: VehicleSpec, track: Track) -> (f32, f32) {
    let mut bench = bench(spec, track);
    let step = Step::default();
    let mut controls = Controls {
        brake: 1.0,
        ..Controls::default()
    };
    for _ in 0..60 {
        bench.step(&controls, &step);
    }
    controls = drive(1.0);
    controls.handbrake = 1.0;
    let start = bench.position;
    let mut torques = Vec::new();
    for i in 0..420 {
        if i == 48 {
            controls.handbrake = 0.0;
        }
        let out = bench.step(&controls, &step);
        torques.push((
            out.readout.gear,
            out.readout.shifting,
            out.readouts[0].drive_torque,
        ));
    }
    // A shift and the clutch closing after it are not traction control's.
    let changing = |i: usize| {
        torques[i - 30..=i]
            .iter()
            .any(|t| t.1 || t.0 != torques[i].0)
    };
    let mut swing = 0.0_f32;
    for first in 90..torques.len() - 30 {
        let window = &torques[first..first + 30];
        if (first..first + 30).all(|i| !changing(i)) {
            let low = window.iter().map(|t| t.2).fold(f32::INFINITY, f32::min);
            let high = window.iter().map(|t| t.2).fold(f32::NEG_INFINITY, f32::max);
            let mean = window.iter().map(|t| t.2).sum::<f32>() / window.len() as f32;
            swing = swing.max((high - low) / mean.abs().max(100.0));
        }
    }
    (bench.position.distance(start), swing)
}

#[test]
fn traction_control_beats_no_control_and_is_calm() {
    let climb = Track::Slope {
        distance: -20.0,
        slope: 0.35_f32.atan(),
    };
    for (name, grip, track) in [
        ("dry", 1.0, Track::LEVEL),
        ("wet", 0.45, Track::LEVEL),
        ("35 % hill", 1.0, climb),
    ] {
        let mut spec = on(grip);
        let (without, rough) = launch(spec.clone(), track);
        spec.assists.traction_control = true;
        let (with, swing) = launch(spec, track);
        println!(
            "{name}: {without:.1} m without, {with:.1} m with; torque swing {:.0} % without, {:.0} % with",
            rough * 100.0,
            swing * 100.0
        );
        assert!(with > 0.98 * without, "{name}: {with} {without}");
        assert!(swing < 0.3_f32.max(rough + 0.05), "{name}: {swing} {rough}");
        if name != "dry" {
            assert!(with > 1.1 * without, "{name}: {with} {without}");
        }
    }
}

#[test]
fn the_launch_and_hill_tests_drive_off() {
    let spec = Arc::new(sample::hatchback());
    let launch = run(spec.clone(), Test::Launch, SurfaceIndex::DEFAULT).unwrap();
    println!("{:?}", launch.outcome);
    let Outcome::Launch { seconds, speed } = launch.outcome else {
        panic!("not a launch");
    };
    // 100 kW on 1300 kg.
    let seconds = seconds.unwrap();
    assert!((8.0..13.0).contains(&seconds), "{seconds}");
    assert!(speed > 100.0 / 3.6);
    let hill = run(spec, Test::Hill, SurfaceIndex::DEFAULT).unwrap();
    println!("{:?}", hill.outcome);
    let Outcome::Hill { climbed, stalled } = hill.outcome else {
        panic!("not a hill");
    };
    assert!(!stalled && climbed > 5.0, "{climbed}");
}

/// The climb, as the sine of its angle, at which 2nd gear just holds the speed
/// 1st shifts up at. By hand: 6200 rpm in 1st is 13.63 m/s, 3616 rpm in 2nd,
/// where the engine gives 173.4 Nm: 4431 N at the road, 3.41 m/s^2 on 1300 kg,
/// less 0.06 of air and 0.13 of rolling.
const SECOND_HOLDS: f32 = 3.22 / G;

/// Full throttle from rest up a climb of `sine`, with grip enough that no
/// wheel spins: the gear after 20 s, and the gears it changed to in the 60 s
/// after.
fn climbing(sine: f32) -> (i8, Vec<i8>, f32) {
    let track = Track::Slope {
        distance: -20.0,
        slope: sine.asin(),
    };
    let mut bench = bench(on(3.0), track);
    let step = Step::default();
    let mut controls = drive(1.0);
    controls.handbrake = 1.0;
    for i in 0..(20 * 60) {
        if i == 48 {
            controls.handbrake = 0.0;
        }
        bench.step(&controls, &step);
    }
    let settled = bench.vehicle().output().readout.gear;
    let mut gear = settled;
    let mut changes = Vec::new();
    for _ in 0..(60 * 60) {
        let now = bench.step(&controls, &step).readout.gear;
        if now != gear {
            gear = now;
            changes.push(now);
        }
    }
    (settled, changes, bench.linear.length())
}

#[test]
fn a_climb_around_the_next_gears_limit_is_taken_without_hunting() {
    // The box asks for 0.25 m/s^2 to spare: its own limit is 0.303.
    for (sine, gear) in [
        (SECOND_HOLDS - 0.05, 2),
        (SECOND_HOLDS - 0.035, 0),
        (SECOND_HOLDS - 0.025, 0),
        (SECOND_HOLDS - 0.015, 0),
        (SECOND_HOLDS, 1),
        (SECOND_HOLDS + 0.015, 1),
        (SECOND_HOLDS + 0.04, 1),
    ] {
        let (settled, changes, speed) = climbing(sine);
        println!(
            "climb {:.1} % (2nd holds up to {:.1} %): gear {settled} at {speed:.1} m/s, then {changes:?}",
            sine.asin().tan() * 100.0,
            SECOND_HOLDS.asin().tan() * 100.0
        );
        assert!(changes.is_empty(), "{sine}: {changes:?}");
        // Right at the box's limit either gear is right.
        assert!(gear == 0 || settled == gear, "{sine}: {settled}");
    }
}

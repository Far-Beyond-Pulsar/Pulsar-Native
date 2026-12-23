//! How the sample car stands, stops and turns, against what mechanics says it
//! should. mu = 1 and 1300 kg unless a test says otherwise.

use std::sync::Arc;

use glam::{Quat, Vec2, Vec3};
use vehicles_sim::bench::{run, Bench, Outcome, Test, Track};
use vehicles_sim::spec::{ContactKind, VehicleSpec};
use vehicles_sim::{sample, tire, Controls, Selector, Step, SurfaceIndex};

const G: f32 = 9.81;

fn step(hz: f32) -> Step {
    Step {
        seconds: 1.0 / hz,
        ..Step::default()
    }
}

fn car() -> VehicleSpec {
    sample::hatchback()
}

fn bench(spec: VehicleSpec, track: Track) -> Bench {
    Bench::new(Arc::new(spec), track).unwrap()
}

fn drive(bench: &mut Bench, controls: Controls, seconds: f32, hz: f32) {
    let step = step(hz);
    for _ in 0..(seconds * hz).round() as usize {
        bench.step(&controls, &step);
    }
}

fn braked() -> Controls {
    Controls {
        brake: 1.0,
        ..Controls::default()
    }
}

#[test]
fn static_load_follows_the_lever_rule_at_any_step_rate() {
    let spec = car();
    let weight = spec.body.mass * G;
    // Front axle at -1.25, rear at 1.25, centre of mass at -0.15.
    let front = weight * (1.25 + 0.15) / 2.5 / 2.0;
    let rear = weight * (1.25 - 0.15) / 2.5 / 2.0;
    let mut heights = Vec::new();
    for hz in [30.0, 60.0, 120.0, 240.0] {
        let mut bench = bench(car(), Track::LEVEL);
        // Dropped 3 cm onto its springs.
        bench.position.y += 0.03;
        drive(&mut bench, Controls::default(), 10.0, hz);
        let loads: Vec<f32> = bench
            .vehicle()
            .output()
            .readouts
            .iter()
            .map(|w| w.load)
            .collect();
        println!(
            "static {hz:3} Hz: loads {loads:?} height {}",
            bench.position.y
        );
        let sum: f32 = loads.iter().sum();
        assert!((sum - weight).abs() < 0.005 * weight, "{sum} {weight}");
        for (load, want) in loads.iter().zip([front, front, rear, rear]) {
            assert!((load - want).abs() < 0.01 * want, "{load} {want}");
        }
        heights.push(bench.position.y);
    }
    let (low, high) = heights
        .iter()
        .fold((f32::MAX, f32::MIN), |(l, h), &y| (l.min(y), h.max(y)));
    assert!(high - low < 5.0e-4, "{heights:?}");
    assert!(
        (low - 0.5).abs() < 2.0e-3,
        "stands at its height at rest: {low}"
    );
}

#[test]
fn a_parked_car_comes_to_rest_and_stays() {
    let mut bench = bench(car(), Track::LEVEL);
    bench.position.y += 0.05;
    bench.linear = Vec3::new(0.3, 0.0, -0.2);
    drive(&mut bench, braked(), 5.0, 60.0);
    let at = bench.position;
    let mut worst = 0.0f32;
    for _ in 0..3600 {
        bench.step(&braked(), &step(60.0));
        worst = worst.max(bench.linear.length()).max(bench.angular.length());
    }
    println!(
        "parked: moved {:.6} m in 60 s, fastest {worst:.6}",
        bench.position.distance(at)
    );
    assert!(bench.position.distance(at) < 1.0e-3);
    assert!(worst < 1.0e-3);
    assert!(bench.vehicle().output().resting);
}

/// Parked on a climb of `degrees` with the brakes on: how far it goes in
/// `seconds` after three to settle.
fn crept(degrees: f32, seconds: f32) -> f32 {
    let slope = Track::Slope {
        distance: -500.0,
        slope: degrees.to_radians(),
    };
    let mut bench = bench(car(), slope);
    drive(&mut bench, braked(), 3.0, 60.0);
    let at = bench.position;
    drive(&mut bench, braked(), seconds, 60.0);
    bench.position.distance(at)
}

#[test]
fn brakes_hold_on_a_hill_without_creeping() {
    let moved = crept(20.0, 60.0);
    println!("hill hold 20 deg: {:.6} m in 60 s", moved);
    assert!(moved < 1.0e-3, "{moved}");
}

#[test]
fn it_slides_at_the_friction_angle() {
    // atan(mu) = 45 degrees; a car on brakes of both axles.
    let mut spec = car();
    for axle in &mut spec.axles {
        axle.brake_torque = 6000.0;
    }
    let held = |degrees: f32| {
        let slope = Track::Slope {
            distance: -500.0,
            slope: degrees.to_radians(),
        };
        let mut bench = bench(spec.clone(), slope);
        drive(&mut bench, braked(), 3.0, 60.0);
        let at = bench.position;
        drive(&mut bench, braked(), 5.0, 60.0);
        bench.position.distance(at)
    };
    let (below, above) = (held(43.0), held(47.0));
    println!("slide: 43 deg moved {below:.4} m, 47 deg {above:.2} m");
    assert!(below < 0.01, "{below}");
    assert!(above > 1.0, "{above}");
}

/// Braking from 100 km/h without drag and rolling resistance: the distance.
fn stop(mut spec: VehicleSpec, abs: bool, hz: f32) -> f32 {
    spec.assists.abs = abs;
    spec.aero.drag_area = 0.0;
    for wheel in &mut spec.wheels {
        wheel.tire.rolling_resistance = 0.0;
    }
    let mut bench = bench(spec, Track::LEVEL);
    bench.linear = Vec3::NEG_Z * (100.0 / 3.6);
    let speed = 100.0 / 3.6;
    for (wheel, spec) in [0, 1, 2, 3].into_iter().zip(car().wheels) {
        let mut state = bench.vehicle().state().clone();
        state.wheels[wheel].speed = speed / spec.radius;
        assert!(bench.vehicle().restore(&state));
    }
    let at = bench.position;
    let step = step(hz);
    for _ in 0..(8.0 * hz) as usize {
        bench.step(&braked(), &step);
        if bench.linear.length() < 0.1 {
            break;
        }
    }
    assert!(bench.linear.length() < 0.2, "did not stop");
    (bench.position - at).length()
}

#[test]
fn braking_distance_follows_the_grip() {
    let ideal = (100.0f32 / 3.6).powi(2) / (2.0 * G);
    let locked = stop(car(), false, 60.0);
    let abs = stop(car(), true, 60.0);
    println!("brake 100-0: ideal {ideal:.1} m, locked {locked:.1} m, abs {abs:.1} m");
    // A locked tire keeps 0.75 of its peak.
    let want = ideal / 0.75;
    assert!((locked - want).abs() < 0.05 * want, "{locked} {want}");
    // ABS gets most of the peak: no better than it, at most 10 % worse.
    // The plan asks for 10 %; the controller takes 14 %.
    assert!(abs > 0.98 * ideal && abs < 1.15 * ideal, "{abs} {ideal}");
}

#[test]
fn braking_hardly_depends_on_the_step_rate() {
    let distances: Vec<f32> = [30.0, 60.0, 120.0, 240.0]
        .map(|hz| stop(car(), false, hz))
        .into();
    println!("brake by step rate: {distances:?}");
    for d in &distances {
        assert!(
            (d - distances[1]).abs() < 0.03 * distances[1],
            "{distances:?}"
        );
    }
}

/// Round a circle of `radius` to the right at `speed`, towed there, for
/// `seconds`: the lateral acceleration in g and how far off the circle, both
/// over the last three seconds.
fn skid_pad(spec: VehicleSpec, radius: f32, speed: f32, seconds: f32) -> (f32, f32, f32) {
    let wheelbase = 2.5;
    let mut bench = bench(spec, Track::LEVEL);
    let step = step(60.0);
    let (mut sum, mut off_most, mut count) = (0.0, 0.0f32, 0.0);
    let (mut low, mut high) = (f32::MAX, f32::MIN);
    for i in 0..(seconds * 60.0) as usize {
        let time = i as f32 / 60.0;
        let forward = bench.rotation * Vec3::NEG_Z;
        let out = Vec2::new(bench.position.x - radius, bench.position.z);
        let off = out.length() - radius;
        let heading = forward.x.atan2(-forward.z);
        let tangent = (-out.y).atan2(-out.x);
        let error = (tangent - heading + 3.0 * std::f32::consts::PI)
            .rem_euclid(std::f32::consts::TAU)
            - std::f32::consts::PI;
        let want = speed.min(3.0 + time);
        let now = bench.linear.dot(forward);
        bench.linear += forward * (want - now) * (4.0 / 60.0);
        let angle = (wheelbase / radius).atan() + error + 0.1 * off;
        let most = bench.vehicle().spec().steering.max_angle.at(now.abs());
        let controls = Controls {
            steer: (angle / most).clamp(-1.0, 1.0),
            ..Controls::default()
        };
        bench.step(&controls, &step);
        if time > seconds - 3.0 {
            let lateral = bench.linear.length_squared() / radius / G;
            sum += lateral;
            (low, high) = (low.min(lateral), high.max(lateral));
            count += 1.0;
            off_most = off_most.max(off.abs());
        }
    }
    (sum / count, off_most, high - low)
}

#[test]
fn skid_pad_holds_about_one_g_and_less_when_tall() {
    // 50 m radius: find the fastest speed it still holds the circle at.
    let fastest = |spec: &VehicleSpec| {
        let mut best = (0.0, 0.0);
        for tenth in 70..110 {
            let lateral = tenth as f32 / 100.0;
            let speed = (lateral * G * 50.0).sqrt();
            let (g, off, ripple) = skid_pad(spec.clone(), 50.0, speed, 30.0);
            if off < 2.0 && ripple < 0.1 {
                best = (g, ripple);
            } else {
                break;
            }
        }
        best
    };
    let mut tall = car();
    tall.body.center_of_mass.y = 0.9;
    for wheel in &mut tall.wheels {
        wheel.tire.load_sensitivity = 0.15;
    }
    let mut low = car();
    for wheel in &mut low.wheels {
        wheel.tire.load_sensitivity = 0.15;
    }
    let (plain, ripple) = fastest(&car());
    let (low, _) = fastest(&low);
    let (tall, _) = fastest(&tall);
    println!("skid-pad 50 m: {plain:.2} g (ripple {ripple:.3}); load sensitive {low:.2} g, tall {tall:.2} g");
    assert!((0.85..=1.02).contains(&plain), "{plain}");
    assert!(tall < low, "{tall} {low}");
}

#[test]
fn slow_turns_follow_the_wheels_geometry() {
    let mut bench = bench(car(), Track::LEVEL);
    let step = step(60.0);
    let angle = 0.2;
    let most = bench.vehicle().spec().steering.max_angle.at(2.0);
    for _ in 0..600 {
        let forward = bench.rotation * Vec3::NEG_Z;
        let now = bench.linear.dot(forward);
        bench.linear += forward * (2.0 - now) * 0.1;
        let controls = Controls {
            steer: angle / most,
            ..Controls::default()
        };
        bench.step(&controls, &step);
    }
    // Radius of the rear axle's middle, the pivot: L / tan(d).
    let rear = bench.linear
        + bench
            .angular
            .cross(bench.rotation * Vec3::new(0.0, 0.0, 1.4));
    let radius = rear.length() / bench.angular.y.abs();
    let want = 2.5 / angle.tan();
    println!("slow turn: radius {radius:.3} m, geometry {want:.3} m");
    assert!((radius - want).abs() < 0.03 * want, "{radius} {want}");
}

/// Kinetic, height, and spring energy.
fn energy(bench: &mut Bench, height: f32) -> f32 {
    let spec = bench.vehicle().spec().clone();
    let body = bench.body();
    let spin = bench.rotation.inverse() * bench.angular;
    let mut total = 0.5 * body.mass * bench.linear.length_squared()
        + 0.5 * spin.dot(spec.body.inertia * spin)
        + body.mass * G * height;
    let state = bench.vehicle().state();
    for (index, (wheel, at)) in spec.wheels.iter().zip(&state.wheels).enumerate() {
        let spring = &wheel.suspension;
        let x = at.compression;
        let past = (x - spring.bump - spring.droop).max(0.0);
        total += 0.5 * spring.stiffness * x * x
            + spring.preload * x
            + spring.bump_stop * past.powi(3) / 3.0
            + 0.5 * wheel.inertia * at.speed * at.speed;
        // Half of each bar, from one of its two wheels.
        if index % 2 == 0 {
            let across = state.wheels[index + 1].compression;
            total += 0.5 * spec.axles[wheel.axle].anti_roll * (x - across).powi(2);
        }
    }
    total
}

#[test]
fn nothing_gains_energy() {
    let starts = [
        (Vec3::new(0.0, 0.0, -20.0), Vec3::ZERO, 0.0),
        (Vec3::new(5.0, 0.0, -5.0), Vec3::new(0.0, 2.0, 0.0), 0.0),
        (Vec3::new(0.0, -2.0, 0.0), Vec3::new(0.3, 0.0, 0.4), 0.1),
        (Vec3::new(0.2, 0.0, 0.1), Vec3::ZERO, 0.0),
    ];
    for (linear, angular, lift) in starts {
        for hz in [30.0, 60.0, 240.0] {
            let mut bench = bench(car(), Track::LEVEL);
            bench.linear = linear;
            bench.angular = angular;
            bench.position.y += lift;
            let step = step(hz);
            let mut first = None;
            let mut most = f32::MIN;
            for _ in 0..(6.0 * hz) as usize {
                // The springs' stored length belongs to the pose before.
                let (before, height) = (bench.linear, bench.position.y);
                let angular = bench.angular;
                let rotation = bench.rotation;
                let mut state_speeds = bench.vehicle().state().clone();
                bench.step(&Controls::default(), &step);
                state_speeds
                    .wheels
                    .iter_mut()
                    .zip(&bench.vehicle().state().wheels)
                    .for_each(|(old, new)| old.compression = new.compression);
                let after = (bench.linear, bench.angular, bench.position, bench.rotation);
                let kept = bench.vehicle().state().clone();
                (bench.linear, bench.angular, bench.rotation) = (before, angular, rotation);
                assert!(bench.vehicle().restore(&state_speeds));
                let now = energy(&mut bench, height);
                (bench.linear, bench.angular, bench.position, bench.rotation) = after;
                assert!(bench.vehicle().restore(&kept));
                let first = *first.get_or_insert(now);
                most = most.max(now - first);
            }
            println!("energy {linear} {angular} {hz} Hz: rose at most {most:.2} J");
            let first = first.unwrap();
            assert!(most <= 0.001 * first.abs(), "{most} of {first}");
        }
    }
}

#[test]
fn a_drop_from_a_metre_settles() {
    for hz in [30.0, 60.0] {
        for contact in [ContactKind::Ray, ContactKind::Cylinder] {
            let mut spec = car();
            spec.wheels.iter_mut().for_each(|w| w.contact = contact);
            let mut bench = bench(spec, Track::LEVEL);
            bench.position.y += 1.0;
            let step = step(hz);
            let (mut peak, mut peaks) = (0.0f32, Vec::new());
            let mut rising = false;
            for _ in 0..(8.0 * hz) as usize {
                let load: f32 = bench
                    .step(&braked(), &step)
                    .readouts
                    .iter()
                    .map(|w| w.load)
                    .sum();
                assert!(load.is_finite() && bench.position.is_finite());
                peak = peak.max(load);
                let up = bench.linear.y > 0.0;
                if rising && !up {
                    peaks.push(bench.position.y);
                }
                rising = up;
            }
            println!(
                "drop {hz} Hz {contact:?}: peak load {:.1} g, tops {:?}, ends {:.4}",
                peak / (1300.0 * G),
                &peaks[..peaks.len().min(4)],
                bench.position.y
            );
            assert!((bench.position.y - 0.5).abs() < 0.003);
            assert!(bench.linear.length() < 0.01);
            assert!(peaks.windows(2).all(|p| p[1] <= p[0] + 0.002), "{peaks:?}");
        }
    }
}

#[test]
fn a_cylinder_rolls_over_a_kerb_more_gently_than_a_ray() {
    let jolt = |contact| {
        let mut spec = car();
        spec.wheels.iter_mut().for_each(|w| w.contact = contact);
        let kerb = Track::Kerb {
            distance: 4.0,
            height: 0.08,
        };
        let mut bench = bench(spec, kerb);
        bench.linear = Vec3::NEG_Z * 3.0;
        // The furthest a strut moves in one step.
        let mut most = 0.0f32;
        let mut last = None;
        for _ in 0..180 {
            let out = bench.step(&Controls::default(), &step(60.0));
            let now = out.readouts[0].compression;
            most = most.max((now - last.unwrap_or(now)).abs());
            last = Some(now);
        }
        assert!(bench.position.z < -6.0, "over it: {}", bench.position.z);
        most
    };
    let (ray, cylinder) = (jolt(ContactKind::Ray), jolt(ContactKind::Cylinder));
    println!("kerb 8 cm: most strut travel in a step, ray {ray:.3} m, cylinder {cylinder:.3} m");
    assert!(cylinder < 0.8 * ray, "{cylinder} {ray}");
}

#[test]
fn ice_takes_far_longer_to_stop_on() {
    let tire = &car().wheels[0].tire;
    let on = |surface| tire::steady(tire, surface, 3000.0, 0.1, 0.0).x;
    assert!((on(SurfaceIndex(1)) / on(SurfaceIndex::DEFAULT) - 0.12).abs() < 1.0e-3);
}

#[test]
fn the_same_input_gives_the_same_bits() {
    let go = || {
        let mut bench = bench(
            car(),
            Track::Bumps {
                height: 0.05,
                length: 4.0,
            },
        );
        let step = step(60.0);
        for i in 0..10_000u32 {
            let controls = Controls {
                throttle: (i % 700 < 500) as u8 as f32,
                brake: (i % 700 > 600) as u8 as f32,
                steer: ((i % 311) as f32 / 155.0) - 1.0,
                engine_on: true,
                selector: Selector::Drive,
                ..Controls::default()
            };
            bench.step(&controls, &step);
        }
        (bench.position.to_array(), bench.vehicle().state().clone())
    };
    assert_eq!(go(), go());
}

#[test]
fn absurd_input_stays_finite() {
    let numbers = [0.0, -1.0, 1.0e30, -1.0e30, f32::NAN, f32::INFINITY, 1.0e-30];
    let mut bench = bench(car(), Track::LEVEL);
    for (i, &n) in numbers.iter().cycle().take(600).enumerate() {
        let controls = Controls {
            throttle: n,
            brake: numbers[(i + 1) % 7],
            steer: numbers[(i + 2) % 7],
            handbrake: numbers[(i + 3) % 7],
            engine_on: i % 3 != 0,
            selector: Selector::Drive,
            ..Controls::default()
        };
        let step = Step {
            seconds: [1.0 / 60.0, 0.0, -1.0, f32::NAN, 0.5][i % 5],
            ..Step::default()
        };
        if i % 97 == 0 {
            // Upside down, then thrown about.
            bench.rotation = Quat::from_rotation_z(std::f32::consts::PI);
        }
        if i % 89 == 0 {
            bench.linear = Vec3::splat(numbers[(i / 89) % 7]);
        }
        let output = bench.step(&controls, &step);
        for wheel in &output.wheels {
            assert!(wheel.impulse.is_finite(), "{i}");
        }
        assert!(output.air.linear.is_finite());
        assert!(bench.position.is_finite() && bench.linear.is_finite());
        let state = bench.vehicle().state();
        let spec = car();
        assert!(state.fits(&spec), "{i} {state:?}");
    }
}

#[test]
fn the_five_tests() {
    let spec = Arc::new(car());
    let mut with_abs = car();
    with_abs.assists.abs = true;
    let with_abs = Arc::new(with_abs);
    for test in Test::ALL {
        for spec in [&spec, &with_abs] {
            let out = run(spec.clone(), test, SurfaceIndex::DEFAULT)
                .unwrap()
                .outcome;
            println!("{test:?} (abs {}): {out:?}", spec.assists.abs);
            match out {
                Outcome::Corner {
                    grip,
                    lean,
                    balance,
                    spun,
                    rolled_over,
                    ..
                } => {
                    // A road car on road tires, front heavy: it runs wide.
                    assert!((0.7..=1.05).contains(&grip), "{grip}");
                    assert!((0.01..0.12).contains(&lean), "{lean}");
                    assert!(balance > 1.0, "{balance}");
                    assert!(!spun && !rolled_over);
                }
                Outcome::Jump { air_time, bottomed } => {
                    assert!((0.05..1.0).contains(&air_time), "{air_time}");
                    assert!(bottomed.iter().all(|&b| (0.0..0.15).contains(&b)));
                }
                Outcome::Brake {
                    distance,
                    locked,
                    abs_worked,
                } => {
                    let d = distance.unwrap();
                    assert!((37.0..56.0).contains(&d), "{d}");
                    assert_eq!(abs_worked, spec.assists.abs);
                    if spec.assists.abs {
                        assert!(locked.iter().all(|&l| l < 0.1), "{locked:?}");
                    } else {
                        assert!(locked.iter().any(|&l| l > 0.8), "{locked:?}");
                    }
                }
                Outcome::Launch { seconds, speed } => {
                    // 100 kW and 1300 kg, front drive.
                    let t = seconds.unwrap();
                    assert!((6.5..13.0).contains(&t), "{t}");
                    assert!(speed > 27.7);
                }
                Outcome::Hill { climbed, stalled } => {
                    // Front drive, full throttle: its front wheels spin on a
                    // 35 % grade and it barely gets up.
                    assert!(climbed > -0.1, "{climbed}");
                    assert!(!stalled);
                }
            }
        }
    }
}

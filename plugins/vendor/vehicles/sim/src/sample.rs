//! A vehicle to test with. Its numbers are round and belong to no real one;
//! the vehicles a project starts with are files.

use glam::Vec3;

use crate::engine::from_rpm;
use crate::spec::*;

/// A small front-drive car: 1300 kg, 100 kW, five gears, open
/// differentials, no assists. Wheel order: front left, front right, rear left,
/// rear right.
///
/// Surfaces: `default` and `ice` (grip 0.12).
pub fn hatchback() -> VehicleSpec {
    let mass = 1300.0;
    let center = Vec3::new(0.0, 0.5, -0.15);
    let (front, rear, half_track) = (-1.25, 1.25, 0.75);
    // Which axle carries how much, by the lever rule.
    let front_share = (rear - center.z) / (rear - front);
    let wheel = |axle: usize, x: f32| {
        let (z, share) = [(front, front_share), (rear, 1.0 - front_share)][axle];
        WheelSpec {
            axle,
            mount: Vec3::new(x, 0.31, z),
            radius: 0.31,
            width: 0.2,
            inertia: 1.0,
            contact: ContactKind::Ray,
            suspension: spring(mass * share * 0.5, 1.5),
            tire: tire(),
        }
    };
    let axle = |steer: f32, brake_torque: f32, handbrake_torque: f32| AxleSpec {
        steer,
        brake_torque,
        handbrake_torque,
        drive_share: steer,
        differential: Differential::Open,
        anti_roll: 12_000.0,
    };
    VehicleSpec {
        body: BodySpec {
            mass,
            center_of_mass: center,
            inertia: Vec3::new(1800.0, 2000.0, 450.0),
        },
        axles: vec![axle(1.0, 1800.0, 0.0), axle(0.0, 1100.0, 1300.0)],
        wheels: vec![
            wheel(0, -half_track),
            wheel(0, half_track),
            wheel(1, -half_track),
            wheel(1, half_track),
        ],
        drive: Some(DriveSpec {
            engine: EngineSpec {
                torque: rpm_curve(&[
                    [1000.0, 110.0],
                    [2500.0, 165.0],
                    [4500.0, 180.0],
                    [6000.0, 160.0],
                    [6800.0, 120.0],
                ]),
                drag: rpm_curve(&[[0.0, 12.0], [7000.0, 68.0]]),
                inertia: 0.18,
                idle: from_rpm(850.0),
                limit: from_rpm(6600.0),
                stall: from_rpm(500.0),
            },
            clutch: Some(ClutchSpec {
                max_torque: 320.0,
                engage_time: 0.35,
                automatic: true,
            }),
            gearbox: GearboxSpec {
                forward: vec![3.6, 2.1, 1.4, 1.03, 0.82],
                reverse: vec![3.3],
                final_ratio: 4.1,
                efficiency: 0.92,
                shift_time: 0.25,
                hold_time: 0.6,
                eco_speed: from_rpm(2400.0),
                power_speed: from_rpm(6200.0),
            },
            center_differential: Differential::Open,
        }),
        steering: SteeringSpec {
            max_angle: Curve(vec![[0.0, 0.61], [30.0, 0.21], [60.0, 0.087]]),
            rate: 3.1,
            ackermann: 1.0,
            counter_steer: 0.0,
            pivot: rear,
        },
        assists: AssistSpec::default(),
        aero: AeroSpec {
            drag_area: 0.65,
            center,
            downforce: Vec::new(),
        },
        surfaces: SurfaceNames(vec!["default".into(), "ice".into()]),
    }
}

/// A spring that carries `sprung_mass` at rest and swings `frequency` times a
/// second.
fn spring(sprung_mass: f32, frequency: f32) -> SuspensionSpec {
    let swing = std::f32::consts::TAU * frequency;
    let stiffness = sprung_mass * swing * swing;
    let critical = 2.0 * (stiffness * sprung_mass).sqrt();
    let droop = 0.11;
    SuspensionSpec {
        up: Vec3::Y,
        bump: 0.09,
        droop,
        stiffness,
        preload: sprung_mass * 9.81 - stiffness * droop,
        bump_damping: 0.3 * critical,
        rebound_damping: 0.4 * critical,
        bump_stop: 4.0e6,
        sprung_mass,
    }
}

fn tire() -> TireSpec {
    TireSpec {
        grip: [1.0, 1.0],
        peak_slip: 0.1,
        peak_angle: 8.0_f32.to_radians(),
        slide: 0.75,
        load_sensitivity: 0.0,
        reference_load: 3200.0,
        relaxation: 0.3,
        rolling_resistance: 0.013,
        surfaces: vec![
            SurfaceGrip::default(),
            SurfaceGrip {
                grip: 0.12,
                ..SurfaceGrip::default()
            },
        ],
    }
}

fn rpm_curve(points: &[[f32; 2]]) -> Curve {
    Curve(
        points
            .iter()
            .map(|&[rpm, torque]| [from_rpm(rpm), torque])
            .collect(),
    )
}

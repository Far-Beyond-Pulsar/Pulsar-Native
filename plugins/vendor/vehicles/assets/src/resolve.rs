//! A `.vehicle` and the files it names made into what the simulation takes.
//!
//! The same files give the same result: nothing here draws random numbers or
//! iterates a hash map.

use std::collections::BTreeSet;
use std::sync::Arc;

use glam::{EulerRot, Mat3, Quat, Vec3};
use vehicles_sim::spec::*;

use crate::document::{Document, Finding, LoadError, Reference, Repair};
use crate::engine::{EngineFile, EngineKind, ShiftMode};
use crate::resolved::*;
use crate::units::{from_degrees, from_rpm};
use crate::vehicle::*;
use crate::wheel::{Contact, SurfaceData, WheelFile};

const GRAVITY: f32 = 9.81;

/// What a project knows about the references in a vehicle's files.
pub trait Files {
    /// The project-relative path of what `reference` names.
    fn path(&self, reference: &Reference) -> Option<String>;
    /// The text of the file at a project-relative path.
    fn text(&self, path: &str) -> Option<String>;
}

/// Files that stand in for the ones the vehicle names (a component's
/// `engine_asset` and `wheel_asset`).
#[derive(Clone, Debug, Default)]
pub struct Overrides {
    pub engine: Option<Reference>,
    pub wheel: Option<Reference>,
}

#[derive(Debug, thiserror::Error)]
pub enum ResolveError {
    #[error("the vehicle has no wheels: add an axle with wheels")]
    NoWheels,
    #[error("{at} names no wheel file: pick a .vwheel for it")]
    NoWheel { at: String },
    #[error("{at}: the file \"{name}\" is not in the project: pick another one")]
    Missing { at: String, name: String },
    #[error("{at}: {error}")]
    Unreadable { at: String, error: LoadError },
    #[error("the vehicle cannot be simulated: {0}")]
    Spec(#[from] SpecError),
}

/// A resolved vehicle and what had to be changed or left out to make it.
#[derive(Clone, Debug)]
pub struct Resolved {
    pub vehicle: ResolvedVehicle,
    /// Values that could not be used, by file (`""`: the vehicle's own).
    pub repairs: Vec<(String, Repair)>,
    /// What is named and could not be had; the vehicle does without.
    pub missing: Vec<Finding>,
}

fn load<T: Document>(
    files: &dyn Files,
    reference: &Reference,
    at: &str,
) -> Result<(String, T), ResolveError> {
    let missing = || ResolveError::Missing {
        at: at.into(),
        name: reference.names().last().cloned().unwrap_or_default(),
    };
    let path = files.path(reference).ok_or_else(missing)?;
    let text = files.text(&path).ok_or_else(missing)?;
    let file = T::load(&text).map_err(|error| ResolveError::Unreadable {
        at: at.into(),
        error,
    })?;
    Ok((path, file))
}

/// The wheels of each axle that has any, front to back and left to right, as
/// the simulation numbers them.
pub(crate) fn layout(file: &VehicleFile) -> Vec<(usize, Vec<usize>)> {
    let mut axles: Vec<_> = file
        .axles
        .iter()
        .enumerate()
        .filter(|(_, axle)| !axle.wheels.is_empty())
        .map(|(a, axle)| {
            let mut places: Vec<_> = (0..axle.wheels.len()).collect();
            places.sort_by(|&x, &y| axle.wheels[x].mount[0].total_cmp(&axle.wheels[y].mount[0]));
            (a, places)
        })
        .collect();
    let z = |a: usize| {
        let wheels = &file.axles[a].wheels;
        wheels.iter().map(|w| w.mount[2]).sum::<f64>() / wheels.len() as f64
    };
    axles.sort_by(|a, b| z(a.0).total_cmp(&z(b.0)));
    axles
}

/// The mass each wheel at `mounts` carries at rest: the smallest loads, linear
/// over the ground, that hold `mass` at `center`. Negative: the wheel would
/// have to pull, so the vehicle tips.
pub(crate) fn static_masses(mounts: &[Vec3], center: Vec3, mass: f32) -> Vec<f32> {
    let basis: Vec<[f64; 3]> = mounts
        .iter()
        .map(|m| [1.0, f64::from(m.z - center.z), f64::from(m.x - center.x)])
        .collect();
    let mut a = [[0.0f64; 4]; 3];
    for phi in &basis {
        for r in 0..3 {
            for c in 0..3 {
                a[r][c] += phi[r] * phi[c];
            }
        }
    }
    a[0][3] = f64::from(mass);
    let mut used = [false; 3];
    for col in 0..3 {
        // All wheels in one line leave a direction nothing can balance.
        if a[col][col] < 1.0e-6 {
            continue;
        }
        used[col] = true;
        for row in 0..3 {
            if row != col {
                let factor = a[row][col] / a[col][col];
                for c in 0..4 {
                    a[row][c] -= factor * a[col][c];
                }
            }
        }
    }
    let lambda: [f64; 3] = std::array::from_fn(|i| if used[i] { a[i][3] / a[i][i] } else { 0.0 });
    basis
        .iter()
        .map(|phi| (0..3).map(|i| lambda[i] * phi[i]).sum::<f64>() as f32)
        .collect()
}

fn vec3(v: [f64; 3]) -> Vec3 {
    Vec3::new(v[0] as f32, v[1] as f32, v[2] as f32)
}

pub(crate) fn body_shape(data: &ShapeData) -> Option<BodyShape> {
    let [x, y, z] = data.rotation.unwrap_or_default().map(from_degrees);
    let kind = match data.kind {
        ShapeKind::Box => BodyShapeKind::Box {
            size: vec3(data.size.unwrap_or([1.0; 3])),
        },
        ShapeKind::Sphere => BodyShapeKind::Sphere {
            radius: data.radius.unwrap_or(0.5) as f32,
        },
        ShapeKind::Capsule => BodyShapeKind::Capsule {
            radius: data.radius.unwrap_or(0.5) as f32,
            height: data.height.unwrap_or(0.0) as f32,
        },
        ShapeKind::Other(_) => return None,
    };
    Some(BodyShape {
        kind,
        center: vec3(data.center),
        rotation: Quat::from_euler(EulerRot::XYZ, x, y, z),
    })
}

/// The inertia about the centre of mass of `mass` spread over `shapes` by
/// volume, about the body axes; without shapes, over a box as wide and long as
/// the wheels stand.
fn inertia(mass: f32, center: Vec3, shapes: &[BodyShape], mounts: &[Vec3]) -> Vec3 {
    let around_wheels;
    let shapes = if shapes.is_empty() {
        let first = mounts.first().copied().unwrap_or_default();
        let (low, high) = mounts
            .iter()
            .fold((first, first), |(l, h), m| (l.min(*m), h.max(*m)));
        let size = (high - low).max(Vec3::new(1.0, 0.8, 1.0));
        around_wheels = [BodyShape {
            kind: BodyShapeKind::Box { size },
            center,
            rotation: Quat::IDENTITY,
        }];
        &around_wheels[..]
    } else {
        shapes
    };
    let volume = |kind: BodyShapeKind| match kind {
        BodyShapeKind::Box { size } => size.x * size.y * size.z,
        BodyShapeKind::Sphere { radius } => 4.19 * radius.powi(3),
        BodyShapeKind::Capsule { radius, height } => {
            std::f32::consts::PI * radius * radius * (height + 4.0 / 3.0 * radius)
        }
    };
    let total: f32 = shapes.iter().map(|s| volume(s.kind)).sum();
    let mut sum = Vec3::ZERO;
    for shape in shapes {
        let part = mass * volume(shape.kind) / total;
        let own = match shape.kind {
            BodyShapeKind::Box { size } => {
                let s = size * size;
                Vec3::new(s.y + s.z, s.x + s.z, s.x + s.y) * (part / 12.0)
            }
            BodyShapeKind::Sphere { radius } => Vec3::splat(0.4 * part * radius * radius),
            // As a cylinder of its whole length: close enough for a body.
            BodyShapeKind::Capsule { radius, height } => {
                let whole = height + 2.0 * radius;
                let across = part * (3.0 * radius * radius + whole * whole) / 12.0;
                Vec3::new(across, 0.5 * part * radius * radius, across)
            }
        };
        let turn = Mat3::from_quat(shape.rotation);
        let turned = turn * Mat3::from_diagonal(own) * turn.transpose();
        let d = shape.center - center;
        let d2 = d * d;
        sum += Vec3::new(turned.x_axis.x, turned.y_axis.y, turned.z_axis.z)
            + Vec3::new(d2.y + d2.z, d2.x + d2.z, d2.x + d2.y) * part;
    }
    sum
}

fn differential(data: &DifferentialData) -> Differential {
    match data.kind {
        DifferentialKind::LimitedSlip => Differential::LimitedSlip {
            preload: data.preload as f32,
            power: data.power as f32,
            coast: data.coast as f32,
        },
        DifferentialKind::Locked => Differential::Locked,
        DifferentialKind::Open | DifferentialKind::None | DifferentialKind::Other(_) => {
            Differential::Open
        }
    }
}

/// Each listed axle's share of the engine's torque.
fn shares(file: &VehicleFile, axles: &[(usize, Vec<usize>)]) -> Vec<f32> {
    let driven = axles.iter().filter(|(a, _)| file.axles[*a].driven).count();
    let split = file.center_differential.split as f32;
    let mut first = true;
    axles
        .iter()
        .map(|(a, _)| {
            if !file.axles[*a].driven {
                return 0.0;
            }
            let front = std::mem::replace(&mut first, false);
            match (split > 0.0 && driven > 1, front) {
                (false, _) => 1.0 / driven as f32,
                (true, true) => split,
                (true, false) => (1.0 - split) / (driven - 1) as f32,
            }
        })
        .collect()
}

fn surface(data: &SurfaceData) -> SurfaceGrip {
    SurfaceGrip {
        grip: data.grip as f32,
        rolling: data.rolling as f32,
        drag: data.drag as f32,
    }
}

fn tire(wheel: &WheelFile, names: &SurfaceNames) -> TireSpec {
    let data = &wheel.tire;
    let other = wheel
        .surfaces
        .get("default")
        .map(surface)
        .unwrap_or_default();
    TireSpec {
        grip: data.grip.map(|g| g as f32),
        peak_slip: data.peak_slip as f32,
        peak_angle: from_degrees(data.peak_angle),
        slide: data.slide as f32,
        load_sensitivity: data.load_sensitivity as f32,
        reference_load: data.reference_load as f32,
        relaxation: data.relaxation as f32,
        rolling_resistance: data.rolling_resistance as f32,
        surfaces: names
            .0
            .iter()
            .map(|name| wheel.surfaces.get(name).map_or(other, surface))
            .collect(),
    }
}

fn drive(engine: &EngineFile, final_drive: f64, center: &DifferentialData) -> DriveSpec {
    let gears = &engine.gearbox;
    let electric = engine.kind == EngineKind::Electric;
    let rpm_curve = |points: &[[f64; 2]]| {
        Curve(
            points
                .iter()
                .map(|p| [from_rpm(p[0]), p[1] as f32])
                .collect(),
        )
    };
    let [fixed, per_rpm] = engine.drag;
    let top = engine.red_line * 1.2;
    let clutch = engine.clutch.clone().unwrap_or_default();
    DriveSpec {
        engine: EngineSpec {
            torque: rpm_curve(&engine.torque),
            drag: rpm_curve(&[[0.0, fixed], [top, fixed + per_rpm * top]]),
            inertia: engine.inertia as f32,
            idle: if electric { 0.0 } else { from_rpm(engine.idle) },
            limit: from_rpm(engine.red_line),
            stall: if electric {
                0.0
            } else {
                from_rpm(engine.stall)
            },
        },
        clutch: (!electric).then(|| ClutchSpec {
            max_torque: clutch.torque as f32,
            engage_time: clutch.engage_time as f32,
            automatic: gears.mode != ShiftMode::Manual,
        }),
        gearbox: GearboxSpec {
            forward: gears.ratios.iter().map(|g| *g as f32).collect(),
            reverse: gears.reverse.iter().map(|g| *g as f32).collect(),
            final_ratio: final_drive as f32,
            efficiency: gears.efficiency as f32,
            shift_time: gears.shift_time as f32,
            hold_time: gears.hold_time as f32,
            eco_speed: from_rpm(gears.eco_rpm),
            power_speed: from_rpm(gears.power_rpm),
        },
        center_differential: differential(center),
    }
}

/// The wheel file of each listed axle.
pub(crate) type Wheels = Vec<WheelFile>;

/// Makes the vehicle `file` describes. A missing engine leaves it rolling
/// without one; a missing wheel stops it.
pub fn resolve(
    file: &VehicleFile,
    files: &dyn Files,
    overrides: &Overrides,
) -> Result<Resolved, ResolveError> {
    let mut file = file.clone();
    let mut repairs: Vec<_> = file
        .repair()
        .into_iter()
        .map(|r| (String::new(), r))
        .collect();
    let mut missing = Vec::new();
    let axles = layout(&file);
    if axles.is_empty() {
        return Err(ResolveError::NoWheels);
    }

    let mut wheels = Wheels::new();
    for (a, _) in &axles {
        let at = format!("axles[{a}].wheel");
        let reference = overrides.wheel.as_ref().unwrap_or(&file.axles[*a].wheel);
        if reference.is_empty() {
            return Err(ResolveError::NoWheel { at });
        }
        let (path, mut wheel) = load::<WheelFile>(files, reference, &at)?;
        repairs.extend(wheel.repair().into_iter().map(|r| (path.clone(), r)));
        wheels.push(wheel);
    }

    let mut engine = None;
    let chosen = overrides.engine.as_ref().or(file.engine.as_ref());
    if let Some(reference) = chosen.filter(|r| !r.is_empty()) {
        match load::<EngineFile>(files, reference, "engine") {
            Ok((path, mut found)) => {
                repairs.extend(found.repair().into_iter().map(|r| (path.clone(), r)));
                engine = Some(found);
            }
            Err(error) => missing.push(Finding::error(
                "engine",
                error.to_string(),
                "pick another engine; until then the vehicle rolls but does not drive",
            )),
        }
    }

    let mut mesh_path = |at: String, reference: Option<&Reference>| match reference {
        Some(reference) if !reference.is_empty() => files.path(reference).unwrap_or_else(|| {
            missing.push(Finding::warning(
                at,
                format!("the mesh {:?} is not in the project", reference.names()),
                "pick another mesh",
            ));
            String::new()
        }),
        _ => String::new(),
    };
    let mesh = mesh_path("mesh".into(), file.mesh.as_ref());
    let wheel_meshes: Vec<_> = axles
        .iter()
        .zip(&wheels)
        .map(|((a, _), wheel)| mesh_path(format!("axles[{a}].wheel.mesh"), wheel.mesh.as_ref()))
        .collect();

    let surface_names: BTreeSet<&str> = wheels
        .iter()
        .flat_map(|w| w.surfaces.keys().map(String::as_str))
        .filter(|name| *name != "default")
        .collect();
    let surfaces = SurfaceNames(
        std::iter::once("default")
            .chain(surface_names)
            .map(String::from)
            .collect(),
    );

    let mounts: Vec<Vec3> = axles
        .iter()
        .flat_map(|(a, places)| places.iter().map(|&w| vec3(file.axles[*a].wheels[w].mount)))
        .collect();
    let mass = file.mass as f32;
    let center = vec3(file.center_of_mass);
    let loads = static_masses(&mounts, center, mass);
    let shapes: Vec<_> = file.shapes.iter().filter_map(body_shape).collect();
    let computed = inertia(mass, center, &shapes, &mounts);
    let given = vec3(file.inertia);
    let inertia = Vec3::from_array(std::array::from_fn(|i| {
        if given[i] > 0.0 {
            given[i]
        } else {
            computed[i]
        }
    }));

    let drive_shares = if engine.is_some() {
        shares(&file, &axles)
    } else {
        vec![0.0; axles.len()]
    };
    let driven = drive_shares.iter().any(|s| *s > 0.0);
    let mut spec_axles = Vec::new();
    let mut spec_wheels = Vec::new();
    let mut looks = Vec::new();
    for (index, (a, places)) in axles.iter().enumerate() {
        let axle = &file.axles[*a];
        let wheel = &wheels[index];
        let on = places.len() as f32;
        let spring = &axle.suspension;
        spec_axles.push(AxleSpec {
            steer: axle.steer as f32,
            brake_torque: (file.brakes.max_torque * axle.brake) as f32 / on,
            handbrake_torque: (file.brakes.handbrake_torque * axle.handbrake) as f32 / on,
            drive_share: drive_shares[index],
            differential: differential(&axle.differential),
            anti_roll: spring.anti_roll as f32,
        });
        for &w in places {
            let place = &axle.wheels[w];
            // A wheel that would have to pull carries next to nothing; the
            // finding says why.
            let sprung = loads[spec_wheels.len()].max(0.01 * mass / mounts.len() as f32);
            let swing = std::f32::consts::TAU * spring.frequency as f32;
            let stiffness = sprung * swing * swing;
            let critical = 2.0 * (stiffness * sprung).sqrt();
            let droop = spring.travel.droop as f32;
            spec_wheels.push(WheelSpec {
                axle: index,
                mount: vec3(place.mount),
                radius: wheel.radius as f32,
                width: wheel.width as f32,
                inertia: wheel.spin_inertia() as f32,
                contact: match wheel.contact {
                    Contact::Ray => ContactKind::Ray,
                    Contact::Cylinder | Contact::Other(_) => ContactKind::Cylinder,
                },
                suspension: SuspensionSpec {
                    up: Vec3::Y,
                    bump: spring.travel.bump as f32,
                    droop,
                    stiffness,
                    preload: sprung * GRAVITY - stiffness * droop,
                    bump_damping: spring.damping[0] as f32 * critical,
                    rebound_damping: spring.damping[1] as f32 * critical,
                    bump_stop: 100.0 * stiffness,
                    sprung_mass: sprung,
                },
                tire: tire(wheel, &surfaces),
            });
            let name = if place.name.is_empty() {
                format!("W{}", looks.len() + 1)
            } else {
                place.name.clone()
            };
            let part = place.part.as_ref();
            let part = match (
                part.and_then(|p| p.bone.clone()),
                part.and_then(|p| p.object.clone()),
            ) {
                (Some(bone), _) => WheelPart::Bone(bone),
                (None, Some(object)) => WheelPart::Object(object),
                (None, None) => WheelPart::Object(format!("Wheel_{name}")),
            };
            looks.push(WheelLook {
                name,
                part,
                mesh: wheel_meshes[index].clone(),
            });
        }
    }

    // The axis it turns about when slow: between the axles that do not steer.
    let z_of = |steered: bool| {
        let z: Vec<f32> = spec_wheels
            .iter()
            .filter(|w| steered || spec_axles[w.axle].steer == 0.0)
            .map(|w| w.mount.z)
            .collect();
        (!z.is_empty()).then(|| z.iter().sum::<f32>() / z.len() as f32)
    };
    let pivot = z_of(false).or_else(|| z_of(true)).unwrap_or(0.0);

    let end_z = |index: usize| {
        spec_wheels
            .iter()
            .find(|w| w.axle == index)
            .map_or(0.0, |w| w.mount.z)
    };
    let downforce = file
        .aero
        .lift_area
        .iter()
        .zip([end_z(0), end_z(spec_axles.len() - 1)])
        .filter(|(area, _)| **area != 0.0)
        .map(|(&area, z)| Downforce {
            at: Vec3::new(0.0, file.aero.center[1] as f32, z),
            area: area as f32,
        })
        .collect();

    let steering = &file.steering;
    let spec = VehicleSpec {
        body: BodySpec {
            mass,
            center_of_mass: center,
            inertia,
        },
        drive: engine
            .as_ref()
            .filter(|_| driven)
            .map(|e| drive(e, file.final_drive, &file.center_differential)),
        axles: spec_axles,
        wheels: spec_wheels,
        steering: SteeringSpec {
            max_angle: Curve(
                steering
                    .max_angle
                    .iter()
                    .map(|p| [p[0] as f32, from_degrees(p[1])])
                    .collect(),
            ),
            rate: from_degrees(steering.rate),
            ackermann: steering.ackermann as f32,
            counter_steer: steering.counter_steer as f32,
            pivot,
        },
        assists: AssistSpec {
            abs: file.brakes.abs,
            traction_control: file.brakes.traction_control,
            auto_hold: file.brakes.auto_hold,
        },
        aero: AeroSpec {
            drag_area: file.aero.drag_area as f32,
            center: vec3(file.aero.center),
            downforce,
        },
        surfaces,
    };
    spec.check()?;

    let engine_sound = engine
        .as_ref()
        .and_then(|e| e.sound.as_ref())
        .filter(|s| !s.sound_asset.is_empty());
    let skid = wheels
        .iter()
        .map(|w| &w.tire.skid_asset)
        .find(|s| !s.is_empty());
    let vehicle = ResolvedVehicle {
        spec: Arc::new(spec),
        mesh,
        shapes,
        layer: file.layer.clone(),
        wheels: looks,
        shifting: match engine.as_ref().map(|e| &e.gearbox.mode) {
            Some(ShiftMode::Manual) => Shifting::Manual,
            Some(ShiftMode::Sequential) => Shifting::Sequential,
            _ => Shifting::Automatic,
        },
        engine_sound: engine_sound.map(|s| EngineSound {
            sound: s.sound_asset.clone(),
            recorded_speed: from_rpm(s.rpm),
            volume: Curve(
                s.volume
                    .iter()
                    .map(|p| [p[0] as f32, p[1] as f32])
                    .collect(),
            ),
        }),
        cues: Cues {
            shift: engine
                .as_ref()
                .map(|e| e.gearbox.shift_asset.clone())
                .unwrap_or_default(),
            skid: skid.cloned().unwrap_or_default(),
            impact: file.impact_asset.clone(),
        },
        seats: file
            .seats
            .iter()
            .map(|s| Seat {
                name: s.name.clone(),
                at: vec3(s.at),
                exit: vec3(s.exit),
            })
            .collect(),
    };
    Ok(Resolved {
        vehicle,
        repairs,
        missing,
    })
}

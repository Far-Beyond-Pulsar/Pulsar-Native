//! What is wrong with a vehicle, judged with the files it names.

use crate::document::Document;
use crate::document::{broken, Finding, Severity};
use crate::engine::EngineFile;
use crate::resolve::{body_shape, layout, resolve, static_masses, Files, Overrides, ResolveError};
use crate::resolved::{BodyShape, BodyShapeKind};
use crate::units::millimetres;
use crate::vehicle::VehicleFile;
use crate::wheel::WheelFile;

/// Every finding about `file` and the wheels and engine it names, worst
/// first. A file it names is reported at the reference, with its own findings.
pub fn validate_vehicle(file: &VehicleFile, files: &dyn Files) -> Vec<Finding> {
    let mut found: Vec<_> = broken(file.clone().repair()).collect();
    found.extend(file.unknown_words());
    let mut fixed = file.clone();
    fixed.repair();
    let axles = layout(&fixed);

    // What the named files say about themselves.
    let mut named: Vec<(String, Vec<Finding>)> = Vec::new();
    let read = |reference: &crate::document::Reference| {
        files.path(reference).and_then(|path| files.text(&path))
    };
    let mut wheels: Vec<(usize, WheelFile)> = Vec::new();
    for (a, _) in &axles {
        if let Some(wheel) = read(&fixed.axles[*a].wheel).and_then(|t| WheelFile::load(&t).ok()) {
            named.push((format!("axles[{a}].wheel"), wheel.validate()));
            wheels.push((*a, wheel));
        }
    }
    let engine = fixed
        .engine
        .as_ref()
        .and_then(read)
        .and_then(|t| EngineFile::load(&t).ok());
    if let Some(engine) = &engine {
        named.push(("engine".into(), engine.validate()));
    }
    for (at, findings) in named {
        found.extend(findings.into_iter().map(|f| Finding {
            at: format!("{at} > {}", f.at),
            ..f
        }));
    }

    for (a, axle) in fixed.axles.iter().enumerate() {
        if axle.wheels.is_empty() {
            found.push(Finding::warning(
                format!("axles[{a}].wheels"),
                format!("the axle \"{}\" has no wheels and does nothing", axle.name),
                "add its wheels or remove the axle",
            ));
        }
    }
    match resolve(file, files, &Overrides::default()) {
        Ok(resolved) => found.extend(resolved.missing),
        Err(error) => {
            let (at, fix) = match &error {
                ResolveError::NoWheels => ("axles".to_string(), "add an axle with wheels"),
                ResolveError::NoWheel { at } | ResolveError::Missing { at, .. } => {
                    (at.clone(), "pick a wheel file")
                }
                ResolveError::Unreadable { at, .. } => (at.clone(), "fix or replace that file"),
                ResolveError::Spec(_) => (String::new(), "correct the value named"),
            };
            found.push(Finding::error(at, error.to_string(), fix));
        }
    }

    let places: Vec<_> = axles
        .iter()
        .flat_map(|(a, places)| places.iter().map(|&w| (*a, w)))
        .collect();
    let wheel_of = |a: usize| wheels.iter().find(|(i, _)| *i == a).map(|(_, w)| w);
    let mount = |(a, w): (usize, usize)| fixed.axles[a].wheels[w].mount;
    let at = |(a, w): (usize, usize)| format!("axles[{a}].wheels[{w}]");

    // Names scripts and poses go by.
    let mut names: Vec<(&str, usize)> = Vec::new();
    let mut parts: Vec<(&str, usize)> = Vec::new();
    for (i, &(a, w)) in places.iter().enumerate() {
        let place = &fixed.axles[a].wheels[w];
        if !place.name.is_empty() {
            if names.iter().any(|(n, _)| *n == place.name) {
                found.push(Finding::error(
                    at((a, w)) + ".name",
                    format!("two wheels are called \"{}\"", place.name),
                    "give each wheel its own name",
                ));
            }
            names.push((&place.name, i));
        }
        let part = place
            .part
            .as_ref()
            .and_then(|p| p.bone.as_deref().or(p.object.as_deref()));
        if let Some(part) = part {
            if parts.iter().any(|(p, _)| *p == part) {
                found.push(Finding::error(
                    at((a, w)) + ".part",
                    format!("two wheels move the part \"{part}\""),
                    "give each wheel its own object or bone",
                ));
            }
            parts.push((part, i));
        }
    }

    for (i, &first) in places.iter().enumerate() {
        for &second in &places[i + 1..] {
            let (Some(r1), Some(r2)) = (wheel_of(first.0), wheel_of(second.0)) else {
                continue;
            };
            let (m, n) = (mount(first), mount(second));
            let apart = (m[1] - n[1]).hypot(m[2] - n[2]);
            if (m[0] - n[0]).abs() < (r1.width + r2.width) / 2.0
                && apart < (r1.radius + r2.radius) * 0.98
            {
                found.push(Finding::warning(
                    at(second) + ".mount",
                    format!("this wheel and {} are inside each other", at(first)),
                    format!(
                        "move them at least {:.0} mm apart",
                        millimetres(r1.radius + r2.radius)
                    ),
                ));
            }
        }
    }

    if places.is_empty() {
        return sorted(found);
    }
    let center = fixed.center_of_mass;
    let mounts: Vec<_> = places
        .iter()
        .map(|&p| {
            let m = mount(p);
            glam::Vec3::new(m[0] as f32, m[1] as f32, m[2] as f32)
        })
        .collect();
    let loads = static_masses(
        &mounts,
        glam::Vec3::new(center[0] as f32, center[1] as f32, center[2] as f32),
        fixed.mass as f32,
    );
    let (zmin, zmax) = mounts
        .iter()
        .fold((f32::MAX, f32::MIN), |(l, h), m| (l.min(m.z), h.max(m.z)));
    let outside = (center[2] as f32) < zmin || (center[2] as f32) > zmax;
    if outside || loads.iter().any(|l| *l <= 0.0) {
        found.push(Finding::error(
            "center_of_mass",
            "the centre of mass is not over the wheels, so the vehicle tips over",
            "move it between the front and rear wheels, and between left and right",
        ));
    }

    // A two-wheeler stands on nothing sideways.
    let narrow = mounts.iter().all(|m| (m.x - mounts[0].x).abs() < 0.05);
    if narrow {
        found.push(Finding::warning(
            "axles",
            "all wheels are in one line, so it falls over sideways",
            "put wheels left and right of the middle",
        ));
    }

    let ground = |p: (usize, usize)| wheel_of(p.0).map(|w| mount(p)[1] - w.radius);
    let lowest_ground = places
        .iter()
        .filter_map(|&p| ground(p))
        .fold(f64::MAX, f64::min);
    for (i, shape) in fixed.shapes.iter().enumerate() {
        if body_shape(shape).is_some_and(|s| f64::from(bottom(&s)) <= lowest_ground) {
            found.push(Finding::error(
                format!("shapes[{i}]"),
                "this shape reaches the ground the wheels stand on, so the body drags",
                format!(
                    "raise it above {:.0} mm (the bottom of the tires)",
                    millimetres(lowest_ground)
                ),
            ));
        }
    }

    for (a, _) in &axles {
        let axle = &fixed.axles[*a];
        // What a quarter of its own load more would compress it by.
        let swing = std::f64::consts::TAU * axle.suspension.frequency;
        let needed = 0.25 * 9.81 / (swing * swing);
        if axle.suspension.travel.bump < needed {
            found.push(Finding::warning(
                format!("axles[{a}].suspension.travel.bump"),
                "the wheels hit the bump stop as soon as the vehicle brakes or turns",
                format!(
                    "give at least {:.0} mm of bump travel, or raise the ride frequency",
                    millimetres(needed)
                ),
            ));
        }
    }

    let brakes = &fixed.brakes;
    let powered = fixed.engine.as_ref().is_some_and(|e| !e.is_empty());
    let share: f64 = axles.iter().map(|(a, _)| fixed.axles[*a].brake).sum();
    if powered && (brakes.max_torque == 0.0 || share == 0.0) {
        found.push(Finding::warning(
            "brakes.max_torque",
            "the vehicle has no brakes",
            "give it brake torque and give the axles a share of it",
        ));
    } else if share > 0.0 && (share - 1.0).abs() > 0.02 {
        found.push(Finding::warning(
            "axles.brake",
            format!("the axles' brake shares add up to {share:.2}, so the brake torque is not what it says"),
            "make the shares add up to 1",
        ));
    }

    let driven = axles.iter().any(|(a, _)| fixed.axles[*a].driven);
    if powered && !driven {
        found.push(Finding::warning(
            "axles",
            "it has an engine but no driven axle, so it does not move",
            "mark an axle as driven",
        ));
    } else if !powered && driven {
        found.push(Finding::warning(
            "engine",
            "an axle is driven but there is no engine, so it only rolls",
            "pick an engine, or mark no axle as driven",
        ));
    }

    // Rolls over before it slides: half the narrowest track under the height
    // of the mass is less than the sideways grip.
    let tracks = axles.iter().filter_map(|(a, places)| {
        let x = |&w: &usize| fixed.axles[*a].wheels[w].mount[0];
        let width = x(places.last()?) - x(places.first()?);
        (width > 0.05).then_some(width)
    });
    let track = tracks.fold(f64::MAX, f64::min);
    let height = center[1] - lowest_ground;
    let each = fixed.mass * 9.81 / places.len() as f64;
    let grip = wheels
        .iter()
        .map(|(_, w)| {
            let tire = &w.tire;
            let load = 1.0 - tire.load_sensitivity * (each / tire.reference_load - 1.0);
            tire.grip[1] * load.clamp(0.4, 1.3)
        })
        .fold(0.0, f64::max);
    if !narrow && track < f64::MAX && height > 0.0 && track / 2.0 / height < grip {
        found.push(Finding::warning(
            "center_of_mass",
            "on a high-grip surface it can roll over before it slides",
            format!(
                "lower the mass below {:.0} mm above the ground, widen the track or reduce cornering grip",
                millimetres(track / 2.0 / grip)
            ),
        ));
    }
    sorted(found)
}

fn sorted(mut found: Vec<Finding>) -> Vec<Finding> {
    found.sort_by_key(|f| match f.severity {
        Severity::Error => 0,
        Severity::Warning => 1,
    });
    found
}

/// The lowest point of a shape.
fn bottom(shape: &BodyShape) -> f32 {
    let turn = glam::Mat3::from_quat(shape.rotation);
    let reach = match shape.kind {
        BodyShapeKind::Box { size } => {
            let h = size * 0.5;
            turn.x_axis.y.abs() * h.x + turn.y_axis.y.abs() * h.y + turn.z_axis.y.abs() * h.z
        }
        BodyShapeKind::Sphere { radius } => radius,
        BodyShapeKind::Capsule { radius, height } => radius + turn.y_axis.y.abs() * height / 2.0,
    };
    shape.center.y - reach
}

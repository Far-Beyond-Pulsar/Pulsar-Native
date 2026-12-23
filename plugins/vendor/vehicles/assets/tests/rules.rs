//! Each rule of repair and validation.

mod common;

use common::*;
use vehicles_assets::*;

/// The findings of the hatchback changed by `change`.
fn vehicle(change: impl FnOnce(&mut VehicleFile)) -> Vec<Finding> {
    let mut file = hatch();
    change(&mut file);
    validate_vehicle(&file, &Project::default())
}

#[track_caller]
fn one(found: &[Finding], severity: Severity, at: &str, what: &str) {
    let hit = found.iter().any(|f| {
        f.severity == severity && f.at == at && f.what.contains(what) && !f.fix.is_empty()
    });
    assert!(hit, "no {severity:?} at {at} about {what:?} in {found:#?}");
}

use Severity::{Error, Warning};

#[test]
fn repair_keeps_nothing_quiet() {
    let mut file = hatch();
    file.mass = -5.0;
    file.axles[0].steer = 3.0;
    file.steering.max_angle = vec![[30.0, 12.0], [0.0, 36.0]];
    let changes = file.repair();
    let at: Vec<_> = changes.iter().map(|r| r.at.as_str()).collect();
    assert_eq!(at, ["mass", "axles[0].steer", "steering.max_angle"]);
    assert_eq!(
        (changes[0].was.as_str(), changes[0].now.as_str()),
        ("-5", "1300")
    );
    assert_eq!(file.axles[0].steer, 1.0);
    assert_eq!(file.steering.max_angle, [[0.0, 36.0], [30.0, 12.0]]);
    assert!(file.repair().is_empty());
}

#[test]
fn a_bad_value_is_found_and_resolving_copes() {
    let found = vehicle(|v| v.mass = 0.0);
    one(&found, Error, "mass", "cannot be used");

    let mut wheel = road();
    wheel.radius = -1.0;
    wheel.tire.slide = 2.0;
    one(&wheel.validate(), Error, "radius", "cannot be used");
    one(&wheel.validate(), Error, "tire.slide", "cannot be used");
    let project = Project::default().with(ROAD, &wheel);
    let got = resolve(&hatch(), &project, &Overrides::default()).unwrap();
    assert!(got
        .repairs
        .iter()
        .any(|(path, r)| path == ROAD && r.at == "radius"));
    one(
        &validate_vehicle(&hatch(), &project),
        Error,
        "axles[0].wheel > radius",
        "cannot be used",
    );

    let mut engine = petrol();
    engine.torque.clear();
    engine.gearbox.ratios.clear();
    one(&engine.validate(), Error, "torque", "empty");
    one(
        &engine.validate(),
        Error,
        "gearbox.ratios",
        "no forward gear",
    );
    let project = Project::default().with(PETROL, &engine);
    assert!(resolve(&hatch(), &project, &Overrides::default()).is_ok());
}

#[test]
fn unknown_words_are_named() {
    let found = vehicle(|v| v.shapes[0].kind = vehicle::ShapeKind::Other("torus".into()));
    one(&found, Warning, "shapes[0].kind", "torus");
    let found =
        vehicle(|v| v.axles[0].differential.kind = vehicle::DifferentialKind::Other("x".into()));
    one(&found, Warning, "axles[0].differential.kind", "\"x\"");
    let mut wheel = road();
    wheel.contact = wheel::Contact::Other("mesh".into());
    one(&wheel.validate(), Warning, "contact", "mesh");
    let mut engine = petrol();
    engine.kind = engine::EngineKind::Other("steam".into());
    engine.gearbox.mode = engine::ShiftMode::Other("magic".into());
    one(&engine.validate(), Warning, "kind", "steam");
    one(&engine.validate(), Warning, "gearbox.mode", "magic");
}

#[test]
fn wheel_without_grip() {
    let mut wheel = road();
    wheel.tire.grip = [0.0, 1.0];
    one(&wheel.validate(), Warning, "tire.grip", "no grip");
}

#[test]
fn engine_rules() {
    let changed = |change: fn(&mut EngineFile)| {
        let mut engine = petrol();
        change(&mut engine);
        engine.validate()
    };
    one(
        &changed(|e| e.torque = vec![[1000.0, 0.0]]),
        Error,
        "torque",
        "never pushes",
    );
    one(
        &changed(|e| e.gearbox.ratios = vec![3.0, 3.5]),
        Warning,
        "gearbox.ratios",
        "out of order",
    );
    one(&changed(|e| e.stall = 900.0), Error, "stall", "stalls");
    one(
        &changed(|e| e.clutch.as_mut().unwrap().torque = 100.0),
        Warning,
        "clutch.torque",
        "slips",
    );
    one(
        &changed(|e| e.gearbox.power_rpm = 9000.0),
        Warning,
        "gearbox.power_rpm",
        "never does",
    );
    one(
        &changed(|e| e.gearbox.eco_rpm = 100.0),
        Warning,
        "gearbox.eco_rpm",
        "not between",
    );
}

#[test]
fn layout_rules() {
    one(&vehicle(|v| v.axles.clear()), Error, "axles", "no wheels");
    one(
        &vehicle(|v| v.axles[1].wheels.clear()),
        Warning,
        "axles[1].wheels",
        "no wheels",
    );
    one(
        &vehicle(|v| v.axles[0].wheel = Reference::default()),
        Error,
        "axles[0].wheel",
        "no wheel file",
    );
    one(
        &vehicle(|v| v.engine = Some(Reference::new("", "gone"))),
        Error,
        "engine",
        "not in the project",
    );
    one(
        &vehicle(|v| v.mesh = Some(Reference::new("", "gone.mesh"))),
        Warning,
        "mesh",
        "not in the project",
    );
    one(
        &vehicle(|v| v.axles[0].wheels[1].name = "FL".into()),
        Error,
        "axles[0].wheels[1].name",
        "called",
    );
    let same = |v: &mut VehicleFile| v.axles[0].wheels[1].part = v.axles[0].wheels[0].part.clone();
    one(&vehicle(same), Error, "axles[0].wheels[1].part", "Wheel_FL");
    let close = |v: &mut VehicleFile| v.axles[1].wheels[0].mount[2] = -1.0;
    one(
        &vehicle(close),
        Warning,
        "axles[1].wheels[0].mount",
        "inside each other",
    );
}

#[test]
fn balance_rules() {
    one(
        &vehicle(|v| v.center_of_mass[2] = 2.0),
        Error,
        "center_of_mass",
        "not over the wheels",
    );
    one(
        &vehicle(|v| v.center_of_mass[1] = 1.2),
        Warning,
        "center_of_mass",
        "roll over",
    );
    let line = |v: &mut VehicleFile| {
        for axle in &mut v.axles {
            axle.wheels.truncate(1);
            axle.wheels[0].mount[0] = 0.0;
        }
    };
    one(&vehicle(line), Warning, "axles", "falls over");
    one(
        &vehicle(|v| v.shapes[0].center[1] = 0.4),
        Error,
        "shapes[0]",
        "drags",
    );
    let short = |v: &mut VehicleFile| v.axles[0].suspension.travel.bump = 0.01;
    one(
        &vehicle(short),
        Warning,
        "axles[0].suspension.travel.bump",
        "bump stop",
    );
}

#[test]
fn brake_and_drive_rules() {
    one(
        &vehicle(|v| v.brakes.max_torque = 0.0),
        Warning,
        "brakes.max_torque",
        "no brakes",
    );
    one(
        &vehicle(|v| v.axles[0].brake = 0.3),
        Warning,
        "axles.brake",
        "0.65",
    );
    one(
        &vehicle(|v| v.axles[0].driven = false),
        Warning,
        "axles",
        "no driven axle",
    );
    one(
        &vehicle(|v| v.engine = None),
        Warning,
        "engine",
        "no engine",
    );
    // A trailer is nothing to complain about.
    let trailer = vehicle(|v| {
        v.engine = None;
        v.axles[0].driven = false;
        v.brakes.max_torque = 0.0;
    });
    assert_eq!(trailer, []);
}

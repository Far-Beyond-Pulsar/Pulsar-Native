//! Reading and writing the files, and the examples.

mod common;

use common::*;
use serde_json::Value;
use vehicles_assets::resolved::{Shifting, WheelPart};
use vehicles_assets::*;

/// With `1.0` and `1` the same value.
fn value(text: &str) -> Value {
    fn plain(value: Value) -> Value {
        match value {
            Value::Number(n) if n.as_f64().is_some_and(|v| v.fract() == 0.0) => {
                (n.as_f64().unwrap() as i64).into()
            }
            Value::Array(items) => Value::Array(items.into_iter().map(plain).collect()),
            Value::Object(map) => {
                Value::Object(map.into_iter().map(|(k, v)| (k, plain(v))).collect())
            }
            other => other,
        }
    }
    plain(serde_json::from_str(text).unwrap())
}

/// Writes the examples in the form a save gives them. `WRITE_EXAMPLES=1`.
#[test]
fn examples_are_as_a_save_writes_them() {
    fn check<T: Document>(extension: &str) {
        let found = examples(extension);
        assert!(!found.is_empty());
        for path in found {
            let text = read(&path);
            let saved = T::load(&text).unwrap().save();
            assert_eq!(
                value(&saved),
                value(&text),
                "{path}: a save changes what it holds"
            );
            if std::env::var_os("WRITE_EXAMPLES").is_some() {
                std::fs::write(root().join(&path), &saved).unwrap();
            } else {
                assert_eq!(saved, text, "{path}");
            }
        }
    }
    check::<WheelFile>("vwheel");
    check::<EngineFile>("vengine");
    check::<VehicleFile>("vehicle");
}

#[test]
fn every_example_is_clean_and_resolves() {
    for path in examples("vwheel") {
        let wheel = WheelFile::load(&read(&path)).unwrap();
        assert_eq!(wheel.validate(), [], "{path}");
    }
    for path in examples("vengine") {
        let engine = EngineFile::load(&read(&path)).unwrap();
        assert_eq!(engine.validate(), [], "{path}");
    }
    let vehicles = examples("vehicle");
    assert_eq!(vehicles.len(), 5);
    let project = Project::default();
    for path in vehicles {
        let file = VehicleFile::load(&read(&path)).unwrap();
        assert_eq!(validate_vehicle(&file, &project), [], "{path}");
        let resolved = resolve(&file, &project, &Overrides::default()).unwrap();
        assert!(
            resolved.repairs.is_empty() && resolved.missing.is_empty(),
            "{path}"
        );
        let spec = &resolved.vehicle.spec;
        assert_eq!(spec.check(), Ok(()), "{path}");
        // Written out, a value that is not finite becomes `null`.
        let text = serde_json::to_string(&**spec).unwrap();
        assert!(
            !text.contains("null") || spec.drive.as_ref().is_some_and(|d| d.clutch.is_none()),
            "{path}: {text}"
        );
        assert!(spec.body.inertia.is_finite() && spec.body.inertia.min_element() > 0.0);
        let held: f32 = spec.wheels.iter().map(|w| w.suspension.sprung_mass).sum();
        assert!(
            (held - spec.body.mass).abs() < 0.001 * spec.body.mass,
            "{path}: {held}"
        );
        let moment: f32 = spec
            .wheels
            .iter()
            .map(|w| w.suspension.sprung_mass * w.mount.z)
            .sum();
        assert!(
            (moment / held - spec.body.center_of_mass.z).abs() < 1.0e-3,
            "{path}"
        );
        assert_eq!(resolved.vehicle.wheels.len(), spec.wheels.len());
        let again = resolve(&file, &project, &Overrides::default()).unwrap();
        assert_eq!(again.vehicle, resolved.vehicle, "{path}");
    }
}

#[test]
fn the_hatchback_is_what_its_files_say() {
    let project = Project::default();
    let got = resolve(&hatch(), &project, &Overrides::default())
        .unwrap()
        .vehicle;
    let spec = &got.spec;
    assert_eq!(spec.wheels.len(), 4);
    assert_eq!(got.wheels[0].name, "FL");
    assert_eq!(got.wheels[3].part, WheelPart::Object("Wheel_RR".into()));
    assert_eq!(got.shifting, Shifting::Automatic);
    assert_eq!(spec.axles[0].brake_torque, 4200.0 * 0.65 / 2.0);
    assert_eq!(spec.axles[1].handbrake_torque, 1200.0);
    assert_eq!(
        [spec.axles[0].drive_share, spec.axles[1].drive_share],
        [1.0, 0.0]
    );
    assert_eq!(spec.steering.pivot, 1.25);
    assert!((spec.wheels[0].tire.peak_angle - 8.0_f32.to_radians()).abs() < 1.0e-6);
    let drive = spec.drive.as_ref().unwrap();
    assert!((drive.engine.limit - 6500.0 * std::f32::consts::TAU / 60.0).abs() < 0.01);
    assert_eq!(spec.surfaces.0, ["default", "dirt", "grass", "ice", "sand"]);
    assert_eq!(spec.wheels[0].tire.surfaces[3].grip, 0.12);
    // At rest the spring carries the wheel's load.
    let s = &spec.wheels[0].suspension;
    assert!((s.preload + s.stiffness * s.droop - s.sprung_mass * 9.81).abs() < 0.1);
}

#[test]
fn drive_is_split_as_the_file_says_and_order_is_front_to_back() {
    let mut file = hatch();
    file.axles.reverse();
    for axle in &mut file.axles {
        axle.driven = true;
        axle.wheels.reverse();
    }
    file.center_differential.split = 0.3;
    let got = resolve(&file, &Project::default(), &Overrides::default())
        .unwrap()
        .vehicle;
    assert_eq!(got.wheels[0].name, "FL");
    assert_eq!(
        [got.spec.axles[0].drive_share, got.spec.axles[1].drive_share],
        [0.3, 0.7]
    );
}

#[test]
fn overrides_stand_in_for_the_files_named() {
    let mut wheel = road();
    wheel.radius = 0.4;
    let project = Project::default().with("mine.vwheel", &wheel);
    let overrides = Overrides {
        wheel: Some(Reference::new("", "mine.vwheel")),
        engine: Some(Reference::new(
            "",
            "examples/engines/electric_motor.vengine",
        )),
    };
    let got = resolve(&hatch(), &project, &overrides).unwrap().vehicle;
    assert_eq!(got.spec.wheels[0].radius, 0.4);
    assert!(got.spec.drive.as_ref().unwrap().clutch.is_none());
}

#[test]
fn a_missing_engine_leaves_it_rolling_and_a_missing_wheel_does_not() {
    let mut file = hatch();
    file.engine = Some(Reference::new("x", "gone.vengine"));
    let got = resolve(&file, &Project::default(), &Overrides::default()).unwrap();
    assert!(got.vehicle.spec.drive.is_none());
    assert_eq!(got.missing[0].at, "engine");
    file.axles[1].wheel = Reference::new("", "gone.vwheel");
    let error = resolve(&file, &Project::default(), &Overrides::default()).unwrap_err();
    assert!(matches!(error, ResolveError::Missing { .. }), "{error}");
}

#[test]
fn unknown_things_survive_a_save() {
    let text = r#"{
        "version": 1, "id": "v", "from_a_plugin": {"a": [1, 2.5]},
        "mass": 900, "center_of_mass": [0, 0.5, 0], "inertia": [0, 0, 0], "final_drive": 4,
        "layer": "Vehicle", "shapes": [{"kind": "torus", "center": [0, 1, 0], "tube": 0.2}],
        "engine": {"id": "e", "hint": "a.vengine", "variant": 2},
        "mesh": "0b0e8b1e-3b7a-4d0e-9b36-7d1c2a3b4c5d",
        "axles": [{"name": "a", "wheel": "w.vwheel", "steer": 0, "driven": false, "brake": 1, "handbrake": 0, "x": 1,
            "suspension": {"frequency": 1.5, "damping": [0.3, 0.4], "travel": {"bump": 0.1, "droop": 0.1, "y": 1},
                "anti_roll": 0, "leaf": true},
            "differential": {"kind": "viscous", "preload": 0, "power": 0, "coast": 0},
            "wheels": [{"name": "F", "mount": [0, 0.3, 0], "part": {"bone": "b", "z": 1}, "camber": -1}]}],
        "center_differential": {"kind": "none", "preload": 0, "power": 0, "coast": 0},
        "steering": {"max_angle": [[0, 30]], "rate": 100, "ackermann": 1, "counter_steer": 0, "speed_curve": []},
        "brakes": {"max_torque": 100, "handbrake_torque": 0, "abs": false, "traction_control": false, "auto_hold": true, "bias": 1},
        "aero": {"drag_area": 0.6, "lift_area": [0, 0], "center": [0, 0, 0], "wind": 1},
        "seats": [{"name": "d", "at": [0, 0, 0], "exit": [1, 0, 0], "camera": "c"}]
    }"#;
    let saved = VehicleFile::load(text).unwrap().save();
    assert_eq!(value(&saved), value(text));
    assert_eq!(VehicleFile::load(&saved).unwrap().save(), saved);

    let mut wheel = value(&read(ROAD));
    wheel["new"] = true.into();
    wheel["tire"]["new"] = 1.into();
    wheel["surfaces"]["ice"]["new"] = 2.into();
    let saved = WheelFile::load(&wheel.to_string()).unwrap().save();
    assert_eq!(value(&saved), wheel);

    let mut engine = value(&read(PETROL));
    engine["kind"] = "turbine".into();
    engine["new"] = true.into();
    engine["clutch"]["new"] = 1.into();
    engine["gearbox"]["new"] = 2.into();
    engine["sound"]["new"] = 3.into();
    let saved = EngineFile::load(&engine.to_string()).unwrap().save();
    assert_eq!(value(&saved), engine);
}

#[test]
fn a_newer_file_is_refused() {
    let newer = r#"{"version": 2, "axles": "something else", "torque": 4}"#;
    for error in [
        WheelFile::load(newer).unwrap_err(),
        EngineFile::load(newer).unwrap_err(),
        VehicleFile::load(newer).unwrap_err(),
    ] {
        assert!(matches!(error, LoadError::Newer(_, 2)), "{error}");
        assert!(error.to_string().contains("update the engine"), "{error}");
    }
    assert!(
        VehicleFile::load("{}").is_err(),
        "a file without a version is not one"
    );
    let project = Project([(ROAD.to_string(), newer.to_string())].into());
    let error = resolve(&hatch(), &project, &Overrides::default()).unwrap_err();
    assert!(error.to_string().contains("newer version"), "{error}");
}

#[test]
fn references_are_listed_for_a_cook() {
    let listed = hatch().references();
    assert!(listed.iter().any(|names| names[1] == PETROL));
    assert!(listed.iter().any(|names| names[1] == ROAD));
    let mut engine = petrol();
    engine.sound.as_mut().unwrap().sound_asset = "a.ogg".into();
    assert_eq!(engine.references(), [["a.ogg"]]);
}

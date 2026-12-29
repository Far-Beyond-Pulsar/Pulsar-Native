//! A packaged level with a car: it finds the engine, wheels and mesh that only
//! its vehicle file names, moved since the file was saved, and drives. And the
//! example project `vehicle_yard` cooks and its car drives.

#![expect(clippy::disallowed_methods)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use engine_backend::scene::{SceneWorldExt, Transform};
use installed_plugins as _;
use installed_plugins::physics_plugin::wait_idle;
use installed_plugins::vehicles_plugin::vehicles_component::VehicleComponent;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_world_registry::pulsar_scene_model::attachments;
use serde_json::{json, Value};

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{component, level, object, package_loose, write};

/// The installed content and the engine's project are the process's.
static ONE_GAME: Mutex<()> = Mutex::new(());

/// Package `project` and play it with the pedal down: how far the object `car`
/// got, by frame.
fn drive(project: &Path, frames: u64) -> (tempfile::TempDir, Vec<f64>) {
    let out = tempfile::tempdir().unwrap();
    package_loose(project, out.path());
    let content = ContentRoot::open(out.path().join("Content")).unwrap();
    content.install();
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    let path: Arc<Mutex<Vec<f64>>> = Arc::default();
    let sink = path.clone();
    let hooks = HeadlessHooks {
        after_load: None,
        after_tick: Some(Box::new(move |game: &mut TickLoop, _| {
            wait_idle(game.session());
            // Its files are read on a worker.
            std::thread::sleep(std::time::Duration::from_millis(1));
            let mut store = game.scene_store.write();
            let car = store.world.entity_for("car").unwrap();
            for instance in attachments::instances(&store.world, car) {
                if let Some(mut vehicle) = store.world.get_mut::<VehicleComponent>(instance) {
                    vehicle.throttle = 1.0;
                }
            }
            let at = store.world.get::<Transform>(car).unwrap().load().position;
            sink.lock().unwrap().push(-at[2]);
        })),
    };
    let report = standalone::run_headless_with(&mut game, &content, frames, hooks).unwrap();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    let path = path.lock().unwrap().clone();
    (out, path)
}

fn findings() -> Vec<String> {
    let all = pulsar_findings::snapshot();
    let ours = all.get("Vehicles").cloned().unwrap_or_default();
    ours.iter().map(|finding| finding.shown_title()).collect()
}

fn vendor(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../vendor/vehicles/examples_assets/examples")
        .join(path)
}

#[test]
fn a_packaged_car_finds_files_that_were_moved() {
    let _one = ONE_GAME.lock().unwrap_or_else(|p| p.into_inner());
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Cars\"\nengine_version = \"nightly\"\n",
    );
    write(
        &root.join("Pulsar/project.json"),
        r#"{ "startup_level": "scene/a.level", "levels": [] }"#,
    );
    let text = |path: &str| std::fs::read_to_string(vendor(path)).unwrap();
    // The car's file says `examples/wheels/...`: neither is there any more.
    write(
        &root.join("garage/moved.vwheel"),
        &text("wheels/road16.vwheel"),
    );
    write(
        &root.join("garage/deep/moved.vengine"),
        &text("engines/small_petrol.vengine"),
    );
    let mut car: Value = serde_json::from_str(&text("vehicles/hatchback.vehicle")).unwrap();
    let cube =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/meshes/primitives/SM_Cube.fbx");
    std::fs::create_dir_all(root.join("shapes")).unwrap();
    std::fs::copy(cube, root.join("shapes/hull.fbx")).unwrap();
    car["mesh"] = json!({ "id": "", "hint": "shapes/hull.fbx" });
    write(&root.join("car.vehicle"), &car.to_string());
    let wheels = ["Wheel_FL", "Wheel_FR", "Wheel_RL", "Wheel_RR"];
    let mut objects = vec![object("floor", -0.5), object("car", 0.0)];
    let mut components = json!({
        "floor": [component("ColliderComponent", json!({ "half_extents": [500.0, 0.5, 500.0] }))],
        "car": [
            component("VehicleComponent", json!({ "vehicle_asset": "car.vehicle" })),
            component("RigidBodyComponent", json!({})),
            component("StaticMeshComponent", json!({ "mesh_asset": "" })),
        ],
    });
    for wheel in wheels {
        let mut part = object(wheel, 0.0);
        part["parent"] = json!("car");
        objects.push(part);
        let mesh = json!({ "mesh_asset": "shapes/hull.fbx" });
        components[wheel] = json!([component("StaticMeshComponent", mesh)]);
    }
    write(
        &root.join("scene/a.level"),
        &level(objects, components, json!({ "gravity": [0.0, -9.81, 0.0] })),
    );

    let (out, path) = drive(root, 400);
    let shipped = |file: &str| out.path().join("Content/assets").join(file).is_file();
    assert!(shipped("garage/moved.vwheel") && shipped("garage/deep/moved.vengine"));
    assert!(*path.last().unwrap() > 15.0, "{path:?} {:?}", findings());
    assert!(findings().is_empty(), "{:?}", findings());
}

#[test]
fn the_vehicle_yard_plays() {
    let _one = ONE_GAME.lock().unwrap_or_else(|p| p.into_inner());
    let yard = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/examples/vehicle_yard");
    let (_out, path) = drive(&yard, 400);
    assert!(*path.last().unwrap() > 15.0, "{path:?} {:?}", findings());
    assert!(findings().is_empty(), "{:?}", findings());
}

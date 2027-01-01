//! Closing a view gives back what its renderer took: views of one level opened
//! and closed in turn leave the card's memory where the first one left it. What
//! a window holds besides (its surface and swapchain) needs a real window.
//!
//! A change of level gives back what the level took, too: one renderer stays
//! while its game goes back and forth between two levels. Twenty rounds, or
//! `PULSAR_MEMORY_ROUNDS` of them for a longer run.

#![expect(clippy::disallowed_methods)]

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use serde_json::{json, Value};

use installed_plugins as _;

mod common;

use common::regress_target::Target;
use common::screen::{level, stage, stage_scene, Object};
use common::settled_frames::settled_frames;

const SIDE: u32 = 192;
/// Both tests set the process's project; one at a time.
static PROJECT: Mutex<()> = Mutex::new(());
const CAMERA: EditorCameraState = EditorCameraState {
    position: [0.0, 2.0, 6.0],
    yaw: 0.0,
    pitch: -0.25,
};

/// The bytes the device's allocator holds for live buffers and textures, once
/// everything dropped has been destroyed.
fn allocated(device: &wgpu::Device) -> Option<u64> {
    for _ in 0..3 {
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    }
    Some(device.generate_allocator_report()?.total_allocated_bytes)
}

#[test]
fn a_closed_view_gives_back_what_its_renderer_took() {
    let _project = PROJECT.lock().unwrap_or_else(PoisonError::into_inner);
    let Some((device, queue)) = common::pictures::device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: closed view memory");
        return;
    };
    if allocated(&device).is_none() {
        eprintln!("this backend reports no allocations; nothing to compare");
        return;
    }
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("Pulsar.toml"), "# a test project\n").unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());
    engine_state::register_default_settings();
    pipelines::ensure_project_pipelines();
    let target = Target::new(device.clone(), queue, SIDE);

    let grey = json!({
        "base_color": [0.7, 0.7, 0.7, 1.0], "metallic": 0.0, "roughness": 0.6,
        "emissive_color": [0.0, 0.0, 0.0], "emissive_intensity": 0.0, "alpha": 1.0,
    });
    let scene = level(&[
        Object::block([0.0, -0.5, 0.0], [20.0, 1.0, 20.0], grey.clone()),
        Object::block([0.0, 1.0, 0.0], [2.0, 2.0, 2.0], grey),
        Object::new(
            "LightComponent",
            [4.0, 8.0, 6.0],
            json!({ "general": { "light_type": "Directional" }, "intensity": { "intensity": 10.0 } }),
        ),
    ]);

    let mut open = Vec::new();
    let mut closed = Vec::new();
    for view in 0..5 {
        let mut renderer = stage(&scene, CAMERA);
        target
            .until(&mut renderer, CAMERA, "the view", |renderer| {
                !renderer.debug_pass_activity().is_empty()
            })
            .unwrap();
        settled_frames(8, |_| target.frames(&mut renderer, CAMERA, 1));
        open.push(allocated(&device).unwrap());
        drop(renderer);
        closed.push(allocated(&device).unwrap());
        eprintln!(
            "view {view}: {} bytes open, {} closed",
            open[view], closed[view]
        );
    }

    let renderer_takes = open[4] - closed[4];
    assert!(
        renderer_takes > 1_000_000,
        "the report does not show the renderer: {renderer_takes} bytes"
    );
    // The first views fill the device's shared caches; after those, no more.
    assert!(
        closed[4] <= closed[1] + renderer_takes / 20,
        "closed views keep memory: {closed:?} bytes after each, a renderer takes {renderer_takes}"
    );
}

/// A level of `count` meshes in a row and a sun.
fn row(mesh: &str, count: u32) -> String {
    let object = |id: String, position: [f64; 3], class: &str, data: Value| {
        json!({
            "id": id, "name": id, "object_type": "Empty",
            "transform": {"position": position, "rotation": [0.0, 0.0, 0.0], "scale": [0.01, 0.01, 0.01]},
            "visible": true, "locked": false, "props": {},
            "component_instances": [{"class_name": class, "data": data}],
        })
    };
    let mut objects: Vec<Value> = (0..count)
        .map(|n| {
            let x = f64::from(n % 20) - 10.0;
            let z = -f64::from(n / 20);
            let data = json!({ "mesh_asset": mesh });
            object(format!("m{n}"), [x, 0.0, z], "StaticMeshComponent", data)
        })
        .collect();
    let sun =
        json!({ "general": { "light_type": "Directional" }, "intensity": { "intensity": 10.0 } });
    objects.push(object("sun".into(), [4.0, 8.0, 6.0], "LightComponent", sun));
    json!({ "version": "2.3", "objects": objects, "components": {}, "metadata": {} }).to_string()
}

/// Load `name` into the running game and draw it until its assets and
/// pipelines are in.
fn change_level(game: &mut TickLoop, renderer: &mut HelioRenderer, target: &Target, name: &str) {
    game.request_level(name);
    game.process_level_requests().expect("the level loads");
    game.tick_once();
    let started = Instant::now();
    while game.scene_store.read().world.asset_work_pending() {
        assert!(
            started.elapsed() < Duration::from_secs(240),
            "{name}: its assets never loaded"
        );
        target.frames(renderer, CAMERA, 1);
        std::thread::sleep(Duration::from_millis(1));
    }
    settled_frames(8, |_| target.frames(renderer, CAMERA, 1));
}

#[test]
fn a_change_of_level_gives_back_what_the_level_took() {
    let _project = PROJECT.lock().unwrap_or_else(PoisonError::into_inner);
    let Some((device, queue)) = common::pictures::device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: level change memory");
        return;
    };
    if allocated(&device).is_none() {
        eprintln!("this backend reports no allocations; nothing to compare");
        return;
    }
    let rounds: usize = std::env::var("PULSAR_MEMORY_ROUNDS")
        .ok()
        .and_then(|rounds| rounds.parse().ok())
        .unwrap_or(20)
        .max(5);

    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("Pulsar.toml"), "# a test project\n").unwrap();
    let primitives =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor/meshes/component/primitives");
    for (mesh, from) in [("a.mesh", "SM_Cube.mesh"), ("b.mesh", "SM_Torus.mesh")] {
        engine_fs::virtual_fs::copy(&primitives.join(from), &project.path().join(mesh)).unwrap();
    }
    for (name, mesh, count) in [("a.level", "a.mesh", 200), ("b.level", "b.mesh", 400)] {
        engine_fs::virtual_fs::write_file(&project.path().join(name), row(mesh, count).as_bytes())
            .unwrap();
    }
    let content = ContentRoot::project(project.path());
    pulsar_game::standalone::prepare_engine(&content).unwrap();
    pulsar_content::set_current(Some(content));
    engine_state::set_project_path(project.path().display().to_string());
    engine_state::register_default_settings();
    pipelines::ensure_project_pipelines();

    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 0);
    game.set_blocking_level_loads(true);
    let mut renderer = stage_scene(Arc::clone(&game.scene_store), CAMERA);
    let target = Target::new(device.clone(), queue, SIDE);

    // Bytes with the first level in the world, after each round away and back.
    let mut after = Vec::new();
    for round in 0..rounds {
        change_level(&mut game, &mut renderer, &target, "b.level");
        let away = allocated(&device).unwrap();
        change_level(&mut game, &mut renderer, &target, "a.level");
        after.push(allocated(&device).unwrap());
        eprintln!(
            "round {round}: {away} bytes in b, {} back in a",
            after[round]
        );
    }
    pulsar_content::set_current(None);

    // The first rounds size the scene's buffers for the larger level; after
    // those, no more.
    let settled = after[2];
    let last = after[rounds - 1];
    assert!(
        last <= settled + settled / 50,
        "changing levels keeps memory: {after:?} bytes after each round"
    );
}

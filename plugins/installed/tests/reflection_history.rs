//! Screen-space reflections show what they reflect, and keep nothing of it once
//! it has moved or left.

#![expect(clippy::disallowed_methods)]

use engine_backend::scene::script_ref_bridge::entity_with_stable_id;
use engine_backend::scene::Transform;
use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::EditorCameraState;
use engine_state::settings::{global_config, NS_PROJECT};
use serde_json::json;

use installed_plugins as _;

mod common;

use common::regress_target::Target;
use common::screen::{level, stage, Object};
use common::settled_frames::settled_frames;

const SIDE: u32 = 256;
/// Below this row the picture is floor: the cube's foot is above it.
const FLOOR_ROW: u32 = 150;
const CAMERA: EditorCameraState = EditorCameraState {
    position: [0.0, 2.0, 6.0],
    yaw: 0.0,
    pitch: -0.25,
};

/// The red pixels of the picture from `from_row` down, in its first `columns`.
fn red(picture: &[u8], from_row: u32, columns: u32) -> usize {
    picture
        .chunks_exact(4)
        .enumerate()
        .filter(|(i, p)| {
            *i as u32 / SIDE >= from_row
                && (*i as u32 % SIDE) < columns
                && p[0] > 30
                && u32::from(p[0]) > 2 * u32::from(p[1].max(p[2]))
        })
        .count()
}

#[test]
fn a_reflection_follows_its_object_and_leaves_nothing_behind() {
    let Some((device, queue)) = common::pictures::device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: reflection history");
        return;
    };
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("Pulsar.toml"), "# a test project\n").unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());
    engine_state::register_default_settings();
    pipelines::ensure_project_pipelines();
    let settings = |owner: &str| {
        global_config()
            .owner_handle(NS_PROJECT, owner)
            .expect("the settings are registered")
    };
    settings("rendering")
        .set("screen_space_reflections", true)
        .unwrap();
    // Traced reflections composite over the screen-space ones, and without
    // hardware ray queries no tracer sees a mesh: they would cover them.
    settings("gi").set("reflections", "off").unwrap();
    let target = Target::new(device, queue, SIDE);

    let mirror = json!({
        "base_color": [0.9, 0.9, 0.9, 1.0], "metallic": 1.0, "roughness": 0.08,
        "emissive_color": [0.0, 0.0, 0.0], "emissive_intensity": 0.0, "alpha": 1.0,
    });
    let glow = json!({
        "base_color": [0.0, 0.0, 0.0, 1.0], "metallic": 0.0, "roughness": 1.0,
        "emissive_color": [1.0, 0.0, 0.0], "emissive_intensity": 4.0, "alpha": 1.0,
    });
    let scene = level(&[
        Object::block([0.0, -0.5, 0.0], [30.0, 1.0, 30.0], mirror),
        Object::block([0.0, 1.0, 0.0], [1.0, 1.0, 1.0], glow),
        Object::new(
            "LightComponent",
            [4.0, 8.0, 6.0],
            json!({ "general": { "light_type": "Directional" }, "intensity": { "intensity": 3.0 } }),
        ),
    ]);
    let place = |at: [f64; 3]| {
        let world = &mut *scene.scene.world_mut();
        let cube = entity_with_stable_id(world, "StaticMeshComponent 1").expect("the cube");
        world.get_mut::<Transform>(cube).unwrap().get_mut().position = at;
    };
    let dump = |name: &str| {
        if let Some(dir) = std::env::var_os("SCREEN_DUMP_DIR") {
            target
                .write(&std::path::Path::new(&dir).join(format!("{name}.png")))
                .unwrap();
        }
    };

    let mut renderer = stage(&scene, CAMERA);
    renderer.editor_mailbox().set_viewport_realtime(true);
    target
        .until(&mut renderer, CAMERA, "the cube", |_| {
            red(&target.pixels(), 0, SIDE) > 100
        })
        .unwrap();

    // Where the cube was is the left of the picture; it moves to the right.
    let left = SIDE * 9 / 16;
    for (what, at) in [("moved", [2.5, 1.0, 0.0]), ("gone", [0.0, 1.0, 40.0])] {
        place([0.0, 1.0, 0.0]);
        settled_frames(30, |_| target.frames(&mut renderer, CAMERA, 1));
        dump(&format!("{what}-before"));
        let before = red(&target.pixels(), FLOOR_ROW, left);
        assert!(
            before > 1000,
            "the floor reflects the cube: {before} pixels"
        );

        place(at);
        target.frames(&mut renderer, CAMERA, 4);
        dump(&format!("{what}-after"));
        let picture = target.pixels();
        let stale = red(&picture, FLOOR_ROW, left);
        assert!(
            stale < 16,
            "{what}: {stale} pixels of the reflection stayed"
        );
        if what == "moved" {
            let followed = red(&picture, FLOOR_ROW, SIDE);
            assert!(
                followed > 300,
                "the reflection moved with the cube: {followed} pixels"
            );
        }
    }
}

//! The Memory Explorer's mesh table names each asset in the shared pools, with
//! which objects show it and what it takes.

#![expect(clippy::disallowed_methods)]

use engine_backend::services::memory_owners::memory_tables;
use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::EditorCameraState;
use serde_json::json;

use installed_plugins as _;

mod common;

use common::regress_target::Target;
use common::screen::{level, stage, Object};
use common::settled_frames::settled_frames;

const CAMERA: EditorCameraState = EditorCameraState {
    position: [0.0, 2.0, 8.0],
    yaw: 0.0,
    pitch: -0.25,
};

#[test]
fn the_mesh_table_names_each_asset_and_its_users() {
    let Some((device, queue)) = common::pictures::device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: mesh memory table");
        return;
    };
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("Pulsar.toml"), "# a test project\n").unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());
    engine_state::register_default_settings();
    pipelines::ensure_project_pipelines();
    let target = Target::new(device, queue, 128);

    let grey = json!({
        "base_color": [0.7, 0.7, 0.7, 1.0], "metallic": 0.0, "roughness": 0.6,
        "emissive_color": [0.0, 0.0, 0.0], "emissive_intensity": 0.0, "alpha": 1.0,
    });
    let scene = level(&[
        Object::block([-2.0, 0.0, 0.0], [1.0; 3], grey.clone()),
        Object::block([0.0, 0.0, 0.0], [1.0; 3], grey.clone()),
        Object::block([2.0, 0.0, 0.0], [1.0; 3], grey),
    ]);
    let mut renderer = stage(&scene, CAMERA);
    target
        .until(&mut renderer, CAMERA, "the view", |renderer| {
            !renderer.debug_pass_activity().is_empty()
        })
        .unwrap();
    settled_frames(8, |_| target.frames(&mut renderer, CAMERA, 1));

    let table = memory_tables()
        .into_iter()
        .find(|table| table.owner == "Mesh geometry")
        .expect("the meshes plugin lists its geometry");
    let rows: Vec<_> = table
        .rows
        .iter()
        .filter(|row| row.label.contains("SM_Cube"))
        .collect();
    assert_eq!(
        rows.len(),
        1,
        "one content for three cubes: {:?}",
        table.rows
    );
    assert!(
        rows[0].label.contains("(3 uses): ") && rows[0].label.matches("Static").count() == 3,
        "the three objects by name: {}",
        rows[0].label
    );
    assert!(
        rows[0].bytes.iter().all(|&bytes| bytes > 0),
        "{:?}",
        rows[0]
    );
}

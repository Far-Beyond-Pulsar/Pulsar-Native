//! A project that is copied elsewhere and opened there: the level still loads,
//! and the mesh it shows is read from the new folder.

use crate::common::session::session;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use installed_plugins::meshes_plugin::meshes_component::components::StaticMeshComponent;
use parking_lot::RwLock;
use serde_json::json;
use ui_level_editor::extend::save_level_now;
use ui_level_editor::scene_edit::{components, level_io, objects, ObjectType};
use ui_level_editor::{LevelEditorState, SceneObjectData};

const MESH: &str = "models/cube.mesh";
const LEVEL: &str = "scenes/main.level";

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn import_cube(project: &Path) {
    let source = project.join("models/cube.fbx");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/meshes/primitives/SM_Cube.fbx"),
        &source,
    )
    .unwrap();
    let task = asset_import::submit_import(
        project.to_path_buf(),
        vec![source],
        asset_import::ImportMode::Link,
        Arc::default(),
    )[0];
    for _ in 0..1200 {
        let done = editor_task_queue::global()
            .snapshots()
            .into_iter()
            .find(|snapshot| snapshot.id == task)
            .is_some_and(|snapshot| {
                assert!(snapshot.error.is_none(), "{:?}", snapshot.error);
                snapshot.status == editor_task_queue::TaskStatus::Succeeded
            });
        if done {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the import did not finish");
}

#[test]
fn a_project_copied_elsewhere_opens_with_its_assets() {
    let _session = session();
    engine_state::EngineContext::new().set_global();

    let first = tempfile::tempdir().unwrap();
    engine_state::open_project(first.path());
    import_cube(first.path());

    // Saved without loading the mesh, so nothing read from the first folder
    // can stand in for the file in the second.
    let state = Arc::new(RwLock::new(LevelEditorState::new()));
    let id = {
        let state = state.read();
        let mut world = state.scene.world_mut();
        let id = objects::add_object(
            &mut world,
            SceneObjectData {
                id: String::new(),
                name: "prop".into(),
                object_type: ObjectType::Empty,
                transform: Default::default(),
                visible: true,
                locked: false,
                parent: None,
                children: Vec::new(),
                scene_path: String::new(),
                props: Default::default(),
                component_instances: None,
            },
            None,
        );
        components::add_component(
            &mut world,
            &id,
            "StaticMeshComponent".into(),
            json!({ "mesh_asset": MESH }),
        );
        id
    };
    std::fs::create_dir_all(first.path().join("scenes")).unwrap();
    save_level_now(&state, &first.path().join(LEVEL)).unwrap();
    drop(state);

    let second = tempfile::tempdir().unwrap();
    let moved = second.path().join("moved");
    copy(first.path(), &moved);
    let old_folder = first.path().to_string_lossy().into_owned();
    drop(first);
    let level = std::fs::read(moved.join(LEVEL)).unwrap();
    assert!(!String::from_utf8_lossy(&level).contains(&old_folder));

    engine_state::open_project(&moved);
    let state = LevelEditorState::new();
    level_io::load_from_file(&mut state.scene.world_mut(), moved.join(LEVEL)).unwrap();
    assert!(state
        .scene
        .world_mut()
        .resolve_assets_blocking(Duration::from_secs(30)));
    let world = state.scene.world();
    assert!(world.failed_assets().is_empty());
    let mesh = components::instance_at(&world, &id, 0).expect("the object is back");
    assert!(!world
        .get::<StaticMeshComponent>(mesh)
        .unwrap()
        .vertices
        .is_empty());
}

//! The sample scenes that are there to be looked at load whole: every mesh
//! they place has geometry, and saved terrain edits are there.

use std::path::Path;
use std::time::Duration;

use installed_plugins::meshes_plugin::meshes_component::components::StaticMeshComponent;
use installed_plugins::voxel_plugin::voxel_component::component::VoxelTerrainComponent;
use ui_level_editor::LevelEditorState;

use crate::common::session::session;

/// The level of `assets/examples/<sample>`, its project made the engine's.
fn load(sample: &str) -> LevelEditorState {
    let project = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/examples")
        .join(sample)
        .canonicalize()
        .expect("the sample");
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.display().to_string());
    let state = LevelEditorState::new();
    ui_level_editor::scene_edit::level_io::load_from_file(
        &mut state.scene.world_mut(),
        project.join("scene/default.level"),
    )
    .expect("the level loads");
    state
}

/// The meshes of `assets/examples/<sample>`, each with vertices.
fn meshes_of(sample: &str) -> usize {
    let state = load(sample);
    let mut world = state.scene.world_mut();
    assert!(world.resolve_assets_blocking(Duration::from_secs(30)));
    let meshes: Vec<usize> = world
        .query::<&StaticMeshComponent>()
        .map(|(_, mesh)| mesh.vertices.len())
        .collect();
    assert!(meshes.iter().all(|&vertices| vertices > 0), "{meshes:?}");
    meshes.len()
}

#[test]
fn the_interior_room_loads_with_all_its_furniture() {
    let _session = session();
    assert!(meshes_of("interior_room") > 40);
}

#[test]
fn the_dense_rocks_load_with_every_rock_and_the_ground() {
    let _session = session();
    assert_eq!(meshes_of("dense_rocks"), 481);
}

#[test]
fn the_planet_tour_loads_with_its_saved_edits() {
    let _session = session();
    let state = load("planet_tour");
    let world = state.scene.world();
    let edits: Vec<usize> = world
        .query::<&VoxelTerrainComponent>()
        .map(|(_, terrain)| terrain.edits.len())
        .collect();
    assert_eq!(edits, [39]);
}

//! What the project's scenery distance does to a level with the components of
//! the installed plugins: it is for what is only there to be seen.

use installed_plugins as _;

use engine_backend::scene::SceneWorldExt;
use engine_state::settings::global_config;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use serde_json::{json, Value};

#[path = "common/blueprint_game.rs"]
#[expect(dead_code)]
mod blueprint_game;
use blueprint_game::component;

/// Further than half the range of 100 m, and nearer than all of it.
const BETWEEN: f64 = 80.0;

fn at(id: &str, x: f64, components: Vec<Value>) -> Value {
    json!({
        "id": id, "name": id, "object_type": "Empty",
        "transform": {"position": [x, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [0.01, 0.01, 0.01]},
        "visible": true, "locked": false, "props": {}, "component_instances": components,
    })
}

/// Which of `ids` a game brings in that starts with `chosen` as its distance, and
/// into how many cells it divides the level.
fn in_world(chosen: &str, ids: &[&'static str]) -> (Vec<&'static str>, usize) {
    use pulsar_settings::project::streaming::{NS, OWNER};
    let settings = global_config().owner_handle(NS, OWNER).unwrap();
    settings.set("scenery_distance", chosen).unwrap();
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 0);
    game.set_blocking_level_loads(true);
    game.request_level("a.level");
    game.process_level_requests().expect("it loads");
    let (_, cells) = game.level_streaming().expect("it streams").cells();
    let store = game.scene_store.read();
    let here = ids.iter().copied();
    let here = here.filter(|id| store.world.entity_for(id).is_some());
    (here.collect(), cells)
}

#[test]
fn a_low_scenery_distance_leaves_out_lone_meshes_and_lights_only() {
    let project = tempfile::tempdir().unwrap();
    let cube = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../vendor/meshes/component/primitives/SM_Cube.mesh"
    );
    engine_fs::virtual_fs::copy(
        std::path::Path::new(cube),
        &project.path().join("cube.mesh"),
    )
    .unwrap();
    let mesh = || component("StaticMeshComponent", json!({ "mesh_asset": "cube.mesh" }));
    let light = json!({ "general": { "light_type": "Point" }, "attenuation": { "range": 5.0 } });
    let light = component("LightComponent", light);
    let solid = component(
        "ColliderComponent",
        json!({ "half_extents": [1.0, 1.0, 1.0] }),
    );
    let level = json!({
        "version": "2.3", "components": {}, "metadata": {},
        "objects": [
            at("near", 5.0, vec![mesh()]),
            at("mesh", BETWEEN, vec![mesh()]),
            at("light", BETWEEN, vec![light]),
            at("wall", BETWEEN, vec![mesh(), solid]),
        ],
        "world_settings": {
            "level_streaming": true, "streaming_cell_size": 32.0, "streaming_load_range": 100.0
        },
    });
    engine_fs::virtual_fs::write_file(
        &project.path().join("a.level"),
        level.to_string().as_bytes(),
    )
    .unwrap();
    let content = ContentRoot::project(project.path());
    pulsar_game::standalone::prepare_engine(&content).unwrap();
    pulsar_content::set_current(Some(content));
    pulsar_settings::register_all_settings(global_config());

    let all = ["near", "mesh", "light", "wall"];
    let (high, cells) = in_world("high", &all);
    assert_eq!(high, all);
    // Two machines that chose differently speak of the same cells.
    assert_eq!(in_world("low", &all), (vec!["near", "wall"], cells));
}

/// A mesh that was bent along a spline reaches over many cells from its object, which is in one:
/// it is there from one end to the other, and what is small at its beginning is not.
#[test]
fn a_mesh_along_a_spline_is_there_from_one_end_to_the_other() {
    use glam::Vec3;
    use installed_plugins::meshes_plugin::meshes_component::components::SplineMeshAxis;
    use installed_plugins::meshes_plugin::meshes_component::mesh_cache::{
        content_id_for_bytes, encode_asset,
    };
    use installed_plugins::meshes_plugin::meshes_component::mesh_files::load_mesh_asset_upload;
    use installed_plugins::meshes_plugin::meshes_component::spline_mesh::{bend, BendSettings};

    let project = tempfile::tempdir().unwrap();
    let cube = std::path::Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../vendor/meshes/component/primitives/SM_Cube.mesh"
    ));
    engine_fs::virtual_fs::copy(cube, &project.path().join("cube.mesh")).unwrap();
    // As the editor bakes it: a road of 600 m toward +X, in cells of 32 m.
    let source = load_mesh_asset_upload(cube).expect("the cube is there");
    let settings = BendSettings {
        forward: SplineMeshAxis::X,
        scale: 1.0,
        roll_start: 0.0,
        roll_end: 0.0,
    };
    let road = bend(&source, 600.0, settings, |d| Some((Vec3::X * d, Vec3::X))).unwrap();
    assert!(road.bounds.max[0] > 599.0);
    let bytes = encode_asset(&road, content_id_for_bytes(&road.geometry));
    engine_fs::virtual_fs::write_file(&project.path().join("road.mesh"), &bytes).unwrap();

    let placed = |id, x: f64, mesh: &str| {
        let mesh = component("StaticMeshComponent", json!({ "mesh_asset": mesh }));
        at(id, x, vec![mesh])
    };
    let road = |id, x: f64| {
        let mut road = placed(id, x, "road.mesh");
        road["transform"]["scale"] = json!([1.0, 1.0, 1.0]);
        road
    };
    // A game begins at 0. The road that ends there and the one whose middle is there are
    // seen, and a cube where that one begins is not. What is large is seen from farther:
    // this road from 128 times the range of a small cell, so one beyond that is out.
    let ids = ["ends", "crosses", "far", "cube"];
    let level = json!({
        "version": "2.3", "components": {}, "metadata": {},
        "objects": [
            road(ids[0], -620.0),
            road(ids[1], -300.0),
            road(ids[2], -20_000.0),
            placed(ids[3], -300.0, "cube.mesh"),
        ],
        "world_settings": {
            "level_streaming": true, "streaming_cell_size": 32.0, "streaming_load_range": 100.0
        },
    });
    let level = level.to_string();
    engine_fs::virtual_fs::write_file(&project.path().join("a.level"), level.as_bytes()).unwrap();
    let content = ContentRoot::project(project.path());
    pulsar_game::standalone::prepare_engine(&content).unwrap();
    pulsar_content::set_current(Some(content));
    pulsar_settings::register_all_settings(global_config());
    assert_eq!(in_world("high", &ids).0, ["ends", "crosses"]);
}

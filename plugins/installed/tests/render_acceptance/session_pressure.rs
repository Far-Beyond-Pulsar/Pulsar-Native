//! Reload and eviction while two renderers draw one world, as the editor's
//! viewport and a game played in it do, with no room to keep what is unused.

use super::*;
use pulsar_scenedb::{AssetStage, DEFAULT_RESIDENCY_BUDGET};

fn primitive(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/meshes/primitives")
        .join(name)
}

fn mesh_object(state: &mut LevelEditorState, asset: &str, x: f32) -> String {
    let id = add_object(state, asset, ObjectType::Empty);
    components::add_component(
        &mut state.scene.world_mut(),
        &id,
        "StaticMeshComponent".into(),
        json!({
            "mesh_asset": asset,
            "legacy_material_override": {
                "base_color": [1.0, 0.5, 0.1, 1.0],
                "metallic": 0.0,
                "roughness": 0.7,
                "emissive_color": [1.0, 0.5, 0.1],
                "emissive_intensity": 4.0,
                "alpha": 1.0,
            },
        }),
    )
    .expect("the mesh attaches");
    execute_command(
        state,
        SceneCommand::SetTransform {
            id: id.clone(),
            position: Some([f64::from(x), 0.0, 0.0]),
            rotation: None,
            scale: None,
        },
    );
    id
}

fn stage_of(state: &LevelEditorState, source: &str) -> Option<AssetStage> {
    let statuses = state.scene.world().asset_statuses();
    statuses
        .into_iter()
        .find(|status| status.kind == "mesh" && *status.source == *source)
        .map(|status| status.stage)
}

/// The process's room for rebuildable data, put back when the test ends,
/// passed or not.
struct NoRoom;

impl Drop for NoRoom {
    fn drop(&mut self) {
        pulsar_scenedb::set_residency_budget(DEFAULT_RESIDENCY_BUDGET);
    }
}

/// How many depth texels differ between two still frames.
fn changed(a: &Frame, b: &Frame) -> usize {
    a.difference(b).depth_texels
}

#[test]
fn reload_and_eviction_reach_both_the_viewport_and_a_play_session() {
    let Some((device, queue)) = device() else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    let project = tempfile::tempdir().expect("a folder");
    let file = |name: &str| {
        project
            .path()
            .join(name)
            .to_string_lossy()
            .replace('\\', "/")
    };
    let (changing, leaving) = (file("changing.fbx"), file("leaving.fbx"));
    std::fs::copy(primitive("SM_Cube.fbx"), &changing).unwrap();
    std::fs::copy(primitive("SM_Cylinder.fbx"), &leaving).unwrap();

    // A mesh is found against the open project, so one is open before an
    // object names one.
    shipped_pipeline();
    // The primitives are tens of units across: frame two of them side by side.
    let radius = typed_mesh().bounds_local[3];
    let harness = Harness::new(device, queue, radius * 2.0);
    let mut state = LevelEditorState::new();
    mesh_object(&mut state, &changing, -radius);
    let mut leaver = mesh_object(&mut state, &leaving, radius);

    // One world, two renderers: the second is the play session's own view of it.
    let mut viewport = harness.renderer(&state);
    let mut play = harness.renderer(&state);
    let mut from_above = harness.camera;
    from_above.position[1] += f64::from(radius);
    from_above.pitch -= 0.12;
    play.set_editor_camera_state(from_above);
    let mut both = || {
        [
            harness.still_frames(&mut viewport, 4),
            harness.still_frames(&mut play, 4),
        ]
    };
    both();
    // No room for anything nothing uses, and none for rebuildable data.
    let _no_room = NoRoom;
    pulsar_scenedb::set_residency_budget(1);
    state.scene.world_mut().set_asset_cache_budget(0);
    let before = pulsar_scenedb::residency_stats();

    let mut shape = "SM_Cube.fbx";
    for round in 0..3 {
        let with_both = both();

        // Eviction: the only user of one mesh goes, and so does its data.
        execute_command(&mut state, SceneCommand::RemoveObject { id: leaver });
        let without = both();
        for view in 0..2 {
            assert!(
                changed(&with_both[view], &without[view]) > 0,
                "round {round}, view {view}: the removed mesh still shows"
            );
        }
        assert_eq!(
            stage_of(&state, &leaving),
            Some(AssetStage::Evicted),
            "round {round}"
        );

        // It is loaded again for a new user, into both views.
        leaver = mesh_object(&mut state, &leaving, radius);
        let again = both();
        for view in 0..2 {
            assert_eq!(
                changed(&with_both[view], &again[view]),
                0,
                "round {round}, view {view}: not what it was before the eviction"
            );
        }
        assert_eq!(stage_of(&state, &leaving), Some(AssetStage::Resident));

        // Reload: the other file is re-imported while both views draw it.
        shape = if shape == "SM_Cube.fbx" {
            "SM_Sphere.fbx"
        } else {
            "SM_Cube.fbx"
        };
        std::fs::copy(primitive(shape), &changing).unwrap();
        let event = pulsar_events::AssetUpdated::new(pulsar_events::AssetKind::Mesh)
            .with_path(project.path().join("changing.fbx"));
        assert!(
            engine_backend::scene::reload_updated_asset(&mut state.scene.world_mut(), &event) > 0
        );
        let reloaded = both();
        for view in 0..2 {
            assert!(
                changed(&again[view], &reloaded[view]) > 0,
                "round {round}, view {view}: still the old {shape}"
            );
        }
    }

    let after = pulsar_scenedb::residency_stats();
    assert!(after.evictions > before.evictions, "{after:?}");
}

//! A spot light's axis and an area light's width follow the rotation of the object that owns the
//! light, and of that object's parent.

#![expect(clippy::disallowed_methods)]

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::EditorCameraState;
use pulsar_world_registry::pulsar_scene_model::attachments::NewInstance;
use pulsar_world_registry::{place_component, ComponentPayload};
use serde_json::{json, Value};
use ui_level_editor::LevelEditorState;

use installed_plugins as _;

mod common;

use common::regress_target::Target;
use common::screen::{level, stage, Object};
use common::settled_frames::settled_frames;

const SIDE: u32 = 192;
/// Looks down on the floor from above and behind.
const CAMERA: EditorCameraState = EditorCameraState {
    position: [0.0, 9.0, 9.0],
    yaw: 0.0,
    pitch: -0.785,
};

/// Where the brightly lit pixels lie: their middle, and how far they spread across and down.
fn lit(picture: &[u8]) -> ([f64; 2], [f64; 2]) {
    let luminance: Vec<u32> = picture
        .chunks_exact(4)
        .map(|p| u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2]))
        .collect();
    let brightest = *luminance.iter().max().unwrap();
    assert!(brightest > 150, "nothing is lit: {brightest}");
    let points: Vec<[f64; 2]> = luminance
        .iter()
        .enumerate()
        .filter(|(_, &l)| 2 * l > brightest)
        .map(|(i, _)| [f64::from(i as u32 % SIDE), f64::from(i as u32 / SIDE)])
        .collect();
    let count = points.len() as f64;
    let mut middle = [0.0; 2];
    let mut spread = [0.0; 2];
    for axis in 0..2 {
        middle[axis] = points.iter().map(|p| p[axis]).sum::<f64>() / count;
        spread[axis] = (points
            .iter()
            .map(|p| (p[axis] - middle[axis]).powi(2))
            .sum::<f64>()
            / count)
            .sqrt();
    }
    (middle, spread)
}

/// A floor, and `light` twice `half` metres above it: on an object of its own, `half` above the
/// object it is parented to, which is `half` above the floor. (A parent on the floor would swing the
/// lamp about the point the spot hits, and the spot would stay there.)
fn scene(light: Value, half: f64) -> LevelEditorState {
    let grey = json!({
        "base_color": [0.6, 0.6, 0.6, 1.0], "metallic": 0.0, "roughness": 0.9,
        "emissive_color": [0.0, 0.0, 0.0], "emissive_intensity": 0.0, "alpha": 1.0,
    });
    let level = level(&[Object::block([0.0, -0.5, 0.0], [30.0, 1.0, 30.0], grey)]);
    {
        let world = &mut *level.scene.world_mut();
        let parent = world
            .spawn_object(SpawnObject::new("carrier").with_id("carrier"))
            .unwrap();
        world
            .get_mut::<Transform>(parent)
            .unwrap()
            .get_mut()
            .position = [0.0, half, 0.0];
        let mut child = SpawnObject::new("lamp").with_id("lamp");
        child.parent = Some(parent);
        let entity = world.spawn_object(child).unwrap();
        world
            .get_mut::<Transform>(entity)
            .unwrap()
            .get_mut()
            .position = [0.0, half, 0.0];
        place_component(
            world,
            entity,
            NewInstance::new("LightComponent"),
            ComponentPayload::Json(light),
        )
        .unwrap();
    }
    level
}

fn turn(level: &LevelEditorState, object: &str, rotation: [f32; 3]) {
    let entity = engine_backend::scene::script_ref_bridge::entity_with_stable_id(
        &level.scene.world(),
        object,
    )
    .expect("the object");
    let mut world = level.scene.world_mut();
    let mut transform = world.get_mut::<Transform>(entity).unwrap();
    transform.get_mut().rotation = rotation;
}

#[test]
fn a_rotating_owner_or_parent_turns_a_spot_axis_and_an_area_width() {
    let Some((device, queue)) = common::pictures::device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: light frames");
        return;
    };
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("Pulsar.toml"), "# a test project\n").unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());
    engine_state::register_default_settings();
    pipelines::ensure_project_pipelines();
    let target = Target::new(device, queue, SIDE);

    let spot = scene(
        json!({
            "general": { "light_type": "Spot" },
            "intensity": { "intensity": 3000.0 },
            "attenuation": { "range": 30.0, "inner_cone_angle": 10.0, "outer_cone_angle": 15.0 },
        }),
        2.0,
    );
    let area = scene(
        json!({
            "general": { "light_type": "Area" },
            "intensity": { "intensity": 3000.0 },
            "attenuation": {
                "range": 12.0, "area_shape": "Rect", "source_width": 8.0, "source_height": 0.2,
            },
        }),
        0.5,
    );

    for (what, level) in [("spot", &spot), ("area", &area)] {
        let mut renderer = stage(level, CAMERA);
        renderer.editor_mailbox().set_viewport_realtime(true);
        let mut picture = |rotation_of: &str, rotation: [f32; 3]| {
            turn(level, "lamp", [0.0; 3]);
            turn(level, "carrier", [0.0; 3]);
            turn(level, rotation_of, rotation);
            settled_frames(12, |_| target.frames(&mut renderer, CAMERA, 1));
            let found = lit(&target.pixels());
            eprintln!("{what}, {rotation_of} {rotation:?}: {found:?}");
            found
        };
        let (rest, rest_spread) = picture("lamp", [0.0; 3]);
        for object in ["lamp", "carrier"] {
            if what == "spot" {
                // The axis points down; rolled 30 degrees it meets the floor to one side.
                let (left, _) = picture(object, [0.0, 0.0, -30.0]);
                let (right, _) = picture(object, [0.0, 0.0, 30.0]);
                assert!(
                    (left[0] - rest[0]) * (right[0] - rest[0]) < 0.0
                        && (left[0] - right[0]).abs() > 30.0,
                    "{object}: the spot stays at {left:?} and {right:?}"
                );
            } else {
                // The width lies along X; a quarter turn lays it along Z.
                let (_, turned) = picture(object, [0.0, 90.0, 0.0]);
                assert!(
                    rest_spread[0] > 1.3 * rest_spread[1] && turned[1] > 1.3 * turned[0],
                    "{object}: {rest_spread:?} at rest, {turned:?} turned"
                );
            }
        }
    }
}

//! Fog, smoke, clouds, water and glass in one level, drawn by the pipeline the
//! engine ships: each of them is another plugin's, and one pass puts the media
//! at their place among the rest (`helio_frame_api::media`).
//!
//! `SCREEN_DUMP_DIR` writes each frame it looks at as a PNG.

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use engine_backend::subsystems::render::EditorCameraState;
use installed_plugins as _;
use pulsar_world_registry::pulsar_scene_model::attachments::NewInstance;
use pulsar_world_registry::{place_component, ComponentPayload};
use serde_json::{json, Value};
use ui_level_editor::LevelEditorState;

#[path = "common/screen.rs"]
mod screen;

use screen::{changed, screen, stage, Screen, HEIGHT, WIDTH};

/// What a level holds: a class at a place, scaled, with its properties.
type Object = (&'static str, [f64; 3], [f32; 3], Value);

/// Looks at a sea under a sun and a clouded sky, with `objects` in it.
fn draw(screen: &Screen, name: &str, objects: &[Object]) -> image::RgbaImage {
    let level = LevelEditorState::new();
    let sun = json!({
        "general": { "light_type": "Directional" },
        "intensity": { "intensity": 20.0 },
    });
    let sky = json!({ "clouds_enabled": true, "cloud_coverage": 0.5 });
    let sea = json!({ "bounded": false, "wave_amplitude": 0.05 });
    let around = [
        ("LightComponent", [0.0, 500.0, 0.0], [1.0; 3], sun),
        ("AtmosphereComponent", [0.0; 3], [1.0; 3], sky),
        ("WaterVolumeComponent", [0.0; 3], [1.0; 3], sea),
    ];
    for (index, object) in around.iter().chain(objects).enumerate() {
        let (class, position, scale, properties) = object;
        let world = &mut *level.scene.world_mut();
        let name = format!("{class} {index}");
        let object = world
            .spawn_object(SpawnObject::new(&name).with_id(&name))
            .unwrap();
        let mut transform = world.get_mut::<Transform>(object).unwrap();
        transform.get_mut().position = *position;
        transform.get_mut().scale = *scale;
        drop(transform);
        let payload = ComponentPayload::Json(properties.clone());
        place_component(world, object, NewInstance::new(*class), payload).unwrap();
    }
    let camera = EditorCameraState {
        position: [0.0, 3.0, 12.0],
        yaw: 0.0,
        pitch: -0.12,
    };
    let mut renderer = stage(&level, camera);
    screen.frame(&level, &mut renderer, name)
}

/// A pane of milky glass, 6 m wide.
fn glass(position: [f64; 3]) -> Object {
    let properties = json!({
        "mesh_asset": concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/meshes/primitives/SM_Cube.fbx"),
        "legacy_material_override": {
            "base_color": [0.1, 0.9, 0.2, 1.0],
            "metallic": 0.0,
            "roughness": 0.4,
            "emissive_color": [0.1, 0.9, 0.2],
            "emissive_intensity": 2.0,
            "alpha": 0.7,
        },
    });
    // The cube is 200 units wide.
    let scale = [0.03, 0.03, 0.0005];
    ("StaticMeshComponent", position, scale, properties)
}

/// Smoke nothing shows through, 8 m wide.
fn smoke(position: [f64; 3]) -> Object {
    let properties = json!({
        "density": 40.0,
        "emission": [6.0, 2.0, 0.5],
        "preset": "Blobs",
        "size": [8.0, 8.0, 8.0],
    });
    ("FluidVolumeComponent", position, [1.0; 3], properties)
}

/// A low fog, as thick at the water as `extinction` (per metre).
fn fog(extinction: f32) -> Object {
    let properties = json!({
        "mode": "HeightBased",
        "extinction": extinction,
        "height_falloff": 0.15,
    });
    ("GlobalFogComponent", [0.0; 3], [1.0; 3], properties)
}

/// The mean of a part of the frame, in hundredths of it.
fn mean(image: &image::RgbaImage, [left, top, right, bottom]: [u32; 4]) -> [f64; 3] {
    let mut sum = [0.0; 3];
    let mut count = 0.0;
    for y in top * HEIGHT / 100..bottom * HEIGHT / 100 {
        for x in left * WIDTH / 100..right * WIDTH / 100 {
            let pixel = image.get_pixel(x, y);
            for (sum, value) in sum.iter_mut().zip(pixel.0) {
                *sum += f64::from(value);
            }
            count += 1.0;
        }
    }
    sum.map(|sum| sum / count)
}

/// How green a part of the frame is: the pane is, nothing else here.
fn green(image: &image::RgbaImage, part: [u32; 4]) -> f64 {
    let [red, green, blue] = mean(image, part);
    green - 0.5 * (red + blue)
}

/// The middle of the pane and of the smoke, as the camera sees them.
const MIDDLE: [u32; 4] = [47, 36, 53, 44];

/// Glass is drawn after the media, at its own depth: smoke in front of it hides
/// it, and it stands in front of smoke behind it.
#[test]
fn smoke_and_glass_hide_each_other_by_distance() {
    let Some(screen) = screen() else { return };
    let draw = |name, objects: &[_]| draw(&screen, name, objects);
    let near = [0.0, 3.0, 0.0];
    let far = [0.0, 3.0, -12.0];
    let nothing = draw("nothing", &[]);
    let pane = draw("pane", &[glass(far)]);
    let smoky = draw("smoke", &[smoke(near)]);
    let behind = draw("pane_behind_smoke", &[glass(far), smoke(near)]);
    let front = draw("pane_before_smoke", &[glass(near), smoke(far)]);

    let shown = changed(&nothing, &pane, MIDDLE);
    assert!(shown > 0.9, "the pane covers {shown} of the middle");
    let shown = changed(&nothing, &smoky, MIDDLE);
    assert!(shown > 0.9, "the smoke covers {shown} of the middle");
    // The smoke before the pane is the froxel grid's, softer than the march.
    let [seen, hidden] = [&pane, &behind].map(|frame| green(frame, MIDDLE));
    assert!(
        hidden < 0.1 * seen,
        "the pane is {seen} green, {hidden} behind smoke"
    );
    let shown = green(&front, MIDDLE);
    assert!(
        shown > 0.7 * seen,
        "the pane is {seen} green, {shown} before smoke"
    );
}

/// Water is no part of the scene's depth: fog ends at its surface, not at what
/// lies under it (here nothing, so the fog would hide the whole sea).
#[test]
fn fog_lies_between_the_eye_and_the_water() {
    let Some(screen) = screen() else { return };
    let foggy = draw(&screen, "fog", &[fog(0.03)]);
    // Where the sea meets the sky there is only fog to see.
    let fog = mean(&foggy, [30, 30, 70, 34]);
    let apart = |part| {
        let seen = mean(&foggy, part);
        (0..3).map(|c| (seen[c] - fog[c]).abs()).sum::<f64>()
    };
    // The water some 6 m off, and just under the horizon.
    let (near, far) = (apart([30, 92, 70, 99]), apart([30, 38, 70, 41]));
    assert!(near > 120.0, "the water at the eye's feet is lost: {near}");
    assert!(far < 0.2 * near, "the far water is clear: {far} of {near}");
}

//! Mesh, voxel and water surfaces at one distance take the same air, both the
//! sky's aerial perspective and fog. The same pixels see a surface at the same
//! height, once in clear air and once in thick air. What the air does there
//! (what it keeps of the surface, and what it adds) is found from two meshes,
//! checked on a third, and then has to hold for the voxel ground and for water.

#![expect(clippy::disallowed_methods)]

use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::EditorCameraState;
use installed_plugins as _;
use installed_plugins::fog_plugin::fog_component::GlobalFogComponent;
use installed_plugins::post_plugin::post_component::PostProcessVolumeComponent;
use installed_plugins::voxel_plugin::voxel_component::{
    VoxelTerrainComponent, VoxelTerrainLayersComponent,
};
use serde_json::{json, Value};

mod common;

use common::regress_target::Target;
use common::screen::{level, stage, Object};
use common::settled_frames::settled_frames;

const SIZE: u32 = 128;
/// High over the ground, looking down at it: about 200 m of air to the middle.
const CAMERA: EditorCameraState = EditorCameraState {
    position: [0.0, 100.0, 0.0],
    yaw: 0.0,
    pitch: -0.5,
};

/// What makes the air thick.
#[derive(Clone, Copy, Debug)]
enum Air {
    /// The sky's aerial perspective, far denser than the authored air.
    AerialPerspective,
    /// A level-wide uniform fog.
    Fog,
}

impl Air {
    /// The level's objects for the air: clear, or thick enough that 200 m of
    /// it is plain to see.
    fn objects(self, thick: bool) -> Vec<Object> {
        let density = match (self, thick) {
            (Self::AerialPerspective, true) => 50.0,
            (Self::AerialPerspective, false) => 0.0,
            // The clear level under the fog keeps no haze of the sky's own.
            (Self::Fog, _) => 0.0,
        };
        let mut objects = vec![Object::new(
            "AtmosphereComponent",
            [0.0, 0.0, 0.0],
            json!({ "aerial_perspective_density": density, "aerial_haze_start_m": 0.0 }),
        )];
        if matches!(self, Self::Fog) && thick {
            let mut fog = serde_json::to_value(GlobalFogComponent::default()).unwrap();
            fog["follows_weather"] = json!(false);
            fog["extinction"] = json!(0.004);
            fog["height_falloff"] = json!(0.0);
            // It gives off its own light and scatters none, so what it adds
            // does not depend on what lies under it.
            fog["albedo"] = json!([0.0, 0.0, 0.0]);
            fog["emission"] = json!([0.0008, 0.0008, 0.0012]);
            objects.push(Object::new("GlobalFogComponent", [0.0, 0.0, 0.0], fog));
        }
        objects
    }
}

/// A flat slab of one grey, its top at `top`, giving off half of it so the
/// greys stay far apart.
fn slab(top: f64, grey: f32) -> Object {
    let material = json!({
        "base_color": [grey, grey, grey, 1.0], "metallic": 0.0, "roughness": 1.0,
        "emissive_color": [grey, grey, grey], "emissive_intensity": 0.5, "alpha": 1.0,
    });
    Object::block([0.0, top - 0.5, -500.0], [2000.0, 1.0, 2000.0], material)
}

/// A voxel plane; the test gives it its flat layers, whose top is the ground.
fn voxel_ground() -> [Object; 1] {
    [Object::new(
        "VoxelTerrainComponent",
        [0.0, 0.0, 0.0],
        serde_json::to_value(VoxelTerrainComponent::plane(4096.0)).unwrap(),
    )]
}

fn unbound_without_tonemap() -> Value {
    let mut volume = serde_json::to_value(PostProcessVolumeComponent::default()).unwrap();
    volume["unbound"] = json!(true);
    volume["tonemap_operator"] = json!("None");
    volume["bloom_enabled"] = json!(false);
    volume
}

#[test]
fn mesh_voxel_and_water_take_the_same_aerial_perspective_at_the_same_distance() {
    the_same_air_on_every_kind(Air::AerialPerspective);
}

#[test]
fn mesh_voxel_and_water_take_the_same_fog_at_the_same_distance() {
    the_same_air_on_every_kind(Air::Fog);
}

fn the_same_air_on_every_kind(air: Air) {
    let Some((device, queue)) = common::pictures::device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: {air:?} on every kind");
        return;
    };
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("Pulsar.toml"), "# a test project\n").unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());
    engine_state::register_default_settings();
    pipelines::ensure_project_pipelines();
    let target = Target::new(device, queue, SIZE);

    // The middle of the picture. Without a tone curve it is the scene's light.
    let seen = |name: &str, surface: &[Object], voxel: bool, thick: bool| -> [f32; 3] {
        let mut objects = air.objects(thick);
        objects.extend([
            Object {
                rotation: [-50.0, 20.0, 0.0],
                ..Object::new(
                    "LightComponent",
                    [0.0, 8.0, 0.0],
                    json!({
                        "general": { "light_type": "Directional" },
                        "intensity": { "intensity": 2.0 },
                    }),
                )
            },
            // No tone curve, and a fixed exposure.
            Object::new(
                "PostProcessVolumeComponent",
                [0.0, 0.0, 0.0],
                unbound_without_tonemap(),
            ),
        ]);
        objects.extend(surface.iter().map(|object| Object {
            class: object.class,
            position: object.position,
            rotation: object.rotation,
            scale: object.scale,
            properties: object.properties.clone(),
        }));
        let state = level(&objects);
        if voxel {
            let layers: Value =
                serde_json::to_value(VoxelTerrainLayersComponent::flat(0.0)).unwrap();
            let world = &mut *state.scene.world_mut();
            let id = format!("VoxelTerrainComponent {}", objects.len() - 1);
            ui_level_editor::scene_edit::components::add_component(
                world,
                &id,
                "VoxelTerrainLayersComponent".into(),
                layers,
            );
        }
        let mut renderer = stage(&state, CAMERA);
        target
            .until(&mut renderer, CAMERA, "the view", |renderer| {
                !renderer.debug_pass_activity().is_empty()
            })
            .unwrap();
        settled_frames(32, |_| target.frames(&mut renderer, CAMERA, 1));
        if let Some(folder) = std::env::var_os("SCREEN_DUMP_DIR") {
            let path = std::path::Path::new(&folder).join(format!("{air:?}_{name}_{thick}.png"));
            target.write(&path).unwrap();
        }
        let picture = target.pixels();
        let mut sum = [0.0; 3];
        let middle = SIZE / 2 - 8..SIZE / 2 + 8;
        for y in middle.clone() {
            for x in middle.clone() {
                let at = ((y * SIZE + x) * 4) as usize;
                for channel in 0..3 {
                    sum[channel] += f32::from(picture[at + channel]) / (255.0 * 256.0);
                }
            }
        }
        eprintln!("{air:?}, {name}, thick {thick}: {sum:?}");
        sum
    };
    let pair = |name: &str, surface: &[Object], voxel: bool| {
        (
            seen(name, surface, voxel, false),
            seen(name, surface, voxel, true),
        )
    };

    let dark = pair("dark mesh", &[slab(0.0, 0.05)], false);
    let bright = pair("bright mesh", &[slab(0.0, 0.8)], false);
    let mut kept = [0.0; 3];
    let mut added = [0.0; 3];
    for c in 0..3 {
        kept[c] = (bright.1[c] - dark.1[c]) / (bright.0[c] - dark.0[c]);
        added[c] = dark.1[c] - kept[c] * dark.0[c];
    }
    eprintln!("the air keeps {kept:?} and adds {added:?}");
    assert!(
        kept.iter().any(|k| *k < 0.8) && added[2] > 0.03,
        "the air is too thin here to compare anything: keeps {kept:?}, adds {added:?}"
    );

    let water = json!({
        "size": [2000.0, 12.0, 2000.0], "bounded": true,
        "wave_amplitude": 0.0, "wind_strength": 0.0,
        "caustics_enabled": false, "god_rays_intensity": 0.0,
    });
    let others = [
        ("middle mesh", pair("middle mesh", &[slab(0.0, 0.3)], false)),
        ("voxel ground", pair("voxel ground", &voxel_ground(), true)),
        (
            "water",
            pair(
                "water",
                &[
                    slab(-1.0, 0.8),
                    Object::new("WaterVolumeComponent", [0.0, 0.0, -500.0], water),
                ],
                false,
            ),
        ),
    ];
    let mut wrong = Vec::new();
    for (name, (clear, hazed)) in others {
        let expected: [f32; 3] = std::array::from_fn(|c| kept[c] * clear[c] + added[c]);
        eprintln!("{name}: expected {expected:?}, seen {hazed:?}");
        // The meshes themselves, measured the same way, are within 0.01.
        if (0..3).any(|c| (hazed[c] - expected[c]).abs() > 0.015) {
            wrong.push(format!("{name}: expected {expected:?}, seen {hazed:?}"));
        }
    }
    assert!(wrong.is_empty(), "the air differs: {wrong:#?}");
}

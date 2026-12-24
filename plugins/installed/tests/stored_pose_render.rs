//! A stored plant looks as an object of the same mesh and transform does: turned onto its side, upside
//! down, stretched and mirrored, near (its Clade against the object's geometry) and far (the same
//! impostor atlas). The editor's whole renderer draws both; the upright plant's difference between the
//! two is the measure the others are held to.
//!
//! Skipped (it says so) without a graphics adapter. `STORED_POSE_PICTURES`: a folder to write the
//! pictures into, stored and object side by side.

use installed_plugins as _;

#[path = "common/clade_plant.rs"]
mod clade_plant;
#[path = "common/impostor_scene.rs"]
#[allow(dead_code)]
mod impostor_scene;

use engine_backend::scene::SceneWorldExt;
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use engine_state::settings::ConfigValue;
use glam::{EulerRot, Quat, Vec3};
use helio_foliage_api::stats::{STORED_AS_IMPOSTORS, STORED_VG_INSTANCES};
use helio_foliage_api::PlacedInstance;
use impostor_scene::{add_object, add_object_at, add_sun, device, shipped_pipeline};
use installed_plugins::foliage_plugin::foliage_component::FoliageVolume;
use installed_plugins::meshes_plugin::meshes_component::host_part::impostor_runtime;
use installed_plugins::meshes_plugin::meshes_component::StaticMeshComponent;
use regress_target::Target;
use ui_level_editor::scene_edit::Transform;
use ui_level_editor::LevelEditorState;

#[path = "common/regress_target.rs"]
mod regress_target;

struct Pose {
    name: &'static str,
    /// Degrees, in a level's order (pitch, yaw, roll).
    rotation: [f32; 3],
    scale: [f32; 3],
}

const POSES: [Pose; 5] = [
    Pose {
        name: "upright",
        rotation: [0.0, 40.0, 0.0],
        scale: [1.0; 3],
    },
    Pose {
        name: "slope",
        rotation: [22.0, 90.0, 0.0],
        scale: [1.0; 3],
    },
    Pose {
        name: "cliff",
        rotation: [75.0, 20.0, 10.0],
        scale: [1.0; 3],
    },
    Pose {
        name: "hanging",
        rotation: [165.0, -60.0, 0.0],
        scale: [1.0, 1.3, 0.8],
    },
    Pose {
        name: "mirrored",
        rotation: [50.0, 10.0, -30.0],
        scale: [-1.0, 1.0, 1.0],
    },
];

const HEIGHT_ABOVE: f64 = 20.0;

fn sun(state: &mut LevelEditorState) {
    let mut sun = Transform::default();
    sun.rotation = [-50.0, 35.0, 0.0].into();
    add_sun(state, sun);
}

/// A level with the stored volume.
fn stored_level() -> LevelEditorState {
    let mut state = LevelEditorState::new();
    let id = add_object(&mut state, "stand");
    {
        let mut world = state.scene.world_mut();
        let object = world.entity_for(&id).expect("the object");
        let layer = FoliageVolume {
            file: clade_plant::STAND_FILE.into(),
            enabled: true,
            ..Default::default()
        };
        let entity =
            pulsar_world_registry::attach_value(&mut world, object, layer).expect("the volume");
        let on = Box::new(true);
        pulsar_world_registry::values::set_world_component_property(
            "FoliageVolume",
            &mut world,
            entity,
            "virtual_geometry",
            on,
        )
        .unwrap_or_else(|_| panic!("virtual_geometry was not set"));
    }
    sun(&mut state);
    state
}

/// A level with one object of the plant's mesh.
fn object_level(pose: &Pose) -> LevelEditorState {
    let mut state = LevelEditorState::new();
    let mut transform = Transform::default();
    transform.position = [0.0, HEIGHT_ABOVE, 0.0].into();
    transform.rotation = pose.rotation;
    transform.scale = pose.scale;
    let id = add_object_at(&mut state, "tree", transform);
    {
        let mut world = state.scene.world_mut();
        let object = world.entity_for(&id).expect("the object");
        let mesh = StaticMeshComponent {
            impostor: true,
            ..StaticMeshComponent::for_mesh_asset(clade_plant::MESH_FILE)
        };
        pulsar_world_registry::attach_value(&mut world, object, mesh).expect("the mesh");
    }
    sun(&mut state);
    state
}

fn renderer(state: &LevelEditorState) -> HelioRenderer {
    let mut renderer = HelioRenderer::new(state.scene.shared_scene());
    renderer
        .editor_mailbox()
        .set_render_pipeline(Some(shipped_pipeline()));
    renderer.editor_mailbox().set_viewport_realtime(false);
    renderer.set_camera_jitter_override(Some([0.0, 0.0]));
    renderer.set_frame_delta_override(Some(1.0 / 60.0));
    renderer
}

fn stat(renderer: &HelioRenderer, name: &'static str) -> u64 {
    renderer
        .frame_stats()
        .and_then(|stats| stats.get(name))
        .unwrap_or(0)
}

/// The pictures from `cameras` (near, far), each once `drawn` says the plant is drawn as it is there.
fn pictures(
    target: &Target,
    state: &LevelEditorState,
    cameras: [EditorCameraState; 2],
    drawn: impl Fn(&HelioRenderer, bool) -> bool,
) -> [Vec<u8>; 2] {
    let mut renderer = renderer(state);
    target
        .until(
            &mut renderer,
            cameras[1],
            "the atlas was not resident",
            |renderer| {
                impostor_runtime(renderer).is_some_and(|runtime| !runtime.ready().is_empty())
            },
        )
        .unwrap();
    [(cameras[0], true), (cameras[1], false)].map(|(camera, near)| {
        let mut still = 0;
        target
            .until(
                &mut renderer,
                camera,
                "the plant did not land",
                |renderer| {
                    still = if drawn(renderer, near) { still + 1 } else { 0 };
                    still > 8
                },
            )
            .unwrap();
        target.frames(&mut renderer, camera, 96);
        impostor_scene::read_texture(
            &target.device,
            &target.queue,
            &target.texture,
            wgpu::TextureAspect::All,
        )
    })
}

/// How far two pictures of a plant are apart: pixels that differ clearly, over the pixels the plant covers
/// (where the object's picture is not the sky's).
fn apart(a: &[u8], b: &[u8]) -> f64 {
    let colours = |p: &[u8]| -> Vec<[i32; 3]> {
        p.chunks_exact(4)
            .map(|p| [p[0], p[1], p[2]].map(i32::from))
            .collect()
    };
    let (a, b) = (colours(a), colours(b));
    let differ = |p: &[i32; 3], q: &[i32; 3], by: i32| (0..3).any(|i| (p[i] - q[i]).abs() > by);
    // The sky changes along a column only slowly: a row's first pixel is its sky.
    let side = clade_plant::SIZE as usize;
    let covered = b
        .iter()
        .enumerate()
        .filter(|(i, p)| differ(p, &b[i / side * side], 24))
        .count();
    assert!(
        covered > 100,
        "the object is not in the picture: {covered} pixels"
    );
    let off = a.iter().zip(&b).filter(|(p, q)| differ(p, q, 24)).count();
    off as f64 / covered as f64
}

#[test]
fn a_stored_plant_looks_as_an_object_of_its_transform() {
    let Some((device, queue)) = device() else {
        eprintln!("skipped: no graphics adapter");
        return;
    };
    println!("on {}", device.adapter_info().name);
    let folder = tempfile::tempdir().expect("a project folder");
    let project = folder.path();
    engine_state::EngineContext::new().set_global();
    pulsar_settings::register_all_settings(engine_state::global_config());
    engine_state::set_project_path(project.to_string_lossy().into_owned());
    // Plants that hang are seen from under their base: the atlas has views from all around.
    for (key, value) in [
        ("switch_size", ConfigValue::Int(clade_plant::SWITCH_SIZE)),
        ("bake_views_from", ConfigValue::String("sphere".into())),
    ] {
        engine_state::settings::renderer_settings::set(
            engine_state::global_config(),
            "impostors",
            key,
            value,
        )
        .unwrap_or_else(|error| panic!("impostors.{key}: {error:?}"));
    }
    let stand = clade_plant::write_plant(project).expect("the plant");
    let target = Target::new(device, queue, clade_plant::SIZE);
    let handover = stand.handover(std::f32::consts::FRAC_PI_4);

    let mut measured = Vec::new();
    for pose in &POSES {
        let [pitch, yaw, roll] = pose.rotation.map(f32::to_radians);
        let turn = Quat::from_euler(EulerRot::YXZ, yaw, pitch, roll);
        let placed = PlacedInstance::new(
            0,
            [0.0, HEIGHT_ABOVE, 0.0],
            turn,
            Vec3::from_array(pose.scale),
        );
        clade_plant::write_stand(project, &stand, [placed]).expect("the stand");
        // Both cameras look level at the plant's middle.
        let middle = placed.matrix() * Vec3::Y * stand.height * 0.5;
        let middle = [middle.x, middle.y + HEIGHT_ABOVE as f32, middle.z].map(f64::from);
        let camera = |away: f64| EditorCameraState {
            position: [middle[0], middle[1], middle[2] + away],
            yaw: 0.0,
            pitch: 0.0,
        };
        let cameras = [camera(handover * 0.4), camera(handover * 1.6)];
        let stored = pictures(&target, &stored_level(), cameras, |renderer, near| {
            let (clades, impostors) = (
                stat(renderer, STORED_VG_INSTANCES),
                stat(renderer, STORED_AS_IMPOSTORS),
            );
            if near {
                clades > 0 && impostors == 0
            } else {
                clades == 0 && impostors == 1
            }
        });
        let object = pictures(&target, &object_level(pose), cameras, |_, _| true);
        let [near, far] = [0, 1].map(|i| apart(&stored[i], &object[i]));
        println!(
            "{}: near {near:.4}, far {far:.4} of the plant's pixels differ",
            pose.name
        );
        if let Some(folder) = std::env::var_os("STORED_POSE_PICTURES") {
            for (i, distance) in ["near", "far"].into_iter().enumerate() {
                let side = clade_plant::SIZE;
                let both = image::RgbaImage::from_fn(side * 2, side, |x, y| {
                    let from = if x < side { &stored[i] } else { &object[i] };
                    let at = ((y * side + x % side) * 4) as usize;
                    image::Rgba([from[at], from[at + 1], from[at + 2], 255])
                });
                let file =
                    std::path::Path::new(&folder).join(format!("{}_{distance}.png", pose.name));
                both.save(file).expect("the picture");
            }
        }
        measured.push((pose.name, near, far));
    }
    let (_, near, far) = measured[0];
    for (name, n, f) in &measured {
        assert!(
            *n < near * 1.5 + 0.05,
            "{name}: near {n:.4} against {near:.4} upright"
        );
        assert!(
            *f < far * 1.5 + 0.05,
            "{name}: far {f:.4} against {far:.4} upright"
        );
    }
}

//! A town seen from a kilometre away: a level that streams, with what stands for
//! its far places, is nearly the picture of the level that is there as a whole,
//! also with leaves and window panes, and once play destroyed some of it.
//!
//! Skipped (it says so) without a graphics adapter. `FAR_SQUARES_PICTURES`: a
//! folder to write the pictures into.

use installed_plugins as _;

mod common;
use common::impostor_scene::{add_sun, read_texture, shipped_pipeline, FORMAT};
use common::pictures::device;
use common::settled_frames::settled_frames;
use engine_backend::scene::level_streaming::squares::bake::bake_level;
use engine_backend::scene::level_streaming::squares::FarSquares;
use engine_backend::scene::level_streaming::LevelStreaming;
use engine_backend::scene::{RuntimeLevel, SceneWorldExt};
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use engine_fs::virtual_fs::{canonicalize, write_file};
use helio_mesh_api::{MeshUpload, PackedVertex};
use installed_plugins::meshes_plugin::meshes_component::mesh_cache::{
    write_mesh_asset, ImportedSurfaceMaterial, MeshAssetUpload, MeshLocalBounds, MeshMaterialSlot,
    MeshSection,
};
use plugin_editor_api::{SourceAlpha, SourceFactors, SourceImage, SourceImageRole, SourceSurface};
use pulsar_class::ClassRegistry;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use ui_level_editor::scene_edit::Transform;
use ui_level_editor::LevelEditorState;

const SIZE: [u32; 2] = [640, 360];
/// Frames between the steps of a picture, and with every pipeline there before
/// it is taken.
const SETTLE: usize = 24;
/// The camera looks along -Z, and the town begins at 1000 m.
const EYE: [f64; 3] = [0.0, 90.0, 2000.0];

/// A box of 1 m on its bottom, of one colour.
fn write_box(project: &Path, file: &str, colour: [f32; 3]) {
    write_box_of(project, file, [colour[0], colour[1], colour[2], 1.0], "");
}

/// [`write_box`] of a colour with an alpha, or of a material of the project.
fn write_box_of(project: &Path, file: &str, colour: [f32; 4], material: &str) {
    let mut vertices = Vec::new();
    for axis in 0..3 {
        for side in [-1.0_f32, 1.0] {
            let normal =
                glam::Vec3::from_array([0, 1, 2].map(|i| if i == axis { side } else { 0.0 }));
            let along = glam::Vec3::from_array([0, 1, 2].map(|i| f32::from(i == (axis + 1) % 3)));
            let up = normal.cross(along);
            for [u, v] in [
                [0.0, 0.0],
                [1.0, 0.0],
                [1.0, 1.0],
                [0.0, 0.0],
                [1.0, 1.0],
                [0.0, 1.0],
            ] {
                let at = (normal + along * (2.0 * u - 1.0) + up * (2.0 * v - 1.0)) * 0.5;
                let at = at + glam::Vec3::Y * 0.5;
                vertices.push(PackedVertex::from_components(
                    at.into(),
                    normal.into(),
                    [u, v],
                    along.into(),
                    1.0,
                ));
            }
        }
    }
    let indices: Vec<u32> = (0..vertices.len() as u32).collect();
    let asset = MeshAssetUpload {
        sections: vec![MeshSection {
            first_index: 0,
            index_count: indices.len() as u32,
            material_slot: 0,
        }],
        geometry: MeshUpload { vertices, indices },
        material_slots: vec![MeshMaterialSlot {
            source_material: None,
            name: "surface".into(),
            surface: ImportedSurfaceMaterial {
                base_color: colour,
                roughness: 0.9,
                metallic: 0.0,
                alpha: colour[3],
                ..Default::default()
            },
            material_asset: material.into(),
        }],
        bounds: MeshLocalBounds {
            min: [-0.5, 0.0, -0.5],
            max: [0.5, 1.0, 0.5],
            is_empty: false,
        },
        settings: Default::default(),
    };
    write_mesh_asset(asset, &project.join(file)).expect("the mesh");
}

fn object(id: String, mesh: &str, at: [f64; 3], turn: f64, scale: [f64; 3]) -> Value {
    json!({
        "id": id, "name": id, "object_type": "Empty",
        "transform": { "position": at, "rotation": [0.0, turn, 0.0], "scale": scale },
        "visible": true, "locked": false, "props": {},
        "component_instances":
            [{ "class_name": "StaticMeshComponent", "data": { "mesh_asset": mesh } }],
    })
}

/// The boxes that a town is of.
const HOUSES: [&str; 3] = ["red.mesh", "white.mesh", "blue.mesh"];
const GARDENS: [&str; 3] = ["leaves.mesh", "white.mesh", "glass.mesh"];

/// 900 houses of three kinds over 2 km, on a plain.
fn town(project: &Path, kinds: [&str; 3]) -> Vec<u8> {
    write_box(project, "red.mesh", [0.5, 0.08, 0.05]);
    write_box(project, "white.mesh", [0.7, 0.7, 0.65]);
    write_box(project, "blue.mesh", [0.05, 0.1, 0.4]);
    write_box(project, "plain.mesh", [0.12, 0.25, 0.08]);
    let plain = object(
        "plain".into(),
        "plain.mesh",
        [0.0, -1.0, 0.0],
        0.0,
        [6000.0, 1.0, 6000.0],
    );
    let mut objects = vec![plain];
    for n in 0..900_u32 {
        let place = |n: u32| (f64::from(n) + 0.5) * 2000.0 / 30.0 - 1000.0;
        let any = |seed: u32| f64::from(n.wrapping_mul(seed) % 97) / 97.0;
        let at = [place(n % 30), 0.0, place(n / 30)];
        let scale = [
            14.0 + 10.0 * any(31),
            12.0 + 40.0 * any(57),
            12.0 + 8.0 * any(41),
        ];
        let mesh = kinds[(n.wrapping_mul(7) % 11 % 3) as usize];
        objects.push(object(format!("house{n}"), mesh, at, 90.0 * any(23), scale));
    }
    json!({
        "version": "2.3", "objects": objects, "components": {}, "metadata": {},
        "world_settings": {
            "level_streaming": true, "streaming_cell_size": 64.0, "streaming_load_range": 256.0,
        },
    })
    .to_string()
    .into_bytes()
}

/// Boxes of leaves, with holes between them, and of glass.
fn write_gardens(project: &Path) {
    let image = project.join("leaves.png");
    let leaves = image::RgbaImage::from_fn(256, 256, |x, y| {
        let is_there = (x / 16 + y / 16) % 2 == 0;
        image::Rgba([60, 150, 40, if is_there { 255 } else { 0 }])
    });
    leaves.save(&image).expect("the picture of leaves");
    let surface = SourceSurface {
        slot: 0,
        name: "leaves".into(),
        images: vec![SourceImage::new(SourceImageRole::BaseColor, image)],
        factors: Some(SourceFactors {
            alpha: SourceAlpha::Mask { cutoff: 0.5 },
            roughness: 0.9,
            double_sided: true,
            ..SourceFactors::default()
        }),
        double_sided: true,
        vertex_colors: false,
    };
    let writer = ["pulsar.shader.material_from_images".to_owned()];
    let file = project.join("leaves.mesh");
    let mut missing = Vec::new();
    let (_, materials) = asset_import::companion::run_companions(
        &writer,
        project,
        &file,
        &file,
        &[surface],
        &mut missing,
    );
    assert_eq!(missing, [""; 0]);
    write_box_of(project, "leaves.mesh", [1.0; 4], &materials[0].1);
    write_box_of(project, "glass.mesh", [0.1, 0.2, 0.6, 0.6], "");
}

/// How the level is there.
enum How {
    Whole,
    Streams(Option<FarSquares>),
}

/// What the camera at [`EYE`] sees of the level.
/// Play destroyed the objects of `gone`, once all was to be seen.
fn picture(
    gpu: &(wgpu::Device, wgpu::Queue),
    level: &Path,
    how: How,
    gone: &[String],
    name: &str,
) -> Vec<u8> {
    let (device, queue) = gpu;
    let mut state = LevelEditorState::new();
    let mut sun = Transform::default();
    sun.rotation = [-45.0, 215.0, 0.0];
    add_sun(&mut state, sun);
    let mut prepared = RuntimeLevel::prepare(level, &ClassRegistry::default()).expect("a level");
    let mut streaming = None;
    if let How::Streams(squares) = how {
        let mut cells = prepared
            .split_for_streaming(&Default::default())
            .expect("it streams");
        cells.show_far(squares);
        streaming = Some(LevelStreaming::new(cells));
    }
    RuntimeLevel::apply_prepared(prepared, &mut state.scene.world_mut()).expect("it plays");
    let mut renderer = HelioRenderer::new(state.scene.shared_scene());
    renderer
        .editor_mailbox()
        .set_render_pipeline(Some(shipped_pipeline()));
    renderer.editor_mailbox().set_viewport_realtime(false);
    renderer.set_camera_jitter_override(Some([0.0, 0.0]));
    renderer.set_frame_delta_override(Some(1.0 / 60.0));
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("far-squares"),
        size: wgpu::Extent3d {
            width: SIZE[0],
            height: SIZE[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&Default::default());
    let mut draw = |frame: usize| {
        if frame == SETTLE {
            let mut world = state.scene.world_mut();
            for id in gone {
                match (world.entity_for(id), &mut streaming) {
                    (Some(entity), _) => world.despawn_tree(entity),
                    (None, Some(streaming)) => streaming.destroy(&world, id),
                    (None, None) => panic!("{id} is not there"),
                };
            }
        }
        if frame == SETTLE + 1 && !gone.is_empty() {
            // What workers do takes its time, however few frames there are.
            std::thread::sleep(Duration::from_secs(5));
        }
        if let Some(streaming) = &mut streaming {
            streaming.step(&mut state.scene.world_mut(), &[EYE], Duration::MAX);
        }
        // A still camera lets the renderer skip frames.
        renderer.set_editor_camera_state(EditorCameraState {
            position: EYE,
            yaw: if frame % 2 == 0 { 1e-5 } else { 0.0 },
            pitch: -0.05,
        });
        renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
        renderer.render_frame(device, queue, &view, SIZE[0], SIZE[1], FORMAT);
        let mut world = state.scene.world_mut();
        assert!(
            world.resolve_assets_blocking(Duration::from_secs(60)),
            "assets are missing"
        );
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("the device is alive");
    };
    for frame in 0..SETTLE * 2 {
        draw(frame);
    }
    // A frame draws without the pipelines that still compile, glass included,
    // and a driver can take longer for one than any count of frames. What was
    // compiled for one picture is quick to make for the next one of the device.
    println!(
        "{name}: {} pipelines compile after {} frames",
        helio_core::compile::in_flight(),
        SETTLE * 2
    );
    let mut frame = SETTLE * 2;
    settled_frames(SETTLE, |_| {
        draw(frame);
        frame += 1;
    });
    if let Some(streaming) = &streaming {
        let (cells, all) = streaming.cells();
        let (shown, there) = streaming.far_squares();
        println!("{name}: {cells} of {all} cells, {shown} of {there} squares are shown");
    }
    let pixels = read_texture(device, queue, &texture, wgpu::TextureAspect::All);
    if let Some(folder) = std::env::var_os("FAR_SQUARES_PICTURES") {
        image::RgbaImage::from_raw(SIZE[0], SIZE[1], pixels.clone())
            .expect("a whole frame")
            .save(Path::new(&folder).join(format!("{name}.png")))
            .expect("the picture");
    }
    pixels
}

/// The share of pixels that differ clearly, and the mean difference in steps of
/// 255.
fn apart(a: &[u8], b: &[u8]) -> (f64, f64) {
    let pixels = a.chunks_exact(4).zip(b.chunks_exact(4));
    let differences = pixels.map(|(p, q)| (0..3).map(|i| p[i].abs_diff(q[i])).max());
    let differences: Vec<u8> = differences.flatten().collect();
    let count = differences.len() as f64;
    let clear = differences.iter().filter(|it| **it > 24).count();
    let sum: f64 = differences.iter().map(|it| f64::from(*it)).sum();
    (clear as f64 / count, sum / count)
}

/// The pictures of a town of `kinds` without the houses `gone`, as a whole, with
/// far squares and without them: with them it is at least `times` nearer to the
/// whole.
fn compare(kinds: [&str; 3], gone: &[String], times: f64, name: &str) {
    // A process has one project.
    static OPEN: Mutex<()> = Mutex::new(());
    let _open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(gpu) = device() else {
        eprintln!("skipped: no graphics adapter");
        return;
    };
    let folder = tempfile::tempdir().expect("a project folder");
    let project = canonicalize(folder.path()).expect("it is there");
    engine_state::EngineContext::new().set_global();
    pulsar_settings::register_all_settings(engine_state::global_config());
    engine_state::set_project_path(project.to_string_lossy().into_owned());
    write_gardens(&project);
    let bytes = town(&project, kinds);
    let level = project.join("town.level");
    write_file(&level, &bytes).expect("the level");
    let made = bake_level(&bytes, &ClassRegistry::default(), &project, &|| false);
    let made = made.expect("nobody stops it").expect("it has squares");
    assert_eq!(made.warnings, [""; 0]);

    let whole = picture(&gpu, &level, How::Whole, gone, &format!("{name}_whole"));
    let with = picture(
        &gpu,
        &level,
        How::Streams(Some(made.squares)),
        gone,
        &format!("{name}_with_squares"),
    );
    let without = picture(
        &gpu,
        &level,
        How::Streams(None),
        gone,
        &format!("{name}_without_squares"),
    );
    let (with, without) = (apart(&whole, &with), apart(&whole, &without));
    println!("from the whole level: {with:?} with squares, {without:?} without");
    assert!(without.0 > 0.02, "the town is hardly in the picture");
    assert!(with.0 < without.0 / times && with.1 < without.1 / times);
}

#[test]
fn a_streaming_town_is_seen_from_a_kilometre_away() {
    compare(HOUSES, &[], 4.0, "town");
}

/// Leaves and panes are to be seen too, and what play destroyed is not. Most of
/// the difference is glass: it is solid in a stand-in.
#[test]
fn gardens_and_glass_are_seen_and_what_is_destroyed_is_not() {
    let gone = (0..900).filter(|n| n % 30 > 14 && n / 30 > 20);
    let gone: Vec<String> = gone.map(|n| format!("house{n}")).collect();
    // Glass is solid from far away, so the gardens come less near than the town:
    // 2.3 times in software, 1.9 times on Metal.
    compare(GARDENS, &gone, 1.8, "gardens");
}

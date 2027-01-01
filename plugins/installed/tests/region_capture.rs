//! Pictures of a textured town that streams, in daylight: from above and from a
//! street, each without and with what stands for its far places.
//!
//! A capture, not a check. It writes into `JOB_OUT`, or skips without it.

use installed_plugins as _;

mod common;
use common::impostor_scene::{add_object, add_sun, device, read_texture, shipped_pipeline, FORMAT};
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
use std::time::Duration;
use ui_level_editor::commands::{execute_command, SceneCommand};
use ui_level_editor::scene_edit::Transform;
use ui_level_editor::LevelEditorState;

/// Drawn at twice the size of the picture, which smooths the edges.
const DRAWN: [u32; 2] = [3840, 2160];
const PICTURE: [u32; 2] = [1920, 1080];
/// Frames in a row with every pipeline there, so that the exposure has settled.
const FRAMES: usize = 180;
/// One block of the town and its streets.
const BLOCK: f64 = 2000.0 / 30.0;

fn noise(x: u32, y: u32) -> i32 {
    let mut n = x.wrapping_mul(374_761_393) ^ y.wrapping_mul(668_265_263);
    n = (n ^ (n >> 13)).wrapping_mul(1_274_126_177);
    ((n >> 16) % 17) as i32 - 8
}

fn shade(colour: [u8; 3], by: i32) -> image::Rgba<u8> {
    let [r, g, b] = colour.map(|c| (i32::from(c) + by).clamp(0, 255) as u8);
    image::Rgba([r, g, b, 255])
}

/// A wall of `columns` by `floors` windows over bricks.
fn wall(brick: [u8; 3], columns: u32, floors: u32) -> image::RgbaImage {
    image::RgbaImage::from_fn(512, 512, |x, y| {
        let (u, v) = ((x * columns) % 512, (y * floors) % 512);
        let (inside, frame) = (
            (150..362).contains(&u) && (120..390).contains(&v),
            (130..382).contains(&u) && (100..410).contains(&v),
        );
        if inside {
            let lit = (u + v / 2) % 180 < 60;
            shade(
                if lit { [120, 150, 175] } else { [55, 72, 92] },
                noise(x, y) / 2,
            )
        } else if frame {
            shade([215, 210, 200], noise(x, y) / 2)
        } else {
            let row = y / 12;
            let mortar = y % 12 < 2 || (x + (row % 2) * 16) % 32 < 2;
            let by = noise((x + (row % 2) * 16) / 32, row) * 2 + noise(x, y);
            shade(if mortar { [170, 162, 150] } else { brick }, by)
        }
    })
}

fn roof() -> image::RgbaImage {
    image::RgbaImage::from_fn(256, 256, |x, y| {
        let seam = y % 32 < 3;
        shade(
            if seam { [60, 52, 50] } else { [105, 80, 70] },
            noise(x, y) * 2,
        )
    })
}

/// A block of grass with a pavement and half a street on each side.
fn ground() -> image::RgbaImage {
    image::RgbaImage::from_fn(512, 512, |x, y| {
        let edge = x.min(511 - x).min(y).min(511 - y);
        let line = (x.min(511 - x) < 2 && (y / 24) % 2 == 0 && (60..452).contains(&y))
            || (y.min(511 - y) < 2 && (x / 24) % 2 == 0 && (60..452).contains(&x));
        if line {
            shade([215, 200, 120], noise(x, y))
        } else if edge < 40 {
            shade([82, 84, 88], noise(x, y))
        } else if edge < 58 {
            shade(
                [170, 168, 160],
                noise(x, y) + if (x % 16 < 1) || (y % 16 < 1) { -30 } else { 0 },
            )
        } else {
            shade([78, 118, 52], noise(x, y) * 2 + noise(x / 24, y / 24) * 2)
        }
    })
}

/// A material of the project that shows `picture`.
fn material(project: &Path, name: &str, picture: image::RgbaImage) -> String {
    let image = project.join(format!("{name}.png"));
    picture.save(&image).expect("the texture");
    let surface = SourceSurface {
        slot: 0,
        name: name.into(),
        images: vec![SourceImage::new(SourceImageRole::BaseColor, image)],
        factors: Some(SourceFactors {
            alpha: SourceAlpha::Opaque,
            roughness: 0.9,
            ..SourceFactors::default()
        }),
        double_sided: false,
    };
    let writer = ["pulsar.shader.material_from_images".to_owned()];
    let file = project.join(format!("{name}.mesh"));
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
    materials[0].1.clone()
}

/// A box of 1 m on its bottom. Its sides show `sides`, upright, and its top
/// `top`, each repeated `repeat` times across.
fn write_box(project: &Path, file: &str, sides: &str, top: &str, repeat: f32) {
    let mut vertices = Vec::new();
    let mut sections = Vec::new();
    // The sides first, then the top and the bottom.
    for (slot, axes) in [(0, &[0, 2][..]), (1, &[1][..])] {
        let first = vertices.len() as u32;
        for &axis in axes {
            for side in [-1.0_f32, 1.0] {
                let normal =
                    glam::Vec3::from_array([0, 1, 2].map(|i| if i == axis { side } else { 0.0 }));
                let along =
                    glam::Vec3::from_array([0, 1, 2].map(|i| f32::from(i == (axis + 1) % 3)));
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
                    let uv = match axis {
                        0 => [at.z + 0.5, 1.0 - at.y],
                        1 => [at.x + 0.5, at.z + 0.5],
                        _ => [at.x + 0.5, 1.0 - at.y],
                    };
                    let tangent = if axis == 0 {
                        glam::Vec3::Z
                    } else {
                        glam::Vec3::X
                    };
                    vertices.push(PackedVertex::from_components(
                        at.into(),
                        normal.into(),
                        [uv[0] * repeat, uv[1] * repeat],
                        tangent.into(),
                        1.0,
                    ));
                }
            }
        }
        sections.push(MeshSection {
            first_index: first,
            index_count: vertices.len() as u32 - first,
            material_slot: slot,
        });
    }
    let indices: Vec<u32> = (0..vertices.len() as u32).collect();
    let material_slots = [sides, top]
        .map(|material| MeshMaterialSlot {
            source_material: None,
            name: "surface".into(),
            surface: ImportedSurfaceMaterial {
                base_color: [1.0; 4],
                roughness: 0.9,
                metallic: 0.0,
                alpha: 1.0,
                ..Default::default()
            },
            material_asset: material.into(),
        })
        .into();
    let asset = MeshAssetUpload {
        sections,
        geometry: MeshUpload { vertices, indices },
        material_slots,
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

/// 900 buildings of three kinds, each in a block of its own, on a plain.
fn town(project: &Path) -> Vec<u8> {
    let top = material(project, "roof", roof());
    let grass = material(project, "ground", ground());
    let houses = ["red.mesh", "sand.mesh", "slate.mesh"];
    let walls = [
        ("red_wall", wall([150, 66, 50], 3, 4)),
        ("sand_wall", wall([188, 160, 112], 4, 5)),
        ("slate_wall", wall([96, 110, 126], 5, 6)),
    ];
    for (mesh, (name, picture)) in houses.iter().zip(walls) {
        let side = material(project, name, picture);
        write_box(project, mesh, &side, &top, 1.0);
    }
    // 90 blocks across the 6 km of the plain.
    write_box(project, "plain.mesh", &grass, &grass, 90.0);
    let plain = object(
        "plain".into(),
        "plain.mesh",
        [0.0, -1.0, 0.0],
        0.0,
        [6000.0, 1.0, 6000.0],
    );
    let mut objects = vec![plain];
    for n in 0..900_u32 {
        let place = |n: u32| (f64::from(n) + 0.5) * BLOCK - 1000.0;
        let any = |seed: u32| f64::from(n.wrapping_mul(seed) % 97) / 97.0;
        let at = [place(n % 30), 0.0, place(n / 30)];
        let scale = [
            22.0 + 14.0 * any(31),
            14.0 + 34.0 * any(57) * any(13),
            22.0 + 12.0 * any(41),
        ];
        let mesh = houses[(n.wrapping_mul(7) % 11 % 3) as usize];
        let turn = 90.0 * f64::from(n.wrapping_mul(23) % 4);
        objects.push(object(format!("house{n}"), mesh, at, turn, scale));
    }
    json!({
        "version": "2.3", "objects": objects, "components": {}, "metadata": {},
        "world_settings": {
            "level_streaming": true, "streaming_cell_size": 64.0, "streaming_load_range": 384.0,
        },
    })
    .to_string()
    .into_bytes()
}

/// The sun and a sky without clouds.
fn daylight(state: &mut LevelEditorState, strength: f32) {
    let mut sun = Transform::default();
    sun.rotation = [-45.0, 215.0, 0.0];
    let sun = add_sun(state, sun);
    let brighter = execute_command(
        state,
        SceneCommand::SetComponentProperty {
            id: sun,
            class_name: "LightComponent".into(),
            component_index: 0,
            prop_name: "intensity".into(),
            value: Box::new(strength),
        },
    );
    assert!(brighter.changed);
    let sky = add_object(state, "sky");
    let added = execute_command(
        state,
        SceneCommand::AddComponent {
            id: sky.clone(),
            class_name: "AtmosphereComponent".into(),
            value: None,
        },
    );
    assert!(added.changed);
    execute_command(
        state,
        SceneCommand::SetComponentProperty {
            id: sky,
            class_name: "AtmosphereComponent".into(),
            component_index: 0,
            prop_name: "clouds_enabled".into(),
            value: Box::new(false),
        },
    );
}

fn picture(
    gpu: &(wgpu::Device, wgpu::Queue),
    level: &Path,
    squares: Option<FarSquares>,
    eye: [f64; 3],
    pitch: f32,
    sun: f32,
    file: &Path,
) {
    let (device, queue) = gpu;
    let mut state = LevelEditorState::new();
    daylight(&mut state, sun);
    let mut prepared = RuntimeLevel::prepare(level, &ClassRegistry::default()).expect("a level");
    let mut cells = prepared
        .split_for_streaming(&Default::default())
        .expect("it streams");
    cells.show_far(squares);
    let mut streaming = LevelStreaming::new(cells);
    RuntimeLevel::apply_prepared(prepared, &mut state.scene.world_mut()).expect("it plays");
    let mut renderer = HelioRenderer::new(state.scene.shared_scene());
    // The game's view: no grid, axis lines or icons.
    renderer.set_editor_overlays(false);
    renderer
        .editor_mailbox()
        .set_render_pipeline(Some(shipped_pipeline()));
    renderer.editor_mailbox().set_viewport_realtime(false);
    renderer.set_frame_delta_override(Some(0.1));
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("region-capture"),
        size: wgpu::Extent3d {
            width: DRAWN[0],
            height: DRAWN[1],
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
    let mut frame = 0_usize;
    settled_frames(FRAMES, |_| {
        frame += 1;
        streaming.step(&mut state.scene.world_mut(), &[eye], Duration::MAX);
        // A still camera lets the renderer skip frames.
        renderer.set_editor_camera_state(EditorCameraState {
            position: eye,
            yaw: if frame % 2 == 0 { 1e-5 } else { 0.0 },
            pitch,
        });
        renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
        renderer.render_frame(device, queue, &view, DRAWN[0], DRAWN[1], FORMAT);
        let mut world = state.scene.world_mut();
        assert!(
            world.resolve_assets_blocking(Duration::from_secs(60)),
            "assets are missing"
        );
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("the device is alive");
    });
    let (cells, all) = streaming.cells();
    let (shown, there) = streaming.far_squares();
    println!(
        "{}: {cells} of {all} cells, {shown} of {there} squares",
        file.display()
    );
    let pixels = read_texture(device, queue, &texture, wgpu::TextureAspect::All);
    let drawn = image::RgbaImage::from_raw(DRAWN[0], DRAWN[1], pixels).expect("a whole frame");
    let mut small = image::imageops::resize(
        &drawn,
        PICTURE[0],
        PICTURE[1],
        image::imageops::FilterType::Triangle,
    );
    small.pixels_mut().for_each(|p| p[3] = 255);
    small.save(file).expect("the picture");
}

#[test]
fn a_town_in_daylight_with_and_without_its_far_places() {
    let Some(out) = std::env::var_os("JOB_OUT") else {
        eprintln!("skipped: no JOB_OUT");
        return;
    };
    let out = Path::new(&out);
    let gpu = device().expect("a graphics adapter");
    let folder = tempfile::tempdir().expect("a project folder");
    let project = canonicalize(folder.path()).expect("it is there");
    engine_state::EngineContext::new().set_global();
    pulsar_settings::register_all_settings(engine_state::global_config());
    engine_state::set_project_path(project.to_string_lossy().into_owned());
    let bytes = town(&project);
    let level = project.join("town.level");
    write_file(&level, &bytes).expect("the level");
    // The street at x = 0 runs the whole way.
    let views = [
        ("from_above", [0.0, 180.0, 900.0], -0.22_f32),
        ("from_the_street", [0.0, 4.0, 700.0], 0.04),
    ];
    for (name, eye, pitch) in views {
        // Two strengths of sun, to have one that is as bright as a day.
        for sun in [14.0_f32, 28.0] {
            let made = bake_level(&bytes, &ClassRegistry::default(), &project, &|| false);
            let made = made.expect("nobody stops it").expect("it has squares");
            println!("{name}: warnings {:?}", made.warnings);
            let file = |how: &str| out.join(format!("{name}_sun{sun}_{how}.png"));
            picture(&gpu, &level, None, eye, pitch, sun, &file("far_off"));
            picture(
                &gpu,
                &level,
                Some(made.squares),
                eye,
                pitch,
                sun,
                &file("far_on"),
            );
        }
    }
}

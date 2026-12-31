//! Mesh instance sets end to end, headless (`docs/public/docs/engine-dev/geometry/mesh-instance-sets.md`):
//! an `InstancedMeshComponent` and its `.meshinstances` file draw, through the
//! editor's real `HelioRenderer`, the picture as many objects with a static
//! mesh each draw. Turned, stretched, sheared by their parent and mirrored
//! placements, over a ground, in the sun's shadow; with virtual geometry and
//! without.
//!
//! No adapter, or one without the virtual-geometry device limits: skipped. Set
//! `RENDER_ACCEPTANCE_DUMP_DIR` to write the frames as PNGs.

#![expect(clippy::disallowed_methods)]

mod common;
use common::impostor_scene;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::impostor_scene::{
    add_object_at, add_sun, ground, lumpy_mesh, lumpy_mesh_of, read_texture, FORMAT, RADIUS, SIZE,
};
use engine_backend::scene::SceneWorldExt;
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use helio_mesh_api::MeshInstanceRecord;
use installed_plugins::meshes_plugin::meshes_component::components::{
    InstancedMeshComponent, MeshAssetPath, StaticMeshComponent,
};
use installed_plugins::meshes_plugin::meshes_component::{host_part, mesh_cache};
use ui_level_editor::commands::{execute_command, SceneCommand};
use ui_level_editor::scene_edit::Transform;
use ui_level_editor::LevelEditorState;

/// Distinct from the impostor scenes' mesh: this one is read from a file.
const CONTENT: u128 = 0x5eed_c0de_0000_0000_0000_0000_1257_0001;

fn write_mesh(path: &Path, mesh: &StaticMeshComponent, content: u128) {
    let geometry = helio_mesh_api::MeshUpload {
        vertices: mesh.vertices.to_vec(),
        indices: mesh.indices.to_vec(),
    };
    let asset = mesh_cache::MeshAssetUpload {
        bounds: mesh_cache::MeshLocalBounds::from_geometry(&geometry).expect("bounds"),
        geometry,
        sections: mesh.mesh_sections.clone(),
        material_slots: mesh
            .material_slots
            .slots
            .iter()
            .enumerate()
            .map(|(i, slot)| mesh_cache::MeshMaterialSlot {
                source_material: Some(i as u32),
                name: format!("half {i}"),
                surface: slot
                    .surface_override
                    .expect("the scene's mesh has its own surfaces"),
                ..Default::default()
            })
            .collect(),
        settings: Default::default(),
    };
    std::fs::write(path, mesh_cache::encode_asset(&asset, content)).expect("write mesh");
}

/// Twenty placements in four rows.
fn placements() -> Vec<Transform> {
    (0..20)
        .map(|i| {
            let (column, row) = ((i % 5) as f32, (i / 5) as f32);
            let mut at = Transform::default();
            at.position = [(column - 2.0) * 44.0, row * 22.0 - 20.0, -row * 50.0].map(Into::into);
            at.rotation = [i as f32 * 37.0, i as f32 * 71.0, i as f32 * 13.0];
            let mirror = if i % 3 == 1 { -1.0 } else { 1.0 };
            at.scale = [mirror * (0.2 + column * 0.08), 0.45, 0.25 + row * 0.1];
            at
        })
        .collect()
}

fn state() -> LevelEditorState {
    state_and_sun().0
}

const SUN: [f32; 3] = [-50.0, 35.0, 0.0];

fn state_and_sun() -> (LevelEditorState, String) {
    let mut state = LevelEditorState::new();
    let id = add_object_at(&mut state, "ground", Transform::default());
    {
        let mut world = state.scene.world_mut();
        let object = world.entity_for(&id).expect("object exists");
        pulsar_world_registry::attach_value(&mut world, object, ground()).expect("attach ground");
    }
    let mut at = Transform::default();
    at.rotation = SUN;
    let sun = add_sun(&mut state, at);
    (state, sun)
}

/// One object a placement. Returns their matrices to the world.
fn objects(state: &mut LevelEditorState, mesh: &Path, clusters: bool) -> Vec<glam::DMat4> {
    placements()
        .into_iter()
        .map(|at| {
            let id = add_object_at(state, "piece", at);
            let mut world = state.scene.world_mut();
            let object = world.entity_for(&id).expect("object exists");
            let component = StaticMeshComponent {
                virtual_geometry: clusters,
                ..StaticMeshComponent::for_mesh_asset(&mesh.to_string_lossy())
            };
            pulsar_world_registry::attach_value(&mut world, object, component)
                .expect("attach mesh");
            pulsar_scene_model::hierarchy_transform::world_matrix_of(&world, object)
                .expect("placed")
        })
        .collect()
}

/// One object that is itself turned and moved, and a set that puts the pieces where `matrices` say.
fn set(
    state: &mut LevelEditorState,
    folder: &Path,
    mesh: &Path,
    matrices: &[glam::DMat4],
    clusters: bool,
    reversed: bool,
) {
    let mut at = Transform::default();
    at.position = [120.0, 4.0, -60.0].map(Into::into);
    at.rotation = [10.0, 50.0, 0.0];
    let id = add_object_at(state, "set", at);
    let mut world = state.scene.world_mut();
    let object = world.entity_for(&id).expect("object exists");
    let own =
        pulsar_scene_model::hierarchy_transform::world_matrix_of(&world, object).expect("placed");
    let records = matrices
        .iter()
        .map(|matrix| {
            let local = (own.inverse() * *matrix).as_mat4();
            let position = local.w_axis.truncate().to_array();
            MeshInstanceRecord::new(
                position,
                glam::Mat3::from_mat4(local).to_cols_array_2d(),
                helio_mesh_api::random_of(position),
            )
            .expect("finite")
        })
        .collect();
    let path = folder.join("level.meshinstances");
    let mut file = std::fs::File::create(&path).expect("instance file");
    // The set is the file's second: the component names it.
    let mut sets = [
        ("other".to_owned(), Vec::new()),
        ("piece.mesh".to_owned(), records),
    ];
    helio_mesh_api::write_mesh_instances(&mut file, &mut sets).expect("write instances");
    let component = InstancedMeshComponent {
        mesh_asset: MeshAssetPath::new(mesh.to_string_lossy()),
        instances: path.to_string_lossy().into_owned(),
        set: 1,
        virtual_geometry: clusters,
        reverse_culling: reversed,
        ..Default::default()
    };
    pulsar_world_registry::attach_value(&mut world, object, component).expect("attach set");
}

/// `records` as `parts` sets of the one mesh, an object each.
fn split_sets(
    state: &mut LevelEditorState,
    folder: &Path,
    mesh: &Path,
    records: &[MeshInstanceRecord],
    parts: usize,
    cast_shadows: bool,
) {
    let path = folder.join(format!("split_{}_{parts}.meshinstances", records.len()));
    let mut sets: Vec<(String, Vec<MeshInstanceRecord>)> = records
        .chunks(records.len().div_ceil(parts))
        .map(|part| ("piece.mesh".to_owned(), part.to_vec()))
        .collect();
    helio_mesh_api::write_mesh_instances(
        &mut std::fs::File::create(&path).expect("instance file"),
        &mut sets,
    )
    .expect("write");
    for at in 0..sets.len() {
        let id = add_object_at(state, "set", Transform::default());
        let mut world = state.scene.world_mut();
        let object = world.entity_for(&id).expect("object exists");
        let component = InstancedMeshComponent {
            mesh_asset: MeshAssetPath::new(mesh.to_string_lossy()),
            instances: path.to_string_lossy().into_owned(),
            set: at as u32,
            cast_shadows,
            ..Default::default()
        };
        pulsar_world_registry::attach_value(&mut world, object, component).expect("attach set");
    }
}

/// One casting piece far out of sight. Without ray queries the sun reads a level with a casting
/// set from the cascades alone, and one of objects alone from its finer pages too: with this,
/// objects are lit as the set they are held against.
fn cascades_alone(state: &mut LevelEditorState, folder: &Path, mesh: &Path) {
    let position = [0.0, 0.0, 50_000.0];
    let axes = glam::Mat3::from_diagonal(glam::Vec3::splat(0.05)).to_cols_array_2d();
    let record = MeshInstanceRecord::new(position, axes, helio_mesh_api::random_of(position));
    split_sets(state, folder, mesh, &[record.expect("finite")], 1, true);
}

struct Harness {
    device: wgpu::Device,
    queue: wgpu::Queue,
    texture: wgpu::Texture,
    /// How far the camera stands from its place, to the right.
    aside: std::cell::Cell<f64>,
    /// How far the camera turns there and back between frames, in radians.
    swing: std::cell::Cell<f32>,
}

struct Frame {
    color: Vec<u8>,
    depth: Vec<f32>,
}

impl Harness {
    fn new() -> Option<Self> {
        let (device, queue) = impostor_scene::device()?;
        let limits = device.limits();
        if limits.max_storage_buffers_per_shader_stage < 20
            || limits.max_storage_textures_per_shader_stage < 8
        {
            eprintln!("skipping: the adapter lacks the virtual-geometry device limits");
            return None;
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("instance sets target"),
            size: wgpu::Extent3d {
                width: SIZE,
                height: SIZE,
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
        Some(Self {
            device,
            queue,
            texture,
            aside: Default::default(),
            swing: std::cell::Cell::new(1e-3),
        })
    }

    fn renderer(&self, state: &LevelEditorState) -> HelioRenderer {
        let mut renderer = HelioRenderer::new(state.scene.shared_scene());
        // Pictures are compared, whichever of the temporal sequence they are.
        renderer.set_camera_jitter_override(Some([0.0, 0.0]));
        renderer
            .editor_mailbox()
            .set_render_pipeline(Some(impostor_scene::shipped_pipeline()));
        renderer
    }

    fn frames(&self, renderer: &mut HelioRenderer, frames: u32) {
        let mut camera = impostor_scene::camera(5.0);
        camera.position[0] += self.aside.get();
        let view = self.texture.create_view(&Default::default());
        for frame in 0..frames {
            // A still camera lets the renderer skip frames.
            let turned = (frames - frame).is_multiple_of(2);
            let yaw = camera.yaw + if turned { self.swing.get() } else { 0.0 };
            renderer.set_editor_camera_state(EditorCameraState { yaw, ..camera });
            renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
            renderer.render_frame(&self.device, &self.queue, &view, SIZE, SIZE, FORMAT);
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
        }
    }

    /// Draws until the meshes are loaded (and, with `clusters`, drawn by theirs), then the picture.
    fn picture(&self, state: &LevelEditorState, clusters: bool, name: &str) -> Frame {
        self.picture_of(&mut self.renderer(state), clusters, name)
    }

    fn picture_of(&self, renderer: &mut HelioRenderer, clusters: bool, name: &str) -> Frame {
        let start = Instant::now();
        if clusters {
            loop {
                self.frames(renderer, 4);
                if host_part::virtual_geometry_runtime(renderer)
                    .is_some_and(|runtime| runtime.any_ready())
                {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(240),
                    "{name}: the clusters never became ready"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        // The pipelines compile, however long that takes: until frames start with none on its way and ask for none.
        loop {
            let quiet = helio_core::compile::in_flight() == 0;
            let asked = helio_core::compile::started();
            self.frames(renderer, 4);
            if quiet && helio_core::compile::started() == asked {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(600),
                "{name}: pipelines still compile"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        self.settled(renderer, name)
    }

    /// The picture once the fallback is swapped in and the shadow maps are settled.
    fn settled(&self, renderer: &mut HelioRenderer, name: &str) -> Frame {
        for _ in 0..30 {
            self.frames(renderer, 4);
            std::thread::sleep(Duration::from_millis(20));
        }
        let color = read_texture(
            &self.device,
            &self.queue,
            &self.texture,
            wgpu::TextureAspect::All,
        );
        let depth = renderer.debug_depth_texture().expect("drawn");
        let depth = read_texture(
            &self.device,
            &self.queue,
            depth,
            wgpu::TextureAspect::DepthOnly,
        );
        if let Some(dir) = std::env::var_os("RENDER_ACCEPTANCE_DUMP_DIR") {
            let path = Path::new(&dir).join(format!("sets_{name}.png"));
            image::save_buffer(path, &color, SIZE, SIZE, image::ColorType::Rgba8)
                .expect("write dump");
        }
        Frame {
            color,
            depth: depth
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect(),
        }
    }

    /// The picture with every shadow face's cut found anew, now that all is loaded. A cut stays while it leaves
    /// three quarters to all of the budget, so the same view can be cut in more than one way, by what was drawn
    /// before: while the scene loaded, or on the other side of the camera's swing.
    fn cut_anew(&self, renderer: &mut HelioRenderer, name: &str) -> Frame {
        let swing = self.swing.replace(1e-6);
        // Another budget forgets the cuts.
        set_shadow_budget(23.0);
        self.frames(renderer, 4);
        set_shadow_budget(24.0);
        let frame = self.settled(renderer, name);
        self.swing.set(swing);
        frame
    }
}

impl Harness {
    /// Writes a picture of 1920x1080 from a man's height over the ground.
    fn photo(&self, renderer: &mut HelioRenderer, name: &str) {
        let (width, height) = (1920, 1080);
        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("instance sets photo"),
            size: wgpu::Extent3d {
                width,
                height,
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
        let view = target.create_view(&Default::default());
        for frame in 0..200 {
            let position = [0.0, f64::from(2.5 - RADIUS), 26.0];
            renderer.set_editor_camera_state(EditorCameraState {
                position,
                yaw: 1e-4 * (frame % 2) as f32,
                pitch: -0.18,
            });
            renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
            renderer.render_frame(&self.device, &self.queue, &view, width, height, FORMAT);
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
        }
        let color = read_texture(&self.device, &self.queue, &target, wgpu::TextureAspect::All);
        if let Some(dir) = std::env::var_os("RENDER_ACCEPTANCE_DUMP_DIR") {
            let path = Path::new(&dir).join(format!("look_{name}.png"));
            image::save_buffer(path, &color, width, height, image::ColorType::Rgba8)
                .expect("write photo");
        }
    }

    /// Prints the medians of 120 frames at 2560x1440, after 240 for the shadow maps to settle.
    fn cost(&self, renderer: &mut HelioRenderer, name: &str) {
        let (width, height) = (2560, 1440);
        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("instance sets cost target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = target.create_view(&Default::default());
        let camera = impostor_scene::camera(5.0);
        let (mut cpu, mut both, mut gpu) = (Vec::new(), Vec::new(), Vec::new());
        let mut passes: std::collections::BTreeMap<&'static str, Vec<f32>> = Default::default();
        for frame in 0..360 {
            renderer.set_editor_camera_state(EditorCameraState {
                yaw: camera.yaw + 1e-3 * (frame % 2) as f32,
                ..camera
            });
            let start = Instant::now();
            renderer.render_frame(&self.device, &self.queue, &view, width, height, FORMAT);
            let recorded = start.elapsed().as_secs_f32() * 1e3;
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
            if frame < 240 {
                continue;
            }
            cpu.push(recorded);
            both.push(start.elapsed().as_secs_f32() * 1e3);
            if let Some((total, times)) = renderer.gpu_timings() {
                gpu.push(total);
                times
                    .into_iter()
                    .for_each(|(pass, ms)| passes.entry(pass).or_default().push(ms));
            }
        }
        let median = |mut values: Vec<f32>| {
            values.sort_by(f32::total_cmp);
            values.get(values.len() / 2).copied().unwrap_or(f32::NAN)
        };
        let mut passes: Vec<_> = passes
            .into_iter()
            .map(|(pass, times)| (pass, median(times)))
            .collect();
        passes.retain(|(pass, ms)| *ms > 0.05 || pass.contains("MeshSet"));
        passes.sort_by(|a, b| b.1.total_cmp(&a.1));
        // Another budget draws every shadow face anew: the most a frame then takes.
        let (mut worst, mut shadow) = (0.0f32, 0.0f32);
        for budget in [23.0, 24.0] {
            set_shadow_budget(budget);
            for frame in 0..30 {
                renderer.set_editor_camera_state(EditorCameraState {
                    yaw: camera.yaw + 1e-3 * (frame % 2) as f32,
                    ..camera
                });
                renderer.render_frame(&self.device, &self.queue, &view, width, height, FORMAT);
                self.device
                    .poll(wgpu::PollType::wait_indefinitely())
                    .unwrap();
                if let Some((total, times)) = renderer.gpu_timings() {
                    worst = worst.max(total);
                    times
                        .iter()
                        .filter(|(pass, _)| *pass == "MeshSetShadow")
                        .for_each(|(_, ms)| shadow = shadow.max(*ms));
                }
            }
        }
        println!("REDRAWN {name}: at most {worst:.2} ms GPU, {shadow:.2} of it the sets' shadows");
        let stats = renderer.frame_stats().expect("drawn");
        let drawn = [
            helio_mesh_api::stats::SET_INSTANCES_DRAWN,
            helio_mesh_api::stats::SET_CLUSTERS_DRAWN,
            helio_mesh_api::stats::SET_TRIANGLES_DRAWN,
        ]
        .map(|name| stats.get(name).unwrap_or(0));
        println!("DRAWN {name}: {drawn:?} instances, clusters, triangles; {:?} casters left out, under so many texels", left_out(renderer));
        println!(
            "COST {name}: {:.2} ms CPU, {:.2} ms CPU+GPU, {:.2} ms GPU: {passes:.2?}",
            median(cpu),
            median(both),
            median(gpu)
        );
    }
}

/// Pixels whose colour, and texels whose depth, differ.
fn difference(a: &Frame, b: &Frame) -> (usize, usize) {
    let color = a
        .color
        .chunks_exact(4)
        .zip(b.color.chunks_exact(4))
        .filter(|(a, b)| (0..3).map(|i| u32::from(a[i].abs_diff(b[i]))).sum::<u32>() > 48)
        .count();
    let depth = a
        .depth
        .iter()
        .zip(&b.depth)
        .filter(|(a, b)| (**a - **b).abs() > 2e-3 * a.abs().max(b.abs()))
        .count();
    (color, depth)
}

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("pulsar_instance_sets_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("folder");
        Self(dir)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The one project folder of this test program and the lock its tests take turns by: the
/// project path and the graphics card are shared.
fn start() -> (
    std::sync::MutexGuard<'static, ()>,
    Folder,
    Option<Harness>,
    PathBuf,
) {
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    // `MESH_SETS_LOG`: also what each shadow face leaves out.
    let level = if std::env::var_os("MESH_SETS_LOG").is_some() {
        tracing::Level::DEBUG
    } else {
        tracing::Level::WARN
    };
    let _ = tracing_subscriber::fmt()
        .with_max_level(level)
        .with_test_writer()
        .try_init();
    let folder = Folder::new();
    if engine_state::EngineContext::global().is_none() {
        engine_state::EngineContext::new().set_global();
    }
    engine_state::set_project_path(folder.0.to_string_lossy().into_owned());
    let mesh = folder.0.join("piece.mesh");
    write_mesh(&mesh, &lumpy_mesh(false), CONTENT);
    (turn, folder, Harness::new(), mesh)
}

#[test]
fn a_set_draws_the_picture_its_pieces_draw_as_objects() {
    let (_turn, folder, Some(harness), mesh) = start() else {
        return;
    };
    let empty = harness.picture(&state(), false, "empty");
    for clusters in [false, true] {
        let mut many = state();
        let matrices = objects(&mut many, &mesh, clusters);
        cascades_alone(&mut many, &folder.0, &mesh);
        let mut one = state();
        set(&mut one, &folder.0, &mesh, &matrices, clusters, false);
        let name = if clusters { "clusters" } else { "classic" };
        let objects = harness.picture(&many, clusters, &format!("{name}_objects"));
        let drawn = harness.picture(&one, clusters, &format!("{name}_set"));
        let covered = difference(&objects, &empty);
        let (color, depth) = difference(&drawn, &objects);
        println!(
            "{name}: {color} pixels and {depth} depths differ of {covered:?} the pieces cover"
        );
        assert!(
            covered.1 > 20_000,
            "the pieces are in the picture: {covered:?}"
        );
        assert!(
            color * 100 <= covered.0 && depth * 100 <= covered.1,
            "{name}: {color} pixels, {depth} depths of {covered:?}"
        );
    }
}

#[test]
fn reversed_faces_are_the_same_faces_with_clusters_and_without() {
    let (_turn, folder, Some(harness), mesh) = start() else {
        return;
    };
    let matrices = objects(&mut state(), &mesh, false);
    let picture = |clusters: bool, reversed: bool, name: &str| {
        let mut state = state();
        set(&mut state, &folder.0, &mesh, &matrices, clusters, reversed);
        harness.picture(&state, clusters, name)
    };
    let plain = picture(false, false, "plain");
    let classic = picture(false, true, "reversed_classic");
    let clusters = picture(true, true, "reversed_clusters");
    let changed = difference(&classic, &plain);
    let (color, depth) = difference(&clusters, &classic);
    println!(
        "reversing changes {changed:?}; with clusters {color} pixels and {depth} depths differ"
    );
    assert!(changed.1 > 5_000, "the far sides are seen: {changed:?}");
    assert!(depth * 20 <= changed.1, "{depth} of {changed:?}");
}

/// Two thousand pieces near one another over the ground: their shadows, as a set's and as objects'. The mesh is
/// light enough that every piece casts its own: past the budget a set's pieces share shadows, objects never do
/// (`shadows_past_the_budget_look_like_those_of_objects`).
#[test]
fn a_dense_set_casts_the_shadows_its_pieces_cast_as_objects() {
    let (_turn, folder, Some(harness), _) = start() else {
        return;
    };
    let mesh = folder.0.join("light.mesh");
    write_mesh(&mesh, &lumpy_mesh_of(false, 12, 20), CONTENT + 1);
    let mut many = state();
    let mut records = Vec::new();
    for i in 0..2_000 {
        let mut at = Transform::default();
        at.position = [
            (i % 50) as f32 * 5.0 - 122.0,
            4.0 + (i % 3) as f32,
            90.0 - (i / 50) as f32 * 5.0,
        ]
        .map(Into::into);
        at.rotation = [i as f32 * 37.0, i as f32 * 71.0, 0.0];
        at.scale = [0.06, 0.05, 0.07];
        let id = add_object_at(&mut many, "piece", at);
        let mut world = many.scene.world_mut();
        let object = world.entity_for(&id).expect("object exists");
        let component = StaticMeshComponent {
            virtual_geometry: true,
            ..StaticMeshComponent::for_mesh_asset(&mesh.to_string_lossy())
        };
        pulsar_world_registry::attach_value(&mut world, object, component).expect("attach mesh");
        let matrix = pulsar_scene_model::hierarchy_transform::world_matrix_of(&world, object)
            .expect("placed")
            .as_mat4();
        let position = matrix.w_axis.truncate().to_array();
        let axes = glam::Mat3::from_mat4(matrix).to_cols_array_2d();
        records.push(
            MeshInstanceRecord::new(position, axes, helio_mesh_api::random_of(position))
                .expect("finite"),
        );
    }
    let picture = |cast_shadows: bool, name: &str| {
        let mut state = state();
        split_sets(&mut state, &folder.0, &mesh, &records, 1, cast_shadows);
        harness.picture(&state, true, name)
    };
    cascades_alone(&mut many, &folder.0, &mesh);
    let objects = harness.picture(&many, true, "dense_objects");
    let (set, bare) = (picture(true, "dense_set"), picture(false, "dense_bare"));
    let (shadows, _) = difference(&objects, &bare);
    let (color, depth) = difference(&objects, &set);
    println!("dense: {color} pixels and {depth} depths differ; shadows change {shadows}");
    assert!(shadows > 5_000, "the objects cast shadows: {shadows}");
    assert!(
        color * 20 <= shadows,
        "{color} of the {shadows} pixels shadows change"
    );
}

/// The mean levels of blocks of 16 pixels: what is seen of detail about a pixel wide.
fn blocks(frame: &Frame) -> Vec<f32> {
    let blocks = (SIZE / 16) as usize;
    let mut sums = vec![0.0; blocks * blocks];
    for (i, pixel) in frame.color.chunks_exact(4).enumerate() {
        let (x, y) = (i % SIZE as usize / 16, i / SIZE as usize / 16);
        sums[y * blocks + x] += pixel[..3].iter().map(|v| f32::from(*v)).sum::<f32>() / 768.0;
    }
    sums
}

/// `mesh_instances.shadow_triangles`, in millions.
fn set_shadow_budget(millions: f64) {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| pulsar_settings::register_all_settings(engine_state::global_config()));
    engine_state::settings::global_config()
        .owner_handle(engine_state::settings::NS_PROJECT, "mesh_instances")
        .expect("the settings")
        .set(
            "shadow_triangles",
            engine_state::settings::ConfigValue::Float(millions),
        )
        .expect("set");
}

/// The triangles of the sets in the shadow face with most.
fn shadow_triangles(renderer: &HelioRenderer) -> u64 {
    renderer
        .frame_stats()
        .and_then(|stats| stats.get(helio_mesh_api::stats::SET_SHADOW_TRIANGLES))
        .unwrap_or(0)
}

/// `mesh_instances.share_shadows`.
fn set_share_shadows(on: bool) {
    engine_state::settings::global_config()
        .owner_handle(engine_state::settings::NS_PROJECT, "mesh_instances")
        .expect("the settings")
        .set("share_shadows", on)
        .expect("set");
}

/// `mesh_instances.coarse_shadows`.
fn set_coarse_shadows(on: bool) {
    engine_state::settings::global_config()
        .owner_handle(engine_state::settings::NS_PROJECT, "mesh_instances")
        .expect("the settings")
        .set("coarse_shadows", on)
        .expect("set");
}

/// The casters the shadow face that draws most as boxes draws so.
fn drawn_as_boxes(renderer: &HelioRenderer) -> u64 {
    renderer
        .frame_stats()
        .and_then(|stats| stats.get(helio_mesh_api::stats::SET_CASTERS_COARSE))
        .unwrap_or(0)
}

/// The casters the shadow face that leaves most out leaves out, and under which width.
fn left_out(renderer: &HelioRenderer) -> [u64; 2] {
    let stats = renderer.frame_stats().expect("drawn");
    let of = |name| stats.get(name).unwrap_or(0);
    [
        of(helio_mesh_api::stats::SET_CASTERS_LEFT_OUT),
        of(helio_mesh_api::stats::SET_CASTER_TEXELS),
    ]
}

/// The slice's 178,469 pieces just over the ground, of a mesh light enough that every one's
/// shadow can be drawn: that picture is what the default budget is held against, which draws the
/// small pieces as boxes and leaves none out. Without boxes pieces share shadows or lose them. Then
/// a walk of four metres and back.
#[test]
fn a_budget_leaves_out_shadows_that_hardly_show() {
    let (_turn, folder, Some(harness), _) = start() else {
        return;
    };
    let mesh = folder.0.join("light.mesh");
    write_mesh(&mesh, &lumpy_mesh_of(false, 12, 20), CONTENT + 1);
    let step = 15.0 * RADIUS / 422.0;
    let records: Vec<MeshInstanceRecord> = (0..178_469)
        .map(|i| {
            let position = [
                ((i % 422) as f32 - 211.0) * step,
                0.02 * RADIUS - RADIUS,
                ((i / 422) as f32 - 211.0) * step,
            ];
            let (sin, cos) = (i as f32 * 0.7).sin_cos();
            // A quarter to a half of the way to the next piece, most of them small.
            let size = step / RADIUS * (0.25 + 0.25 * (i % 9) as f32 / 8.0);
            let axes = [
                [cos * size, 0.0, -sin * size],
                [0.0, size, 0.0],
                [sin * size, 0.0, cos * size],
            ];
            MeshInstanceRecord::new(position, axes, helio_mesh_api::random_of(position))
                .expect("finite")
        })
        .collect();
    set_shadow_budget(200.0);
    // Frames are compared: automatic upscaling moves them by parts of a pixel.
    engine_state::settings::global_config()
        .owner_handle(engine_state::settings::NS_PROJECT, "rendering")
        .expect("the rendering settings")
        .set("tsr_quality", "native")
        .expect("set");
    let (mut state, sun) = state_and_sun();
    split_sets(&mut state, &folder.0, &mesh, &records, 1, true);
    let mut renderer = harness.renderer(&state);
    let truth = harness.picture_of(&mut renderer, true, "budget_all");
    assert_eq!(left_out(&renderer)[0], 0, "every caster is drawn");
    let all_triangles = shadow_triangles(&renderer);
    set_shadow_budget(24.0);
    let budget = harness.picture_of(&mut renderer, true, "budget_default");
    let [casters, texels] = left_out(&renderer);
    let triangles = shadow_triangles(&renderer);
    println!("{triangles} triangles in the fullest shadow map, {all_triangles} without a limit");
    assert!(triangles <= 24_000_000 && triangles < all_triangles);
    assert_eq!(casters, 0, "with boxes every piece casts its own shadow");
    assert!(drawn_as_boxes(&renderer) > 0, "the budget is passed");
    // Without boxes the meshes do not fit: some share shadows, or are left out.
    set_coarse_shadows(false);
    harness.picture_of(&mut renderer, true, "budget_thinned");
    let thinned = left_out(&renderer)[0];
    assert!(thinned > 0, "the meshes alone pass the budget");
    set_share_shadows(false);
    let dropped = harness.picture_of(&mut renderer, true, "budget_dropped");
    assert_ne!(left_out(&renderer)[0], thinned, "other casters are drawn");
    set_share_shadows(true);
    set_coarse_shadows(true);
    for step in (1..=20).chain((0..20).rev()) {
        harness.aside.set(f64::from(step) * 0.2);
        harness.frames(&mut renderer, 8);
        println!(
            "{:.1} m aside: {:?} casters left out, under so many texels",
            harness.aside.get(),
            left_out(&renderer)
        );
    }
    let back = harness.picture_of(&mut renderer, true, "budget_back");
    // The sun turned by a twentieth of a degree a step draws every face anew: the shade may not flicker.
    let mut turns = vec![blocks(&back)];
    for step in 1..=12 {
        let turned = step as f32 * 0.05;
        let rotation = Some([SUN[0], SUN[1] + turned, SUN[2]]);
        let turn = SceneCommand::SetTransform {
            id: sun.clone(),
            position: None,
            rotation,
            scale: None,
        };
        assert!(execute_command(&mut state, turn).changed);
        turns.push(blocks(&harness.picture_of(
            &mut renderer,
            true,
            &format!("budget_sun_{step}"),
        )));
        println!(
            "sun turned by {turned:.2} degrees: {:?} casters left out, under so many texels",
            left_out(&renderer)
        );
    }
    let bare = {
        let mut state = self::state();
        split_sets(&mut state, &folder.0, &mesh, &records, 1, false);
        harness.picture(&state, true, "budget_bare")
    };
    let (shadows, _) = difference(&truth, &bare);
    let (missed, _) = difference(&truth, &budget);
    let (moved, _) = difference(&budget, &back);
    println!("shadows change {shadows} pixels; the budget {missed}, leaving out {casters} under {texels} texels; there and back {moved}");
    let [truth, budget, bare, dropped] = [&truth, &budget, &bare, &dropped].map(blocks);
    let shade: f32 = bare
        .iter()
        .zip(&truth)
        .map(|(bare, truth)| bare - truth)
        .sum();
    let kept = bare
        .iter()
        .zip(&budget)
        .map(|(bare, budget)| bare - budget)
        .sum::<f32>()
        / shade;
    let unshared = bare
        .iter()
        .zip(&dropped)
        .map(|(bare, dropped)| bare - dropped)
        .sum::<f32>()
        / shade;
    println!(
        "{:.1}% of the shade is kept where shadows are not shared",
        unshared * 100.0
    );
    assert!(
        unshared < 0.8,
        "the setting changes the picture: {unshared}"
    );
    let off = truth
        .iter()
        .zip(&budget)
        .map(|(a, b)| (a - b).abs())
        .sum::<f32>()
        / shade;
    println!(
        "{:.1}% of the shade is kept, blocks are off by {:.1}% of it",
        kept * 100.0,
        off * 100.0
    );
    // A step's change of the whole shade, and of its blocks.
    let steps = turns.windows(2).map(|pair| {
        let change = pair[0].iter().zip(&pair[1]).map(|(a, b)| a - b);
        [
            change.clone().sum::<f32>().abs() / shade,
            change.map(f32::abs).sum::<f32>() / shade,
        ]
    });
    let [whole, block] = steps.fold([0.0f32; 2], |most, step| {
        [most[0].max(step[0]), most[1].max(step[1])]
    });
    println!(
        "a step of the sun changes the shade by at most {:.2}%, its blocks by {:.2}%",
        whole * 100.0,
        block * 100.0
    );
    assert!(shadows > 20_000, "the pieces cast shadows: {shadows}");
    assert!(
        (0.95..1.05).contains(&kept) && off < 0.1,
        "{kept} kept, {off} off"
    );
    assert!(moved * 100 <= shadows, "{moved} of {shadows}");
    assert!(whole < 0.02 && block < 0.05, "{whole}, {block}");
}

/// Eight thousand pieces lying on the ground, seen from a man's height, as objects (every shadow drawn) and as
/// a set past the default budget: two pictures to look at. Shadows where a piece touches the ground are where
/// a caster drawn larger would show.
#[test]
fn shadows_past_the_budget_look_like_those_of_objects() {
    let (_turn, folder, Some(harness), mesh) = start() else {
        return;
    };
    set_shadow_budget(24.0);
    let mut many = state();
    let mut records = Vec::new();
    for i in 0..8_000 {
        let spread = helio_mesh_api::random_of([i as f32, 1.0, 7.0]) as f32 / 255.0;
        let size = 0.008 + 0.017 * spread * spread;
        let mut at = Transform::default();
        at.position = [
            (i % 80) as f32 * 1.5 - 60.0 + spread,
            24.0 * size - RADIUS,
            20.0 - (i / 80) as f32 * 1.5,
        ]
        .map(Into::into);
        at.rotation = [i as f32 * 37.0, i as f32 * 71.0, 0.0];
        at.scale = [size, size * 0.7, size * 1.2];
        let id = add_object_at(&mut many, "piece", at);
        let mut world = many.scene.world_mut();
        let object = world.entity_for(&id).expect("object exists");
        let component = StaticMeshComponent {
            virtual_geometry: true,
            ..StaticMeshComponent::for_mesh_asset(&mesh.to_string_lossy())
        };
        pulsar_world_registry::attach_value(&mut world, object, component).expect("attach mesh");
        let matrix = pulsar_scene_model::hierarchy_transform::world_matrix_of(&world, object)
            .expect("placed")
            .as_mat4();
        let position = matrix.w_axis.truncate().to_array();
        let axes = glam::Mat3::from_mat4(matrix).to_cols_array_2d();
        records.push(
            MeshInstanceRecord::new(position, axes, helio_mesh_api::random_of(position))
                .expect("finite"),
        );
    }
    let mut one = state();
    split_sets(&mut one, &folder.0, &mesh, &records, 1, true);
    for (state, name) in [(&many, "objects"), (&one, "set")] {
        let mut renderer = harness.renderer(state);
        // Until the clusters are there.
        harness.picture_of(&mut renderer, true, &format!("look_settle_{name}"));
        harness.photo(&mut renderer, name);
        println!(
            "{name}: {:?} casters left out, under so many texels",
            left_out(&renderer)
        );
    }
}

/// Prints what an instance costs and what a set (1,121 of them, as a 60 m slice of the stress level has).
#[test]
fn many_small_sets_draw_what_one_large_set_draws() {
    let (_turn, folder, Some(harness), mesh) = start() else {
        return;
    };
    let records: Vec<MeshInstanceRecord> = (0..178_469)
        .map(|i| {
            let position = [
                (i % 422) as f32 * 3.0 - 633.0,
                (i % 7) as f32,
                (i / 422) as f32 * -3.0 + 100.0,
            ];
            let (sin, cos) = (i as f32 * 0.7).sin_cos();
            let axes = [
                [cos * 0.03, 0.0, -sin * 0.03],
                [0.0, 0.04, 0.0],
                [sin * 0.02, 0.0, cos * 0.02],
            ];
            MeshInstanceRecord::new(position, axes, helio_mesh_api::random_of(position))
                .expect("finite")
        })
        .collect();
    let mut frames = Vec::new();
    let all = records.len();
    let scenes = [
        (0, 0),
        (1, 1),
        (1_000, 1),
        (100_000, 1),
        (all, 1),
        (all, 1121),
    ];
    // There and back: one reading each would measure the order.
    for (turn, (count, parts)) in scenes
        .into_iter()
        .chain(scenes.into_iter().rev())
        .enumerate()
    {
        let mut state = state();
        if parts > 0 {
            // Every so many: a smaller scene is as wide as the whole.
            let own: Vec<_> = records
                .iter()
                .step_by(all / count)
                .copied()
                .take(count)
                .collect();
            split_sets(&mut state, &folder.0, &mesh, &own, parts, true);
        }
        let mut renderer = harness.renderer(&state);
        let picture = harness.picture_of(
            &mut renderer,
            parts > 0,
            &format!("split_{turn}_{count}_{parts}"),
        );
        if count == all {
            let anew =
                harness.cut_anew(&mut renderer, &format!("split_{turn}_{count}_{parts}_anew"));
            let (color, _) = difference(&picture, &anew);
            println!("{count} instances in {parts} sets: cut anew, {color} pixels differ");
            frames.push(anew);
        }
        harness.cost(&mut renderer, &format!("{count} instances in {parts} sets"));
    }
    // Far more casters than the shadow maps' budget: some are left out, never all.
    let mut bare = state();
    split_sets(&mut bare, &folder.0, &mesh, &records, 1, false);
    let (shaded, _) = difference(&harness.picture(&bare, true, "split_bare"), &frames[0]);
    println!("shadows change {shaded} pixels");
    assert!(shaded > 1_000, "the pieces cast shadows: {shaded}");
    // One set, the many, the many again and the one again.
    let all = (SIZE * SIZE) as usize;
    let apart: Vec<_> = frames[1..]
        .iter()
        .map(|frame| difference(&frames[0], frame))
        .collect();
    println!("pixels and depths that differ from the first picture: {apart:?}");
    assert!(
        apart
            .iter()
            .all(|(color, depth)| color * 200 <= all && depth * 200 <= all),
        "pixels and depths that differ: {apart:?}"
    );
}

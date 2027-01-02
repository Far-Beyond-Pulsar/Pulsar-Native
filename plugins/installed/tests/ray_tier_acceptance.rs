//! The ray-traced tier through the engine path: the editor's headless
//! `HelioRenderer`, the shipped deferred graph and every installed plugin,
//! on a device with hardware ray queries (the default tier since r1; the
//! other render suites strip them). A mesh scene lit by a sun with GI:
//!
//! - **Materials at hits**: three walls over a white ground, one drawn with
//!   a material graph sampling a red texture, one with a graph computing a
//!   green colour, one with a plain grey surface. GI's probe rays hit them
//!   and shade each hit by its material's program (the meshes' surface
//!   passes): the bounce on the ground before each wall takes its colour,
//!   where a flat row colour or a texture's mean would not be the graph's.
//! - **Cut-outs**: a card whose graph cuts out its right half by its
//!   texture's alpha, between the sun and the ground: the ground behind its
//!   leaves is darker than behind its holes.
//!
//! On an adapter without ray queries every test prints `skipped` and
//! returns: this suite covers the ray-traced tier only. The skinned mesh on
//! the same path is `skinned_frames`. Set `RAY_TIER_DUMP_DIR` to write the
//! frames as PNGs.

#![expect(clippy::disallowed_methods)]

use engine_backend::scene::SceneWorldExt;
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use installed_plugins as _;
use installed_plugins::meshes_plugin::helio_mesh_api::{
    CanopyVolume, CanopyVolumeSource, CanopyVolumes, PackedVertex,
};
use installed_plugins::meshes_plugin::meshes_component::components::{
    MeshAssetPath, MeshGeometryKey, StaticMeshComponent, StaticMeshMaterialSlot,
    StaticMeshMaterialSlots,
};
use installed_plugins::meshes_plugin::meshes_component::mesh_cache::{
    ImportedSurfaceMaterial, MeshSection,
};
use installed_plugins::sky_plugin::sky_component::AtmosphereComponent;
use ui_level_editor::LevelEditorState;

mod common;
use common::material_graphs::{connect, graph_node, save_graph, textured_graph, write_png};

use glam::Vec3;
use std::path::{Path, PathBuf};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 180;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// The deferred lighting's "Indirect Lighting" view (`helio_pass_deferred_light`).
const INDIRECT_VIEW: u32 = 23;
const EYE: [f64; 3] = [0.0, 3.0, 7.0];
const PITCH: f32 = -0.3;

fn shipped_pipeline() -> String {
    use engine_backend::subsystems::render::helio_renderer::pipelines;
    if engine_state::get_project_path().is_none() {
        engine_state::EngineContext::new().set_global();
        engine_state::set_project_path(env!("CARGO_MANIFEST_DIR").to_string());
    }
    pipelines::migrate_pipeline_id(pipelines::LEGACY_DEFAULT_PIPELINE.to_string())
}

/// A device with hardware ray queries, as the engine asks for one; `None`
/// (the suite skipped) without them.
fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .ok()?;
    let features = helio::required_wgpu_features(helio::usable_adapter_features(&adapter));
    if !features.contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY) {
        eprintln!(
            "skipped: {} has no hardware ray queries (this suite covers the ray-traced tier)",
            adapter.get_info().name
        );
        return None;
    }
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        experimental_features: helio::required_experimental_features(features),
        ..Default::default()
    }))
    .ok()
}

// ── Assets ──────────────────────────────────────────────────────────────────

/// Where this suite writes its textures and graphs.
fn assets() -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ray_tier_assets");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A graph whose base colour is `colour`, computed by the graph.
fn colour_graph(folder: &Path, colour: [f32; 3]) -> String {
    let mut graph = psgc::GraphDescription::new("ray tier colour");
    graph.add_node(graph_node("output", "fragment_output"));
    let mut constant = graph_node("colour", "constant_vec4");
    for (name, value) in ["x", "y", "z", "w"]
        .into_iter()
        .zip([colour[0], colour[1], colour[2], 1.0])
    {
        constant
            .properties
            .insert(name.into(), serde_json::json!(value.to_string()));
    }
    graph.add_node(constant);
    connect(&mut graph, "colour", "output", "base_color");
    save_graph(folder, &graph)
}

// ── Scene ───────────────────────────────────────────────────────────────────

/// An axis-aligned box (centre, half extent) as one static mesh, each face
/// UV 0..1, drawn with `material` (a material asset path; empty: `colour`).
fn mesh_box(
    key: u128,
    centre: Vec3,
    half: Vec3,
    material: &str,
    colour: [f32; 3],
) -> StaticMeshComponent {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for axis in 0..3 {
        for sign in [-1.0f32, 1.0] {
            let n = Vec3::from_array(std::array::from_fn(|k| if k == axis { sign } else { 0.0 }));
            let u = Vec3::from_array(std::array::from_fn(|k| f32::from(k == (axis + 1) % 3)));
            let v = Vec3::from_array(std::array::from_fn(|k| f32::from(k == (axis + 2) % 3)));
            let (u, v) = if sign > 0.0 { (u, v) } else { (v, u) };
            let base = vertices.len() as u32;
            for (a, b) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let p = centre + (n + u * a + v * b) * half;
                vertices.push(PackedVertex::from_components(
                    p.to_array(),
                    n.to_array(),
                    [(a + 1.0) * 0.5, (1.0 - b) * 0.5],
                    u.to_array(),
                    1.0,
                ));
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
    let radius = vertices
        .iter()
        .map(|v| Vec3::from(v.position).length())
        .fold(0.0f32, f32::max);
    let slot = if material.is_empty() {
        StaticMeshMaterialSlot {
            surface_override: Some(ImportedSurfaceMaterial {
                base_color: [colour[0], colour[1], colour[2], 1.0],
                roughness: 0.8,
                metallic: 0.0,
                emissive: [0.0; 3],
                emissive_intensity: 0.0,
                alpha: 1.0,
                ..Default::default()
            }),
            ..Default::default()
        }
    } else {
        StaticMeshMaterialSlot {
            material_asset: material.into(),
            ..Default::default()
        }
    };
    StaticMeshComponent {
        mesh_asset: MeshAssetPath::new(""),
        geometry_key: MeshGeometryKey(key),
        material_slots: StaticMeshMaterialSlots { slots: vec![slot] },
        mesh_sections: vec![MeshSection {
            first_index: 0,
            index_count: indices.len() as u32,
            material_slot: 0,
        }],
        vertices: vertices.into(),
        indices: indices.into(),
        bounds_local: [0.0, 0.0, 0.0, radius],
        ..Default::default()
    }
}

/// A single-sheet upright card facing `+Z` (`u` along `+X`, `v` down `-Y`):
/// unlike `mesh_box` (whose `-Z` back face swaps `(u, v)` to keep outward
/// winding), a cutout card has one surface so double-sided alpha testing sees
/// the same `(u, v)` from both the camera and the sun behind it.
fn mesh_card(
    key: u128,
    centre: Vec3,
    half_w: f32,
    half_h: f32,
    material: &str,
) -> StaticMeshComponent {
    let n = Vec3::Z;
    let u = Vec3::X;
    let v = Vec3::Y;
    let vertices: Vec<PackedVertex> = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
        .into_iter()
        .map(|(a, b)| {
            let p = centre + u * (a * half_w) + v * (b * half_h);
            PackedVertex::from_components(
                p.to_array(),
                n.to_array(),
                [(a + 1.0) * 0.5, (1.0 - b) * 0.5],
                u.to_array(),
                1.0,
            )
        })
        .collect();
    let indices = vec![0u32, 1, 2, 0, 2, 3];
    let radius = vertices
        .iter()
        .map(|v| Vec3::from(v.position).length())
        .fold(0.0f32, f32::max);
    let slot = StaticMeshMaterialSlot {
        material_asset: material.into(),
        ..Default::default()
    };
    StaticMeshComponent {
        mesh_asset: MeshAssetPath::new(""),
        geometry_key: MeshGeometryKey(key),
        material_slots: StaticMeshMaterialSlots { slots: vec![slot] },
        mesh_sections: vec![MeshSection {
            first_index: 0,
            index_count: indices.len() as u32,
            material_slot: 0,
        }],
        vertices: vertices.into(),
        indices: indices.into(),
        bounds_local: [0.0, 0.0, 0.0, radius],
        ..Default::default()
    }
}

/// Places `mesh` on an object of its own at `position`.
fn place(
    world: &mut pulsar_scenedb::World,
    name: &str,
    position: [f64; 3],
    mesh: StaticMeshComponent,
) -> pulsar_scenedb::Entity {
    let object = world
        .spawn_object(engine_backend::scene::SpawnObject::new(name))
        .expect("spawn");
    world
        .get_mut::<engine_backend::scene::Transform>(object)
        .unwrap()
        .get_mut()
        .position = position;
    pulsar_world_registry::attach_value(world, object, mesh).unwrap();
    object
}

fn sun(world: &mut pulsar_scenedb::World, rotation: [f64; 3]) {
    sun_of(world, rotation, 6.0);
}

fn sun_of(world: &mut pulsar_scenedb::World, rotation: [f64; 3], intensity: f32) {
    let object = world
        .spawn_object(engine_backend::scene::SpawnObject::new("sun"))
        .expect("spawn");
    let mut light = installed_plugins::lights_plugin::lights_component::LightComponent::default();
    light.general.light_type =
        installed_plugins::lights_plugin::lights_component::LightType::Directional;
    light.intensity.intensity = intensity;
    pulsar_world_registry::attach_value(world, object, light).unwrap();
    world
        .get_mut::<engine_backend::scene::Transform>(object)
        .unwrap()
        .get_mut()
        .rotation = rotation.map(|r| r as _);
}

// ── Frames ──────────────────────────────────────────────────────────────────

struct Frames {
    device: wgpu::Device,
    queue: wgpu::Queue,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    size: [u32; 2],
}

impl Frames {
    fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        Self::sized(device, queue, [WIDTH, HEIGHT])
    }

    fn sized(device: wgpu::Device, queue: wgpu::Queue, size: [u32; 2]) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ray tier"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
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
        Self {
            device,
            queue,
            texture,
            view,
            size,
        }
    }

    /// `frames` frames of `renderer` (waiting, after each, for the
    /// pipelines it compiles off the frame), then the last one's pixels.
    fn render(&self, renderer: &mut HelioRenderer, frames: usize) -> Vec<u8> {
        let [width, height] = self.size;
        for _ in 0..frames {
            renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
            let _ =
                renderer.render_frame(&self.device, &self.queue, &self.view, width, height, FORMAT);
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
            while helio_core::compile::in_flight() > 0 {
                std::thread::yield_now();
            }
        }
        self.read()
    }

    fn read(&self) -> Vec<u8> {
        let [width, height] = self.size;
        let row = width * 4;
        let padded = row.div_ceil(256) * 256;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(padded * height),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            self.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(height),
                },
            },
            self.texture.size(),
        );
        self.queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |r| r.unwrap());
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let data = slice.get_mapped_range().unwrap();
        data.chunks_exact(padded as usize)
            .flat_map(|line| line[..row as usize].iter().copied())
            .collect()
    }
}

fn dump(name: &str, rgba: &[u8]) {
    if let Ok(dir) = std::env::var("RAY_TIER_DUMP_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        image::RgbaImage::from_raw(WIDTH, HEIGHT, rgba.to_vec())
            .unwrap()
            .save(Path::new(&dir).join(format!("{name}.png")))
            .unwrap();
    }
}

/// The pixel where world point `p` is seen (the editor camera at `EYE`
/// looking down by `PITCH`, 60 degrees vertical).
fn pixel_of(p: Vec3) -> (u32, u32) {
    let eye = Vec3::new(EYE[0] as f32, EYE[1] as f32, EYE[2] as f32);
    let forward = Vec3::new(0.0, PITCH.sin(), -PITCH.cos());
    let right = forward.cross(Vec3::Y).normalize();
    let up = right.cross(forward);
    let d = p - eye;
    let (x, y, z) = (d.dot(right), d.dot(up), d.dot(forward));
    let f = 1.0 / (30f32.to_radians()).tan();
    let aspect = WIDTH as f32 / HEIGHT as f32;
    let nx = x / z * f / aspect;
    let ny = y / z * f;
    (
        ((nx * 0.5 + 0.5) * WIDTH as f32) as u32,
        ((0.5 - ny * 0.5) * HEIGHT as f32) as u32,
    )
}

/// Mean linear RGB of an 9x9 window around the pixel of `p`.
fn mean_at(rgba: &[u8], p: Vec3) -> Vec3 {
    let (cx, cy) = pixel_of(p);
    let mut sum = Vec3::ZERO;
    let mut n = 0.0;
    for y in cy.saturating_sub(4)..(cy + 5).min(HEIGHT) {
        for x in cx.saturating_sub(4)..(cx + 5).min(WIDTH) {
            let at = ((y * WIDTH + x) * 4) as usize;
            sum += Vec3::new(rgba[at] as f32, rgba[at + 1] as f32, rgba[at + 2] as f32) / 255.0;
            n += 1.0;
        }
    }
    sum / n
}

fn renderer_for(state: &LevelEditorState) -> HelioRenderer {
    let mut renderer = HelioRenderer::new(state.scene.shared_scene());
    renderer.set_editor_camera_state(EditorCameraState {
        position: EYE,
        yaw: 0.0,
        pitch: PITCH,
    });
    renderer
        .editor_mailbox()
        .set_render_pipeline(Some(shipped_pipeline()));
    renderer
}

// ── Tests ───────────────────────────────────────────────────────────────────

/// The graphs this suite draws compile (the materials' graph compiler) and
/// compose into the meshes' hit program (`HIT_KERNEL`: the drawers'
/// composition, lowered to explicit gradients) in both binding modes: what
/// the hit programs compile off the frame is valid WGSL.
#[test]
fn material_graphs_compose_into_the_hit_program() {
    use installed_plugins::materials_plugin::materials_component::graph::compile_material_graph;
    let dir = assets();
    let texture = dir.join("red.png");
    write_png(&texture, 16, |_, _| [230, 20, 20, 255]);
    let read = |folder: String| -> psgc::GraphDescription {
        let save: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(Path::new(&folder).join("shader_graph_save.json")).unwrap(),
        )
        .unwrap();
        serde_json::from_value(save["main_graph"].clone()).unwrap()
    };
    let graphs = [
        (
            read(colour_graph(&dir.join("compose_colour"), [0.1, 0.85, 0.1])),
            Default::default(),
        ),
        (
            read(textured_graph(
                &dir.join("compose_textured"),
                &texture,
                true,
            )),
            std::collections::HashMap::from([(texture.to_string_lossy().replace('\\', "/"), 0u32)]),
        ),
    ];
    let template = helio_mats::RadiantTemplateRegistry::new()
        .get(0)
        .cloned()
        .unwrap();
    for (graph, bindings) in graphs {
        let wgsl = compile_material_graph(&graph, &bindings).expect("the graph compiles");
        for binding in [
            helio_mats::MaterialBindingConfig {
                mode: helio_mats::MaterialBindingMode::BindingArray,
                max_textures: 256,
            },
            helio_mats::MaterialBindingConfig {
                mode: helio_mats::MaterialBindingMode::Expanded,
                max_textures: 16,
            },
        ] {
            let text = helio_mats::compute::kernel_source(
                &helio_pass_mesh_rays::surfaces::HIT_KERNEL,
                &template,
                &wgsl,
                binding,
            );
            let module = wgpu::naga::front::wgsl::parse_str(&text)
                .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&text)));
            wgpu::naga::valid::Validator::new(
                wgpu::naga::valid::ValidationFlags::all(),
                wgpu::naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&text)));
        }
    }
}

/// Mean linear RGB of the window `x0..x1`, `y0..y1`.
fn mean_in(rgba: &[u8], (x0, x1): (u32, u32), (y0, y1): (u32, u32)) -> Vec3 {
    let mut sum = Vec3::ZERO;
    for y in y0..y1 {
        for x in x0..x1 {
            let at = ((y * WIDTH + x) * 4) as usize;
            sum += Vec3::new(rgba[at] as f32, rgba[at + 1] as f32, rgba[at + 2] as f32) / 255.0;
        }
    }
    sum / ((x1 - x0) * (y1 - y0)) as f32
}

/// GI's bounce off a textured graph wall is red, off a procedural graph
/// wall green, and off a grey wall grey, on the ground before each: the
/// probes' hits shaded by each material's program (a procedural graph's
/// colour is in no row and no texture: only its program gives it).
#[test]
fn gi_bounce_takes_each_material_s_colour() {
    // The compile jobs' failures are `log` errors: shown.
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .try_init();
    let Some((device, queue)) = device() else {
        return;
    };
    let frames = Frames::new(device, queue);
    let dir = assets();
    let red = dir.join("red.png");
    write_png(&red, 16, |_, _| [230, 20, 20, 255]);
    let textured = textured_graph(&dir.join("red_wall"), &red, false);
    let green = colour_graph(&dir.join("green_wall"), [0.1, 0.85, 0.1]);
    let state = LevelEditorState::new();
    {
        let mut world = state.scene.world_mut();
        place(
            &mut world,
            "ground",
            [0.0, 0.0, 0.0],
            mesh_box(
                0x7a7e_0001,
                Vec3::new(0.0, -0.1, 0.0),
                Vec3::new(12.0, 0.1, 12.0),
                "",
                [0.8; 3],
            ),
        );
        for (k, (material, colour)) in [
            (textured.as_str(), [0.5; 3]),
            (green.as_str(), [0.5; 3]),
            ("", [0.5; 3]),
        ]
        .into_iter()
        .enumerate()
        {
            let x = (k as f32 - 1.0) * 3.5;
            place(
                &mut world,
                &format!("wall {k}"),
                [0.0, 0.0, 0.0],
                mesh_box(
                    0x7a7e_0010 + k as u128,
                    Vec3::new(x, 1.5, -2.0),
                    Vec3::new(1.4, 1.5, 0.15),
                    material,
                    colour,
                ),
            );
        }
        // A high sun from behind the eye: the walls' faces toward the eye
        // lit, their bounce on the ground before them.
        sun(&mut world, [-55.0, 160.0, 0.0]);
    }
    let mut renderer = renderer_for(&state);
    renderer
        .editor_mailbox()
        .set_viewport_debug_mode(INDIRECT_VIEW);
    let indirect = frames.render(&mut renderer, 240);
    dump("indirect", &indirect);
    let stat = |name: &str| {
        renderer
            .frame_stats()
            .and_then(|stats| stats.get(name))
            .unwrap_or(0)
    };
    let programs = stat("meshes.ray_programs");
    eprintln!(
        "the ray-traced scene's programs: {programs}; hit surfaces handed {}, bins {}, compiling {}, waiting for a graph {}, failed {}",
        stat("meshes.hit_programs_seen"),
        stat("meshes.hit_bins"),
        stat("meshes.hit_programs_pending"),
        stat("meshes.hit_programs_waiting"),
        stat("meshes.hit_programs_failed"),
    );
    assert!(
        programs >= 3,
        "the graphs' programs are not the rows' (only {programs} programs)"
    );
    // The ground just before each wall's foot: the editor camera at `EYE`
    // sees the walls' feet at row 95, their middles at columns 72, 160 and
    // 248 of this 320 x 180 view (measured on the frames).
    let before = |k: usize| {
        let x = 72 + 88 * k as u32;
        mean_in(&indirect, (x - 30, x + 30), (99, 111))
    };
    let (textured, graph, grey) = (before(0), before(1), before(2));
    eprintln!("bounce before the walls: textured {textured}, graph {graph}, grey {grey}");
    let chroma = |c: Vec3| c / c.max_element().max(1e-4);
    assert!(
        grey.max_element() > 0.02,
        "no indirect light on the ground: {grey}"
    );
    assert!(
        chroma(textured).x - chroma(textured).y > chroma(grey).x - chroma(grey).y + 0.05,
        "the textured wall's bounce is not its texture's red: {textured} (grey {grey})"
    );
    assert!(
        chroma(graph).y - chroma(graph).x > chroma(grey).y - chroma(grey).x + 0.05,
        "the graph wall's bounce is not the graph's green: {graph} (grey {grey})"
    );
}

/// A card cut out by its graph's texture alpha (left half leaves, right
/// half holes), upright between the sun and the ground: the ground in its
/// shadow is darker behind the leaves than behind the holes, in the lit
/// frame and in GI's sun visibility. Where the device has opacity micromaps, the
/// card is traced with the ones made from its texture.
#[test]
fn a_cut_out_casts_the_shadow_of_its_leaves_only() {
    let Some((device, queue)) = device() else {
        return;
    };
    let micromaps = device
        .features()
        .contains(wgpu::Features::EXPERIMENTAL_OPACITY_MICROMAP);
    let frames = Frames::new(device, queue);
    let dir = assets();
    let leaf = dir.join("half_leaf.png");
    write_png(&leaf, 64, |x, _| {
        if x < 32 {
            [40, 160, 40, 255]
        } else {
            [40, 160, 40, 0]
        }
    });
    let card = textured_graph(&dir.join("half_card"), &leaf, true);
    let state = LevelEditorState::new();
    {
        let mut world = state.scene.world_mut();
        place(
            &mut world,
            "ground",
            [0.0, 0.0, 0.0],
            mesh_box(
                0x7a7e_0101,
                Vec3::new(0.0, -0.1, 0.0),
                Vec3::new(12.0, 0.1, 12.0),
                "",
                [0.8; 3],
            ),
        );
        // The card: 4 m wide, 3 m tall, facing the eye; its UV u runs
        // along +x, so its left half (x < 0) is leaves.
        place(
            &mut world,
            "card",
            [0.0, 0.0, 0.0],
            mesh_card(0x7a7e_0102, Vec3::new(0.0, 2.0, -1.0), 2.0, 1.5, &card),
        );
        // A sun from behind the card, high: its shadow falls toward the eye.
        sun(&mut world, [-50.0, 0.0, 0.0]);
    }
    let mut renderer = renderer_for(&state);
    let lit = frames.render(&mut renderer, 240);
    dump("cut_out_lit", &lit);
    let traced_with = renderer
        .frame_stats()
        .and_then(|stats| stats.get("meshes.ray_micromaps"))
        .unwrap_or(0);
    eprintln!("meshes traced with micromaps: {traced_with} (device has them: {micromaps})");
    assert_eq!(traced_with, u64::from(micromaps));
    // The shadow falls about 1.7 m toward the eye from the card's middle.
    let leaves = mean_at(&lit, Vec3::new(-1.0, 0.0, 0.9));
    let holes = mean_at(&lit, Vec3::new(1.0, 0.0, 0.9));
    eprintln!("ground behind the leaves {leaves}, behind the holes {holes}");
    assert!(
        leaves.length() < holes.length() * 0.8,
        "the cut-out's holes cast a shadow too: leaves {leaves}, holes {holes}"
    );
}

/// A tree crown of `cards` leaf cards, 2 m wide each, turned every way in a ball
/// of 3 m.
fn crown(key: u128, cards: u32, material: &str) -> StaticMeshComponent {
    let mut state = 0x9e37_79b9_u32;
    let mut unit = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as f32 / u32::MAX as f32
    };
    let mut mesh = mesh_card(key, Vec3::ZERO, 1.0, 1.0, material);
    let (mut vertices, mut indices) = (Vec::new(), Vec::new());
    for _ in 0..cards {
        let mut ball = || loop {
            let p = Vec3::from_array(std::array::from_fn(|_| unit() * 2.0 - 1.0));
            if (0.01..1.0).contains(&p.length()) {
                break p;
            }
        };
        let (centre, normal) = (ball() * 3.0, ball().normalize());
        let (u, v) = normal.any_orthonormal_pair();
        let base = vertices.len() as u32;
        for (a, b) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            vertices.push(PackedVertex::from_components(
                (centre + u * a + v * b).to_array(),
                normal.to_array(),
                [(a + 1.0) * 0.5, (1.0 - b) * 0.5],
                u.to_array(),
                1.0,
            ));
        }
        indices.extend([0, 1, 2, 0, 2, 3].map(|corner| base + corner));
    }
    mesh.mesh_sections[0].index_count = indices.len() as u32;
    mesh.vertices = vertices.into();
    mesh.indices = indices.into();
    mesh.bounds_local = [0.0, 0.0, 0.0, 4.5];
    mesh
}

/// A measurement, run by name on a device with opacity micromaps: a grove of 25
/// crowns of leaf cards, drawn with `ray_tracing.cut_out_micromaps` on and off by
/// turns. Prints each GPU pass both ways, and how far the frames are apart
/// against two of the same setting. `RAY_TIER_DUMP_DIR` gets the frames.
#[test]
#[ignore = "a measurement: run it by name on a device with opacity micromaps"]
fn a_grove_with_and_without_micromaps() {
    use engine_state::settings::{global_config, NS_PROJECT};
    use std::collections::BTreeMap;

    const SIZE: [u32; 2] = [1600, 900];
    let Some((device, queue)) = device() else {
        return;
    };
    if !device
        .features()
        .contains(wgpu::Features::EXPERIMENTAL_OPACITY_MICROMAP)
    {
        eprintln!("skipped: no opacity micromaps");
        return;
    }
    let frames = Frames::sized(device, queue, SIZE);
    let dir = assets();
    let leaves = dir.join("leaves.png");
    // Eight by eight leaves, each an ellipse a little over a third of its cell.
    write_png(&leaves, 512, |x, y| {
        let of = |t: u32| ((t % 64) as f32 + 0.5) / 32.0 - 1.0;
        let edge = (of(x) / 0.55).hypot(of(y) / 0.85) - 1.0;
        let alpha = (0.5 - edge * 8.0).clamp(0.0, 1.0);
        [60, 130, 45, (alpha * 255.0) as u8]
    });
    let leaves = textured_graph(&dir.join("leaves"), &leaves, true);
    let state = LevelEditorState::new();
    {
        let mut world = state.scene.world_mut();
        let half = Vec3::new(60.0, 0.1, 60.0);
        place(
            &mut world,
            "ground",
            [0.0, 0.0, 0.0],
            mesh_box(0x7a7e_0201, Vec3::ZERO, half, "", [0.6; 3]),
        );
        for tree in 0..25 {
            let at = |i: i32| f64::from(i - 2) * 9.0;
            place(
                &mut world,
                &format!("tree {tree}"),
                [at(tree % 5), 4.5, at(tree / 5) - 20.0],
                crown(0x7a7e_0202, 250, &leaves),
            );
        }
        // From behind the eye: the crowns' lit side, and their shadows between them.
        sun(&mut world, [-50.0, 160.0, 0.0]);
    }
    pulsar_settings::register_all_settings(global_config());
    let switch = |on: bool| {
        global_config()
            .owner_handle(NS_PROJECT, "ray_tracing")
            .expect("the ray tracing settings")
            .set("cut_out_micromaps", on)
            .expect("set");
    };
    let mut renderer = renderer_for(&state);
    frames.render(&mut renderer, 300);

    let mut passes: BTreeMap<&str, [Vec<f32>; 2]> = BTreeMap::new();
    let mut last: [Vec<Vec<u8>>; 2] = Default::default();
    for run in 0..6 {
        let on = run % 2 == 0;
        switch(on);
        frames.render(&mut renderer, 240);
        let traced_with = renderer
            .frame_stats()
            .and_then(|stats| stats.get("meshes.ray_micromaps"))
            .unwrap_or(0);
        assert_eq!(traced_with, u64::from(on), "run {run}");
        for _ in 0..8 {
            let pixels = frames.render(&mut renderer, 31);
            let gpu = renderer.get_gpu_profiler_data();
            let each = gpu
                .render_metrics
                .iter()
                .map(|pass| (pass.name, pass.gpu_ms));
            for (name, ms) in each.chain([("total", gpu.total_gpu_ms)]) {
                passes.entry(name).or_default()[usize::from(on)].extend(ms);
            }
            last[usize::from(on)].push(pixels);
        }
    }
    let median = |values: &mut Vec<f32>| {
        values.sort_by(f32::total_cmp);
        values.get(values.len() / 2).copied().unwrap_or(0.0)
    };
    for (name, [off, on]) in &mut passes {
        let (off, on) = (median(off), median(on));
        if off.max(on) >= 0.05 {
            eprintln!("[grove] {name}: {off:.3} ms without, {on:.3} ms with");
        }
    }

    // The mean of a setting's frames, so that what stays apart is not noise.
    // Colour only: the alpha would hide a dark picture.
    let mean = |frames: &[Vec<u8>]| -> Vec<f32> {
        (0..frames[0].len())
            .map(|i| frames.iter().map(|f| f32::from(f[i])).sum::<f32>() / frames.len() as f32)
            .collect()
    };
    let apart = |a: &[f32], b: &[f32]| {
        let colour = a.iter().zip(b).enumerate().filter(|(i, _)| i % 4 != 3);
        colour.map(|(_, (a, b))| (a - b).abs()).sum::<f32>() / (a.len() * 3 / 4) as f32
    };
    let [off, on] = &last;
    let (first, second) = off.split_at(off.len() / 2);
    let noise = apart(&mean(first), &mean(second));
    let (off, on) = (mean(off), mean(on));
    let light = |mean: &[f32]| apart(mean, &vec![0.0; mean.len()]);
    eprintln!(
        "[grove] frames apart by {:.3} of 255 (two halves of one setting: {noise:.3}); mean {:.3} without, {:.3} with",
        apart(&off, &on),
        light(&off),
        light(&on),
    );
    if let Ok(dir) = std::env::var("RAY_TIER_DUMP_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        for (name, mean) in [("grove_without", &off), ("grove_with", &on)] {
            let bytes = mean.iter().map(|v| v.round() as u8).collect();
            image::RgbaImage::from_raw(SIZE[0], SIZE[1], bytes)
                .unwrap()
                .save(Path::new(&dir).join(format!("{name}.png")))
                .unwrap();
        }
    }
    assert!(light(&off) > 10.0, "a grove too dark to compare");
    assert!(
        (light(&off) - light(&on)).abs() < 0.05 * light(&off),
        "the grove's brightness"
    );
}

/// #1744: a static mesh that can deform (`Dynamic`) and whose vertices
/// change in place (no content key: a private GPU range) is refit in the
/// engine world's TLAS, its BLAS kept; a change of its triangles rebuilds
/// it. A rigid mesh beside it is built once and never again.
#[test]
fn a_deforming_static_mesh_is_refit_when_its_vertices_change_in_place() {
    let Some((device, queue)) = device() else {
        return;
    };
    let frames = Frames::new(device, queue);
    let state = LevelEditorState::new();
    {
        let mut world = state.scene.world_mut();
        sun(&mut world, [-0.9, 0.3, 0.0]);
        place(
            &mut world,
            "ground",
            [0.0, -0.5, 0.0],
            mesh_box(
                0xd5_0001,
                Vec3::ZERO,
                Vec3::new(8.0, 0.5, 8.0),
                "",
                [0.8; 3],
            ),
        );
        let mut cloth = mesh_box(0, Vec3::ZERO, Vec3::splat(0.5), "", [0.6, 0.3, 0.2]);
        cloth.geometry_key = MeshGeometryKey::NONE;
        cloth.movability = helio_component::components::ObjectMovability::Dynamic;
        place(&mut world, "cloth", [0.0, 1.0, 0.0], cloth);
    }
    let cloth = {
        let world = state.scene.world();
        world
            .query::<&StaticMeshComponent>()
            .find(|(_, mesh)| mesh.geometry_key == MeshGeometryKey::NONE)
            .map(|(entity, _)| entity)
            .expect("the deforming mesh")
    };
    let mut renderer = renderer_for(&state);
    let counters = |renderer: &HelioRenderer| {
        renderer
            .host_part::<installed_plugins::meshes_plugin::meshes_component::host_part::MeshesHostPart>()
            .and_then(|part| part.ray_scene())
            .map(|rays| (rays.blas_counters(), rays.instance_count()))
            .expect("the ray-traced scene")
    };
    frames.render(&mut renderer, 4);
    let (before, instances) = counters(&renderer);
    assert_eq!(instances, 2, "the ground and the deforming mesh are traced");

    // Its vertices move in place: a refit, not a new build.
    {
        let mut world = state.scene.world_mut();
        let mut mesh = world.get_mut::<StaticMeshComponent>(cloth).unwrap();
        let mut moved = mesh.vertices.to_vec();
        for vertex in &mut moved {
            vertex.position[1] += 0.25;
        }
        mesh.vertices = moved.into();
    }
    frames.render(&mut renderer, 2);
    let (moved, instances) = counters(&renderer);
    println!("before {before:?}, after the vertices moved {moved:?}");
    assert_eq!(instances, 2, "it stays traced");
    assert!(moved.refits > before.refits, "{before:?} -> {moved:?}");
    assert_eq!(moved.builds, before.builds, "no BLAS was built again");

    // Nothing changed: nothing is refit.
    frames.render(&mut renderer, 2);
    let (idle, _) = counters(&renderer);
    assert_eq!((idle.refits, idle.builds), (moved.refits, moved.builds));

    // Its triangles change: a rebuild.
    {
        let mut world = state.scene.world_mut();
        let mut mesh = world.get_mut::<StaticMeshComponent>(cloth).unwrap();
        let mut swapped = mesh.indices.to_vec();
        swapped.swap(0, 1);
        mesh.indices = swapped.into();
    }
    frames.render(&mut renderer, 2);
    let (rebuilt, instances) = counters(&renderer);
    assert_eq!(instances, 2);
    assert!(rebuilt.builds > idle.builds, "{idle:?} -> {rebuilt:?}");
}

/// #1749: two renderers of one level on one device (split viewports) hold each
/// static mesh's BLAS once between them and keep their own TLAS; the second
/// builds nothing, and closing the first leaves the second tracing.
#[test]
fn two_viewports_hold_one_blas_per_static_mesh() {
    let Some((device, queue)) = device() else {
        return;
    };
    let frames = Frames::new(device, queue);
    let state = LevelEditorState::new();
    {
        let mut world = state.scene.world_mut();
        sun(&mut world, [-0.9, 0.3, 0.0]);
        for (name, key, at) in [("ground", 0xb1_0001, -0.5), ("box", 0xb1_0002, 1.0)] {
            place(
                &mut world,
                name,
                [0.0, at, 0.0],
                mesh_box(key, Vec3::ZERO, Vec3::splat(0.5), "", [0.8; 3]),
            );
        }
    }
    let traced = |renderer: &HelioRenderer| {
        renderer
            .host_part::<installed_plugins::meshes_plugin::meshes_component::host_part::MeshesHostPart>()
            .and_then(|part| part.ray_scene())
            .map(|rays| {
                (
                    rays.shared_blas_memory(),
                    rays.own_blas_memory(),
                    rays.blas_counters().builds,
                    rays.instance_count(),
                )
            })
            .expect("the ray-traced scene")
    };

    let mut first = renderer_for(&state);
    frames.render(&mut first, 6);
    let (alone, own, builds, instances) = traced(&first);
    assert_eq!(instances, 2);
    assert_eq!((alone.count, own.count), (2, 0), "{alone:?} {own:?}");
    assert!(alone.bytes > 0);

    let mut second = renderer_for(&state);
    frames.render(&mut second, 6);
    let (both, own, builds_after, instances) = traced(&second);
    assert_eq!(instances, 2, "the second view traces them too");
    assert_eq!((both.count, own.count), (2, 0), "{both:?} {own:?}");
    assert_eq!(builds_after, builds, "and built nothing");
    assert_eq!(both.bytes_before_compaction, alone.bytes_before_compaction);

    drop(first);
    frames.render(&mut second, 4);
    let (left, _, _, instances) = traced(&second);
    assert_eq!((left.count, instances), (2, 2), "the last view keeps them");
}

/// A device configured with `hardware_ray_queries: false` (no env var), as a
/// no-ray-query GPU exposes itself to Helio.
fn device_without_ray_queries() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .ok()?;
    let features =
        helio::required_wgpu_features_with(helio::usable_adapter_features(&adapter), false);
    assert!(
        !features.contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY),
        "hardware_ray_queries = false must omit EXPERIMENTAL_RAY_QUERY"
    );
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        experimental_features: helio::required_experimental_features(features),
        ..Default::default()
    }))
    .ok()
}

/// Phase r6 step 10: with `hardware_ray_queries = false` (no env var), the
/// shadow atlas + `AtlasOcclusion` tracer take over: an opaque wall shadows
/// both the opaque ground (via `AtlasOcclusion` answering `DirectInfinite`)
/// and a semi-transparent forward surface (via `ForwardShadows` + Z-binned
/// `light_forward.wgsl`).
#[test]
fn no_ray_query_tier_shadows_opaque_and_transparent_surfaces() {
    let Some((device, queue)) = device_without_ray_queries() else {
        eprintln!("skipped no_ray_query: adapter unavailable");
        return;
    };
    let frames = Frames::new(device, queue);
    let state = LevelEditorState::new();
    {
        let mut world = state.scene.world_mut();
        // Opaque ground lit by the sun through `AtlasOcclusion` + `DirectInfinite`.
        place(
            &mut world,
            "ground",
            [0.0, 0.0, 0.0],
            mesh_box(
                0x510a_0001,
                Vec3::new(0.0, -0.5, 0.0),
                Vec3::new(8.0, 0.5, 8.0),
                "",
                [0.7; 3],
            ),
        );
        // Semi-transparent white forward slab on the near side (`z in [-0.2, 2.5]`).
        let mut slab = mesh_box(
            0x510a_0002,
            Vec3::new(0.0, 0.08, 1.2),
            Vec3::new(4.5, 0.02, 1.2),
            "",
            [0.9; 3],
        );
        if let Some(surface) = slab.material_slots.slots[0].surface_override.as_mut() {
            surface.base_color[3] = 0.75;
            surface.alpha = 0.75;
        }
        place(&mut world, "forward_slab", [0.0, 0.0, 0.0], slab);
        // Opaque wall blocking the sun onto the left side (`x < 0`).
        place(
            &mut world,
            "blocker",
            [0.0, 0.0, 0.0],
            mesh_box(
                0x510a_0003,
                Vec3::new(-1.5, 1.8, -1.0),
                Vec3::new(1.5, 1.8, 0.25),
                "",
                [0.4; 3],
            ),
        );
        sun(&mut world, [-50.0, 0.0, 0.0]);
    }
    let mut renderer = renderer_for(&state);
    let lit = frames.render(&mut renderer, 32);
    dump("no_rq_shadow", &lit);
    // Opaque ground (z = -0.3) shadowed via `AtlasOcclusion` -> `DirectInfinite`.
    let ground_shadowed = mean_at(&lit, Vec3::new(-1.4, 0.0, -0.3));
    let ground_sunlit = mean_at(&lit, Vec3::new(1.4, 0.0, -0.3));
    // Transparent forward slab (z = 0.9) shadowed via `ForwardShadows`.
    let slab_shadowed = mean_at(&lit, Vec3::new(-1.4, 0.1, 0.9));
    let slab_sunlit = mean_at(&lit, Vec3::new(1.4, 0.1, 0.9));
    eprintln!(
        "[no_rq] ground shadowed={ground_shadowed}, sunlit={ground_sunlit}; slab shadowed={slab_shadowed}, sunlit={slab_sunlit}"
    );
    assert!(
        ground_sunlit.length() > 0.15,
        "[no_rq] sunlit ground unexpectedly dark: {ground_sunlit}"
    );
    assert!(
        ground_shadowed.length() < ground_sunlit.length() * 0.75,
        "[no_rq] ground did not receive AtlasOcclusion sun shadow: shadowed={ground_shadowed}, sunlit={ground_sunlit}"
    );
    assert!(
        slab_sunlit.length() > 0.15,
        "[no_rq] sunlit forward slab unexpectedly dark: {slab_sunlit}"
    );
    assert!(
        slab_shadowed.length() < slab_sunlit.length() * 0.75,
        "[no_rq] forward slab did not receive sun shadow: shadowed={slab_shadowed}, sunlit={slab_sunlit}"
    );
}

/// Flat voxel ground with a ball of voxels over it, a static wall, a movable
/// box and two plates, one sun: each casts its shadow, on the voxels and on
/// the meshes, and the box's shadow goes where the box does.
fn meshes_and_voxels_shadow(tier: &str, device: wgpu::Device, queue: wgpu::Queue) {
    use installed_plugins::voxel_plugin::voxel_component::{
        data::{VoxelBrushEdit, VoxelBrushOp, VoxelBrushShape},
        runtime::wait_for_voxel_worlds,
        world::material,
        VoxelTerrainComponent, VoxelTerrainLayersComponent,
    };
    // Frames are compared: automatic upscaling moves them by parts of a pixel.
    upscale("native");
    let frames = Frames::new(device, queue);
    let state = LevelEditorState::new();
    // A box on a pivot at `x`: its foot on the ground, 2.4 m tall.
    let post = |key| {
        mesh_box(
            key,
            Vec3::new(0.0, 1.2, 0.0),
            Vec3::new(0.6, 1.2, 0.15),
            "",
            [0.6; 3],
        )
    };
    let moving = {
        let mut world = state.scene.world_mut();
        let ground = world
            .spawn_object(engine_backend::scene::SpawnObject::new("ground"))
            .expect("spawn");
        let mut terrain = VoxelTerrainComponent::plane(64.0);
        terrain.edits.push(
            0,
            VoxelBrushEdit {
                center: [-4.4, 1.5, -1.0],
                radius: 0.8,
                shape: VoxelBrushShape::Sphere,
                op: VoxelBrushOp::Add,
                material: material::BRICK,
                height: 0.0,
            },
        );
        pulsar_world_registry::attach_value(&mut world, ground, terrain).unwrap();
        pulsar_world_registry::attach_value(
            &mut world,
            ground,
            VoxelTerrainLayersComponent::flat(0.0),
        )
        .unwrap();
        place(&mut world, "wall", [-2.6, 0.0, -1.0], post(0x510a_0020));
        let mut mover = post(0x510a_0021);
        mover.movability = helio_component::components::ObjectMovability::Movable;
        let moving = place(&mut world, "mover", [0.8, 0.0, -1.0], mover);
        // A plate in the voxel ball's shadow and one in the open.
        for (key, x) in [(0x510a_0022, -4.4), (0x510a_0023, 4.4)] {
            let plate = mesh_box(
                key,
                Vec3::new(0.0, 0.25, 0.0),
                Vec3::new(0.7, 0.05, 1.0),
                "",
                [0.7; 3],
            );
            place(&mut world, &format!("plate {x}"), [x, 0.0, 0.4], plate);
        }
        // From behind the objects, 50 degrees up: a shadow falls 0.84 m
        // toward the eye for each metre of height.
        sun(&mut world, [-50.0, 0.0, 0.0]);
        assert!(wait_for_voxel_worlds(
            &mut world,
            std::time::Duration::from_secs(120)
        ));
        moving
    };
    let mut renderer = renderer_for(&state);
    let at = |x: f32| Vec3::new(x, 0.0, 0.3);
    let plate = |x: f32| Vec3::new(x, 0.3, 0.3);
    let light = |frame: &[u8], p: Vec3| mean_at(frame, p).length();

    let before = frames.render(&mut renderer, 240);
    dump(&format!("{tier}_mixed_shadows_before"), &before);
    state
        .scene
        .world_mut()
        .get_mut::<engine_backend::scene::Transform>(moving)
        .unwrap()
        .get_mut()
        .position = [2.8, 0.0, -1.0];
    let after = frames.render(&mut renderer, 60);
    dump(&format!("{tier}_mixed_shadows_after"), &after);

    let open = light(&before, at(-0.9));
    let wall = light(&before, at(-2.6));
    let (old_shadowed, old_left) = (light(&before, at(0.8)), light(&after, at(0.8)));
    let (new_open, new_shadowed) = (light(&before, at(2.8)), light(&after, at(2.8)));
    let (ball, ball_open) = (light(&before, plate(-4.4)), light(&before, plate(4.4)));
    eprintln!(
        "[{tier}] ground open {open}, behind the wall {wall}; the box's first place {old_shadowed} then {old_left}, its second {new_open} then {new_shadowed}; plate under the voxel ball {ball}, in the open {ball_open}"
    );
    assert!(open > 0.05, "[{tier}] the voxel ground is dark: {open}");
    assert!(
        wall < open * 0.75,
        "[{tier}] the static wall casts no shadow on the voxels: {wall}, open {open}"
    );
    assert!(
        old_shadowed < old_left * 0.75,
        "[{tier}] the box's shadow is not where it stood, or stayed when it left: {old_shadowed} then {old_left}"
    );
    assert!(
        new_shadowed < new_open * 0.75,
        "[{tier}] the box's shadow did not follow it: {new_open} then {new_shadowed}"
    );
    assert!(
        ball < ball_open * 0.75,
        "[{tier}] the voxels cast no shadow on the mesh: {ball}, in the open {ball_open}"
    );
}

#[test]
fn meshes_and_voxels_shadow_by_rays() {
    if let Some((device, queue)) = device() {
        meshes_and_voxels_shadow("rays", device, queue);
    }
}

#[test]
fn meshes_and_voxels_shadow_by_maps() {
    if let Some((device, queue)) = device_without_ray_queries() {
        meshes_and_voxels_shadow("maps", device, queue);
    }
}

/// Puts an effect on an object.
type PlaceEffect = fn(&mut pulsar_scenedb::World, pulsar_scenedb::Entity);

fn puff(world: &mut pulsar_scenedb::World, object: pulsar_scenedb::Entity) {
    use installed_plugins::particles_plugin::particles_component::{
        ParticleEmitterComponent, ParticleEmitterShape,
    };
    let puff = ParticleEmitterComponent {
        max_particles: 2000,
        emit_rate: 20_000.0,
        lifetime: 600.0,
        lifetime_variation: 0.0,
        shape: ParticleEmitterShape::Sphere,
        spawn_radius: 0.4,
        velocity: [0.0; 3],
        velocity_variation: [0.0; 3],
        gravity: 0.0,
        turbulence: 0.0,
        start_size: 0.12,
        end_size: 0.12,
        start_color: [0.9, 0.9, 0.9, 1.0],
        end_color: [0.9, 0.9, 0.9, 1.0],
        lighting: 1.0,
        ..Default::default()
    };
    pulsar_world_registry::attach_value(world, object, puff).unwrap();
}

fn neural_fluid(world: &mut pulsar_scenedb::World, object: pulsar_scenedb::Entity) {
    use installed_plugins::neural_fluids_plugin::neural_fluids_component::FluidVolumeComponent;
    let smoke = FluidVolumeComponent {
        density: 6.0,
        size: [1.2; 3],
        ..Default::default()
    };
    pulsar_world_registry::attach_value(world, object, smoke).unwrap();
}

/// Each effect twice, before a tall wall that hides the sun from the left copy
/// only. The wall glows dimly: the copy before it is darker than it, the copy
/// in the open lighter than the black sky.
fn a_wall_shadows_the_effects(tier: &str, device: wgpu::Device, queue: wgpu::Queue) {
    let effects: [(&str, PlaceEffect); 2] = [("particles", puff), ("neural_fluids", neural_fluid)];
    // Frames are compared: automatic upscaling moves them by parts of a pixel.
    upscale("native");
    let frames = Frames::new(device, queue);
    let (hidden, open) = (Vec3::new(-1.6, 1.5, 0.6), Vec3::new(1.6, 1.5, 0.6));
    for (name, attach) in effects {
        let state = LevelEditorState::new();
        {
            let mut world = state.scene.world_mut();
            let mut wall = mesh_box(
                0x510a_0010,
                Vec3::new(-2.0, 3.0, -1.0),
                Vec3::new(2.0, 3.0, 0.1),
                "",
                [0.0; 3],
            );
            if let Some(surface) = wall.material_slots.slots[0].surface_override.as_mut() {
                surface.emissive = [1.0; 3];
                surface.emissive_intensity = 0.8;
            }
            place(&mut world, "wall", [0.0; 3], wall);
            // Bright: an effect scatters little of it toward the eye.
            sun_of(&mut world, [-50.0, 0.0, 0.0], 40.0);
        }
        let mut renderer = renderer_for(&state);
        let without = frames.render(&mut renderer, 8);
        {
            let mut world = state.scene.world_mut();
            for at in [hidden, open] {
                let object = world
                    .spawn_object(engine_backend::scene::SpawnObject::new(name))
                    .expect("spawn");
                world
                    .get_mut::<engine_backend::scene::Transform>(object)
                    .unwrap()
                    .get_mut()
                    .position = at.to_array().map(f64::from);
                attach(&mut world, object);
            }
        }
        // Each half of the frame without its middle, where the axes are drawn:
        // an effect covers part of it, in a shape of its own.
        let added = |with: &[u8], x| {
            let light = |rgba| mean_in(rgba, x, (20, 106)).element_sum() / 3.0;
            (light(with) - light(&without)) * 100.0
        };
        let (left, right) = ((8, 150), (170, 312));
        // The media make their density on a worker first, however fast the
        // frames: wait until both copies show what is asserted of them below.
        // Light in the open alone is no sign of that: a frame of the new objects
        // can differ by a little before their effect is drawn, and ended the
        // wait then.
        let started = std::time::Instant::now();
        loop {
            let frame = frames.render(&mut renderer, 1);
            let shown = added(&frame, right) > 0.3 && added(&frame, left) < -0.2;
            if shown || started.elapsed().as_secs() >= 60 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let waited = started.elapsed().as_secs_f32();
        eprintln!("[{tier}] {name}: waited {waited:.1} s for it");
        let with = frames.render(&mut renderer, 24);
        dump(&format!("{tier}_{name}_shadow"), &with);
        let (shadowed, sunlit) = (added(&with, left), added(&with, right));
        eprintln!("[{tier}] {name} adds {shadowed:.2} behind the wall, {sunlit:.2} in the open");
        assert!(sunlit > 0.3, "[{tier}] {name} is dark in the sun: {sunlit}");
        assert!(
            shadowed < -0.2,
            "[{tier}] {name} is missing or lit through the wall: {shadowed} behind it, {sunlit} in the open"
        );
    }
}

/// With ray tracing there are no shadow maps: the effects ask the meshes'
/// rays.
#[test]
fn a_wall_shadows_the_effects_by_rays() {
    if let Some((device, queue)) = device() {
        a_wall_shadows_the_effects("rays", device, queue);
    }
}

/// Without it, the effects read the shadow maps.
#[test]
fn a_wall_shadows_the_effects_by_maps() {
    if let Some((device, queue)) = device_without_ray_queries() {
        a_wall_shadows_the_effects("maps", device, queue);
    }
}

/// What each effect costs under a canopy of boxes at 1920x1080, with the
/// shadows as rays and as maps.
#[test]
#[ignore = "diagnostic: prints GPU timings"]
fn what_the_effects_shadows_cost() {
    use installed_plugins::neural_fluids_plugin::neural_fluids_component::FluidVolumeComponent;
    let fluid: PlaceEffect = |world, object| {
        let smoke = FluidVolumeComponent::default();
        pulsar_world_registry::attach_value(world, object, smoke).unwrap();
    };
    let effects: [(&str, PlaceEffect); 2] = [("Corona", puff), ("NeuralFluids", fluid)];
    for (tier, device) in [
        (
            "rays",
            device as fn() -> Option<(wgpu::Device, wgpu::Queue)>,
        ),
        ("maps", device_without_ray_queries),
    ] {
        let Some((device, queue)) = device() else {
            continue;
        };
        let frames = Frames::sized(device, queue, [1920, 1080]);
        for (name, attach) in effects {
            let state = LevelEditorState::new();
            {
                let mut world = state.scene.world_mut();
                for i in 0..400u32 {
                    let (x, z) = ((i % 20) as f32 - 9.5, (i / 20) as f32 - 9.5);
                    let leaf = mesh_box(
                        0x510a_0020,
                        Vec3::ZERO,
                        Vec3::new(0.25, 0.05, 0.25),
                        "",
                        [0.3; 3],
                    );
                    let y = 7.0 + (i % 7) as f32 * 0.4;
                    place(&mut world, "leaf", [x, y, z].map(f64::from), leaf);
                }
                sun(&mut world, [-50.0, 0.0, 0.0]);
                let object = world
                    .spawn_object(engine_backend::scene::SpawnObject::new(name))
                    .expect("spawn");
                world
                    .get_mut::<engine_backend::scene::Transform>(object)
                    .unwrap()
                    .get_mut()
                    .position = [0.0, 2.5, 0.0];
                attach(&mut world, object);
            }
            let mut renderer = renderer_for(&state);
            frames.render(&mut renderer, 8);
            // The media's density is made on a worker.
            std::thread::sleep(std::time::Duration::from_secs(5));
            frames.render(&mut renderer, 60);
            let mut taken: std::collections::BTreeMap<&str, Vec<f32>> = Default::default();
            for _ in 0..60 {
                frames.render(&mut renderer, 1);
                for (pass, ms) in renderer.gpu_timings().map(|t| t.1).unwrap_or_default() {
                    if [name, "Particles:", "Shadow"]
                        .iter()
                        .any(|n| pass.contains(n))
                    {
                        taken.entry(pass).or_default().push(ms);
                    }
                }
            }
            for (pass, mut ms) in taken {
                ms.sort_by(f32::total_cmp);
                eprintln!("[{tier}] {name}: {pass} {:.3} ms", ms[ms.len() / 2]);
            }
        }
    }
}

/// A colonnade: the sun and its shadows, and light that only bounces in.
fn colonnade(state: &LevelEditorState) {
    let mut world = state.scene.world_mut();
    let slab = |key, half| mesh_box(key, Vec3::ZERO, half, "", [0.7, 0.65, 0.6]);
    let ground = slab(0x57e9_0001, Vec3::new(14.0, 0.1, 14.0));
    place(&mut world, "ground", [0.0, -0.1, 0.0], ground);
    let roof = slab(0x57e9_0002, Vec3::new(10.0, 0.1, 5.0));
    place(&mut world, "roof", [0.0, 4.2, -5.0], roof);
    let wall = slab(0x57e9_0003, Vec3::new(10.0, 2.1, 0.1));
    place(&mut world, "wall", [0.0, 2.0, -9.9], wall);
    for i in 0..12i32 {
        let pillar = slab(0x57e9_0004, Vec3::new(0.25, 2.1, 0.25));
        let at = [
            f64::from(i % 6) * 3.0 - 7.5,
            2.0,
            f64::from(i / 6) * -4.0 - 1.0,
        ];
        place(&mut world, &format!("pillar {i}"), at, pillar);
    }
    sun(&mut world, [-40.0, 200.0, 0.0]);
}

/// Chooses the upscaling preset, as the settings window does.
fn upscale(preset: &str) {
    use engine_state::settings::{global_config, NS_PROJECT};
    pulsar_settings::register_all_settings(global_config());
    global_config()
        .owner_handle(NS_PROJECT, "rendering")
        .expect("the rendering settings")
        .set("tsr_quality", preset)
        .expect("set");
}

/// A measurement of `TsrQuality::Dynamic`'s step, on a fixed preset's change:
/// how long until frames of the new scale draw, the slowest frame until then
/// and the first one after, the GPU memory at rest and at its most, and how
/// far the picture is from the settled one, each of the first frames.
#[test]
#[ignore = "a measurement: run it by name"]
fn what_a_step_of_the_render_scale_costs() {
    use std::time::{Duration, Instant};

    let number = |name: &str, default: u32| {
        std::env::var(name).map_or(default, |value| value.parse().expect("a number"))
    };
    let height = number("RESOLUTION_STEP_HEIGHT", 1080);
    let size = [height * 16 / 9, height];
    let Some((device, queue)) = device().or_else(device_without_ray_queries) else {
        return;
    };
    let frames = Frames::sized(device, queue, size);
    let state = LevelEditorState::new();
    colonnade(&state);
    let megabytes = || {
        frames
            .device
            .generate_allocator_report()
            .map_or(0, |report| report.total_allocated_bytes >> 20)
    };
    let apart = |a: &[f32], b: &[u8]| {
        let colour = a.iter().zip(b).enumerate().filter(|(i, _)| i % 4 != 3);
        colour
            .map(|(_, (a, b))| (a - f32::from(*b)).abs())
            .sum::<f32>()
            / (a.len() * 3 / 4) as f32
    };
    let mut renderer = renderer_for(&state);
    // As the editor and a game build: the old graph draws until the new one is in.
    renderer.set_pipeline_build(engine_backend::subsystems::render::PipelineBuildMode::Background);
    // One frame's time on this thread, without the wait for the GPU.
    let draw = |renderer: &mut HelioRenderer| {
        let started = Instant::now();
        renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
        let _ = renderer.render_frame(
            &frames.device,
            &frames.queue,
            &frames.view,
            size[0],
            size[1],
            FORMAT,
        );
        let taken = started.elapsed();
        frames
            .device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        taken
    };
    let settled = number("RESOLUTION_STEP_SETTLED", 300) as usize;
    upscale("performance");
    while !renderer
        .health()
        .is_some_and(|(status, _)| status.is_ready())
    {
        draw(&mut renderer);
    }
    frames.render(&mut renderer, settled);
    for preset in ["quality", "native", "performance", "quality", "performance"] {
        let at_rest: Duration = (0..30).map(|_| draw(&mut renderer)).max().unwrap();
        let before = renderer.drawn_resolution().unwrap().internal;
        let held = megabytes();
        upscale(preset);
        let started = Instant::now();
        let (mut count, mut slowest, mut most) = (0, Duration::ZERO, held);
        let first = loop {
            let taken = draw(&mut renderer);
            most = most.max(megabytes());
            if renderer.drawn_resolution().unwrap().internal != before {
                break taken;
            }
            slowest = slowest.max(taken);
            count += 1;
        };
        let after = renderer.drawn_resolution().unwrap().internal;
        eprintln!(
            "[step] {before:?} to {after:?}: drawn after {:.0} ms and {count} frames; the slowest of them took {:.2} ms, the first of the new scale {:.2} ms, at rest {:.2} ms; {held} MB held, {most} MB at most",
            started.elapsed().as_secs_f64() * 1e3,
            slowest.as_secs_f64() * 1e3,
            first.as_secs_f64() * 1e3,
            at_rest.as_secs_f64() * 1e3,
        );
        let mut first_frames = vec![(1, frames.read())];
        for frame in 2..=64usize {
            draw(&mut renderer);
            if frame.is_power_of_two() {
                first_frames.push((frame, frames.read()));
            }
        }
        frames.render(&mut renderer, settled);
        let mut mean = vec![0.0f32; first_frames[0].1.len()];
        let mut last = Vec::new();
        for _ in 0..16 {
            last = frames.render(&mut renderer, 1);
            for (mean, value) in mean.iter_mut().zip(&last) {
                *mean += f32::from(*value) / 16.0;
            }
        }
        if let Ok(dir) = std::env::var("RAY_TIER_DUMP_DIR") {
            std::fs::create_dir_all(&dir).unwrap();
            for (frame, pixels) in first_frames.iter().chain([&(0, last.clone())]) {
                let [width, _] = after;
                image::RgbaImage::from_raw(size[0], size[1], pixels.clone())
                    .unwrap()
                    .save(Path::new(&dir).join(format!("step_to_{width}_{frame}.png")))
                    .unwrap();
            }
        }
        let errors: Vec<String> = first_frames
            .iter()
            .map(|(frame, pixels)| format!("{frame}: {:.3}", apart(&mean, pixels)))
            .collect();
        eprintln!(
            "[step] off the settled picture, of 255, by frame: {}; a settled frame {:.3}",
            errors.join(", "),
            apart(&mean, &last),
        );
    }
}

// ── Double darkening ────────────────────────────────────────────────────────

/// The crowns over the grove's floor, as a forest's owner describes them.
struct Crowns;

impl CanopyVolumeSource for Crowns {
    fn revision(&self) -> u64 {
        1
    }
    fn volumes_near(&self, _: [f64; 3], _: f32, out: &mut Vec<CanopyVolume>) {
        out.push(CanopyVolume {
            center: [0.0, 10.0, -6.0],
            half_extents: [14.0, 4.0, 14.0],
            density: 0.8,
            crowns: 2.0,
        });
    }
}

/// A grey material whose own ambient occlusion is `ao`.
fn occluded_graph(folder: &Path, ao: f32) -> String {
    let mut graph = psgc::GraphDescription::new("ray tier occluded");
    graph.add_node(graph_node("output", "fragment_output"));
    for (id, values, pin) in [
        ("grey", [0.5, 0.5, 0.5, 1.0], "base_color"),
        ("ao", [ao, 0.0, 0.0, 1.0], "ambient_occlusion"),
    ] {
        let mut constant = graph_node(id, "constant_vec4");
        for (name, value) in ["x", "y", "z", "w"].into_iter().zip(values) {
            constant
                .properties
                .insert(name.into(), serde_json::json!(value.to_string()));
        }
        graph.add_node(constant);
        if id == "ao" {
            graph.add_node(graph_node("ao_r", "component_r"));
            connect(&mut graph, id, "ao_r", "vec");
            connect(&mut graph, "ao_r", "output", pin);
        } else {
            connect(&mut graph, id, "output", pin);
        }
    }
    save_graph(folder, &graph)
}

/// The occlusion of a forest floor is counted once: the sky the crowns hide,
/// by global illumination's rays or, without it, by the canopy's sky
/// occlusion, never both; and the material's own occlusion multiplies what
/// either leaves. Run by name, on its own (it changes the project's settings):
/// `cargo test -p installed_plugins --test ray_tier_acceptance -- --ignored
/// a_forest_floor`. `RAY_TIER_DUMP_DIR` gets the frames.
#[test]
#[ignore = "run by name: it changes the project's settings"]
fn a_forest_floor_is_darkened_once() {
    use engine_state::settings::{global_config, NS_PROJECT};

    let Some((device, queue)) = device() else {
        return;
    };
    let frames = Frames::new(device, queue);
    let dir = assets();
    shipped_pipeline();
    pulsar_settings::register_all_settings(global_config());
    let set = |owner: &str, key: &str, value: engine_state::settings::ConfigValue| {
        global_config()
            .owner_handle(NS_PROJECT, owner)
            .expect("a registered settings owner")
            .set(key, value)
            .expect("set");
    };
    // Just in front of the eye, under the crowns.
    let floor = Vec3::new(0.0, 0.1, 0.0);

    // The indirect light on the floor, and whether the canopy's pass ran.
    let measure = |gi: bool, canopy: f64, ao: f32| -> (f32, bool) {
        set("gi", "enabled", gi.into());
        set("ray_tracing", "canopy_sky_occlusion", canopy.into());
        let material = occluded_graph(&dir.join(format!("ground-{ao}")), ao);
        let state = LevelEditorState::new();
        {
            let mut world = state.scene.world_mut();
            let half = Vec3::new(40.0, 0.1, 40.0);
            place(
                &mut world,
                "ground",
                [0.0, 0.0, 0.0],
                mesh_box(0x0dd0_0001, Vec3::ZERO, half, &material, [0.5; 3]),
            );
            let crowns = world
                .spawn_object(engine_backend::scene::SpawnObject::new("crowns"))
                .expect("spawn");
            world.insert(crowns, CanopyVolumes(std::sync::Arc::new(Crowns)));
            // The sky whose light the crowns hide.
            let sky = world
                .spawn_object(engine_backend::scene::SpawnObject::new("sky"))
                .expect("spawn");
            pulsar_world_registry::attach_value(&mut world, sky, AtmosphereComponent::default())
                .expect("the sky");
            sun(&mut world, [-50.0, 160.0, 0.0]);
        }
        let mut renderer = renderer_for(&state);
        renderer
            .editor_mailbox()
            .set_viewport_debug_mode(INDIRECT_VIEW);
        let picture = frames.render(&mut renderer, 240);
        dump(&format!("floor-gi{gi}-canopy{canopy}-ao{ao}"), &picture);
        let ran = renderer.graph_members().contains(&"CanopySkyPass");
        let light = mean_at(&picture, floor).element_sum() / 3.0;
        eprintln!("gi {gi}, canopy {canopy}, ao {ao}: light {light:.4}, canopy pass {ran}");
        (light, ran)
    };

    // With global illumination its rays meet the canopy: the pass is not built.
    let (traced, ran) = measure(true, 1.0, 1.0);
    assert!(!ran, "the crowns would darken the floor twice");
    let (traced_off, _) = measure(true, 0.0, 1.0);
    assert!(
        (traced - traced_off).abs() <= 0.02 * traced_off.max(0.05),
        "the canopy setting darkens a frame lit by rays: {traced} against {traced_off}"
    );

    // Without it the crowns darken the floor, and the material's occlusion
    // takes the same share with them as without them.
    let (under, ran) = measure(false, 1.0, 1.0);
    assert!(ran);
    let (open, _) = measure(false, 0.0, 1.0);
    let (under_ao, _) = measure(false, 1.0, 0.5);
    let (open_ao, _) = measure(false, 0.0, 0.5);
    set("gi", "enabled", true.into());
    set("ray_tracing", "canopy_sky_occlusion", 1.0.into());
    assert!(under < 0.8 * open, "the crowns hide sky: {under} of {open}");
    assert!(
        open_ao < open,
        "the material's occlusion shows: {open_ao} of {open}"
    );
    let (with, without) = (under_ao / under, open_ao / open);
    assert!(
        (with - without).abs() < 0.05,
        "the material keeps {with} under the crowns and {without} in the open"
    );
}

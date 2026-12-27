//! Mesh impostors end to end, headless (`docs/public/docs/engine-dev/geometry/mesh-impostors.md`): a
//! dense mesh with `impostor` on, small enough on screen to switch, is baked
//! in the background and then drawn from its atlas through the editor's real
//! `HelioRenderer`; up close, and with it off, the triangles draw.
//!
//! No adapter: skipped. Run with `--nocapture` to see the measured
//! differences; set `RENDER_ACCEPTANCE_DUMP_DIR` to write the frames as PNGs.

// The meshes' features register with the renderer as in the editor.
use installed_plugins as _;
use std::time::{Duration, Instant};

use engine_backend::scene::SceneWorldExt;
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use helio_mats::asset::{SurfaceMaterialDocument, MATERIAL_ASSET_KIND};
use helio_mesh_api::MeshUpload;
use helio_vg_format::debug_view::VgDebugView;
use installed_plugins::meshes_plugin::meshes_component::components::{
    MeshAssetPath, MeshGeometryKey, StaticMeshComponent, StaticMeshMaterialSlot,
};
use installed_plugins::meshes_plugin::meshes_component::host_part::{
    impostor_runtime, virtual_geometry_runtime,
};
use installed_plugins::meshes_plugin::meshes_component::impostor_store::atlas_files;
use installed_plugins::meshes_plugin::meshes_component::mesh_cache::{
    content_id_for_bytes, encode_asset, MeshAssetSettings, MeshAssetUpload, MeshLocalBounds,
    MeshMaterialSlot,
};
use pulsar_scenedb::AssetId;
use ui_level_editor::LevelEditorState;

#[path = "common/impostor_scene.rs"]
mod impostor_scene;
use impostor_scene::*;
#[path = "common/material_graphs.rs"]
mod material_graphs;
use material_graphs::{textured_graph, write_png};

/// Reverse-Z: nothing was drawn.
const DEPTH_CLEAR: f32 = 0.0;
/// Frames rendered before one is read: the temporal resolve settles.
const SETTLE: usize = 48;
/// Frames a stored atlas's coverage is compared over ([`against_all`]).
const COVERAGE_FRAMES: usize = 16;

/// The sphere drawn with material graphs sampling a texture far larger than
/// the streaming's coarse tier: the upper half textured, the lower half cut
/// out by the texture's alpha, a grid of holes.
fn textured_mesh(project: &std::path::Path, impostor: bool) -> StaticMeshComponent {
    let texture = project.join("tiles.png");
    write_png(&texture, 1024, |x, y| {
        let block = (x / 512 + y / 512) % 2;
        // Stripes a coarse mip averages to one colour.
        let stripe = if (x / 8) % 2 == 0 { 40 } else { 0 };
        let rgb = if block == 0 {
            [200 + stripe, 60, 30]
        } else {
            [30, 150 + stripe, 60]
        };
        let hole = x % 512 < 220 && y % 512 < 220;
        [rgb[0], rgb[1], rgb[2], if hole { 0 } else { 255 }]
    });
    let mut mesh = lumpy_mesh(impostor);
    let content: u128 = 0x5eed_c0de_0000_0000_0000_0000_1afb_0002;
    mesh.mesh_asset = MeshAssetPath::generated(content);
    mesh.geometry_key = MeshGeometryKey(content);
    mesh.material_slots.slots = [("textured", false), ("cut_out", true)]
        .map(|(name, masked)| StaticMeshMaterialSlot {
            material_asset: textured_graph(&project.join(name), &texture, masked)
                .as_str()
                .into(),
            ..Default::default()
        })
        .into();
    mesh
}

struct Frame {
    color: Vec<u8>,
    /// At the render resolution, which may be below the output's.
    depth: Vec<f32>,
    depth_width: usize,
}

#[derive(Debug)]
struct Comparison {
    /// Pixels either frame draws the mesh on.
    covered: [usize; 2],
    /// Pixels one draws and the other not, over the reference's.
    coverage_error: f32,
    /// Mean luminance over the mesh, the candidate's over the reference's.
    luminance_ratio: f32,
    /// Mean absolute channel difference (0..255) where both draw.
    color_error: f32,
}

impl Frame {
    /// Whether the mesh covers an output pixel.
    fn drawn(&self, pixel: usize) -> bool {
        self.depth_at(pixel) != DEPTH_CLEAR
    }

    fn depth_at(&self, pixel: usize) -> f32 {
        let (width, size) = (self.depth_width, SIZE as usize);
        let (x, y) = (pixel % size, pixel / size);
        self.depth[y * width / size * width + x * width / size]
    }

    fn luminance(&self, pixel: usize) -> f32 {
        let p = &self.color[pixel * 4..];
        0.2126 * f32::from(p[0]) + 0.7152 * f32::from(p[1]) + 0.0722 * f32::from(p[2])
    }

    /// `self` against the reference.
    fn against(&self, reference: &Frame) -> Comparison {
        against_all(std::slice::from_ref(self), std::slice::from_ref(reference))
    }

    /// The share of the mesh's pixels inside a patch of a hue neither the red
    /// nor the blue of its materials has. A patch: the pixel and its four
    /// neighbours, which leaves out the thin lines a gizmo axis or the blend of
    /// the two materials make.
    fn foreign_patches(&self) -> f32 {
        let size = SIZE as usize;
        let foreign = |p: usize| {
            let [r, g, b] = [0, 1, 2].map(|c| f32::from(self.color[p * 4 + c]));
            let red = r > 2.0 * g && r > 2.0 * b;
            let blue = b > 1.4 * g && b > 2.0 * r;
            r.max(g).max(b) > 24.0 && !red && !blue
        };
        let drawn: Vec<_> = (0..self.color.len() / 4)
            .filter(|&p| self.drawn(p))
            .collect();
        let patched = drawn
            .iter()
            .filter(|&&p| {
                let (x, y) = (p % size, p / size);
                (1..size - 1).contains(&x)
                    && (1..size - 1).contains(&y)
                    && [p, p - 1, p + 1, p - size, p + size]
                        .into_iter()
                        .all(foreign)
            })
            .count();
        patched as f32 / drawn.len().max(1) as f32
    }

    /// The share of the mesh whose pixels clipped: brightness compared on
    /// those says nothing.
    fn clipped(&self) -> f32 {
        let drawn: Vec<_> = (0..self.color.len() / 4)
            .filter(|&p| self.drawn(p))
            .collect();
        let clipped = drawn.iter().filter(|&&p| self.luminance(p) > 250.0).count();
        clipped as f32 / drawn.len().max(1) as f32
    }

    fn dump(&self, name: &str) {
        let Some(dir) = std::env::var_os("RENDER_ACCEPTANCE_DUMP_DIR") else {
            return;
        };
        let path = std::path::Path::new(&dir).join(format!("impostor_{name}.png"));
        image::save_buffer(&path, &self.color, SIZE, SIZE, image::ColorType::Rgba8)
            .expect("write dump");
    }
}

/// `mine` against `theirs`, two captures of as many frames each. Coverage is
/// compared by the share of the frames that draw the mesh on each pixel: an
/// impostor's edge is dithered anew every frame, so two single frames differ
/// there by chance alone (about as much as the bound on a stored atlas).
fn against_all(mine: &[Frame], theirs: &[Frame]) -> Comparison {
    assert_eq!(mine.len(), theirs.len());
    let (mut covered, mut reference_covered, mut only, mut both) = (0usize, 0usize, 0usize, 0usize);
    let (mut my_light, mut their_light, mut error) = (0.0f64, 0.0f64, 0.0f64);
    for pixel in 0..mine[0].color.len() / 4 {
        let (mut here, mut there) = (0usize, 0usize);
        for (frame, reference) in mine.iter().zip(theirs) {
            let (a, b) = (frame.drawn(pixel), reference.drawn(pixel));
            here += usize::from(a);
            there += usize::from(b);
            if a {
                my_light += f64::from(frame.luminance(pixel));
            }
            if b {
                their_light += f64::from(reference.luminance(pixel));
            }
            if a && b {
                both += 1;
                error += (0..3)
                    .map(|c| {
                        f64::from(
                            frame.color[pixel * 4 + c].abs_diff(reference.color[pixel * 4 + c]),
                        )
                    })
                    .sum::<f64>()
                    / 3.0;
            }
        }
        covered += here;
        reference_covered += there;
        only += here.abs_diff(there);
    }
    Comparison {
        covered: [covered / mine.len(), reference_covered / mine.len()],
        coverage_error: only as f32 / reference_covered.max(1) as f32,
        luminance_ratio: ((my_light / covered.max(1) as f64)
            / (their_light / reference_covered.max(1) as f64).max(1e-6))
            as f32,
        color_error: (error / both.max(1) as f64) as f32,
    }
}

struct Harness {
    device: wgpu::Device,
    queue: wgpu::Queue,
    texture: wgpu::Texture,
}

impl Harness {
    fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("impostor-acceptance-target"),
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
        Self {
            device,
            queue,
            texture,
        }
    }

    fn renderer(&self, state: &LevelEditorState, camera: EditorCameraState) -> HelioRenderer {
        let mut renderer = HelioRenderer::new(state.scene.shared_scene());
        renderer.set_editor_camera_state(camera);
        renderer
            .editor_mailbox()
            .set_render_pipeline(Some(shipped_pipeline()));
        renderer
    }

    /// [`Self::renderer`] without camera jitter, for frames compared between
    /// renderers: each is captured after however many frames its load took,
    /// so their jitter phases would differ along every edge.
    fn unjittered(&self, state: &LevelEditorState, camera: EditorCameraState) -> HelioRenderer {
        let mut renderer = self.renderer(state, camera);
        renderer.set_camera_jitter_override(Some([0.0, 0.0]));
        renderer
    }

    fn frames(
        &self,
        renderer: &mut HelioRenderer,
        camera: EditorCameraState,
        frames: usize,
    ) -> Frame {
        let view = self.texture.create_view(&Default::default());
        let mut encoded = false;
        for frame in 0..frames {
            // A still camera lets the renderer skip frames.
            let yaw = camera.yaw + if frame % 2 == 0 { 1e-4 } else { 0.0 };
            renderer.set_editor_camera_state(EditorCameraState { yaw, ..camera });
            renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
            encoded |= renderer
                .render_frame(&self.device, &self.queue, &view, SIZE, SIZE, FORMAT)
                .is_some();
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
        }
        assert!(encoded, "no frame was encoded");
        let depth = renderer
            .debug_depth_texture()
            .expect("renderer initialized");
        Frame {
            depth_width: depth.width() as usize,
            color: self.read_texture(&self.texture, wgpu::TextureAspect::All),
            depth: self
                .read_texture(depth, wgpu::TextureAspect::DepthOnly)
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect(),
        }
    }

    /// The next [`COVERAGE_FRAMES`] frames of a settled view.
    fn sequence(&self, renderer: &mut HelioRenderer, camera: EditorCameraState) -> Vec<Frame> {
        (0..COVERAGE_FRAMES)
            .map(|_| self.frames(renderer, camera, 2))
            .collect()
    }

    /// Renders until an atlas is resident, then settles.
    fn until_resident(&self, renderer: &mut HelioRenderer, camera: EditorCameraState) -> Frame {
        let start = Instant::now();
        loop {
            self.frames(renderer, camera, 4);
            let runtime = impostor_runtime(renderer).expect("the viewport renderer is built");
            if !runtime.ready().is_empty() {
                println!(
                    "atlas resident after {:.1} s",
                    start.elapsed().as_secs_f64()
                );
                return self.frames(renderer, camera, SETTLE);
            }
            assert!(
                start.elapsed() < Duration::from_secs(240),
                "the impostor atlas never became resident"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// The depth bits of the square `tile` (`x`, `y`, side) of a shadow atlas.
    fn depth_tile(&self, atlas: &wgpu::TextureView, [x, y, size]: [u32; 3]) -> Vec<u32> {
        let source = format!(
            "@group(0) @binding(0) var atlas: texture_depth_2d_array;
             @group(0) @binding(1) var<storage, read_write> out: array<u32>;
             @compute @workgroup_size(8, 8)
             fn main(@builtin(global_invocation_id) g: vec3u) {{
                 if g.x >= {size}u || g.y >= {size}u {{ return; }}
                 out[g.y * {size}u + g.x] = bitcast<u32>(textureLoad(atlas, vec2u({x}u, {y}u) + g.xy, 0, 0));
             }}"
        );
        let module = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
        let pipeline = self
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: None,
                layout: None,
                module: &module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            });
        let bytes = u64::from(size * size) * 4;
        let [out, staging] = [
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        ]
        .map(|usage| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: bytes,
                usage,
                mapped_at_creation: false,
            })
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(atlas),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: out.as_entire_binding(),
                },
            ],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(size.div_ceil(8), size.div_ceil(8), 1);
        }
        encoder.copy_buffer_to_buffer(&out, 0, &staging, 0, bytes);
        self.queue.submit([encoder.finish()]);
        staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.expect("map readback"));
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let mapped = staging.slice(..).get_mapped_range().expect("mapped range");
        mapped
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect()
    }

    fn read_texture(&self, texture: &wgpu::Texture, aspect: wgpu::TextureAspect) -> Vec<u8> {
        read_texture(&self.device, &self.queue, texture, aspect)
    }
}

/// The open project is the process's one: a test holds it while it runs.
static PROJECT: std::sync::Mutex<()> = std::sync::Mutex::new(());

type Setup = (
    Harness,
    std::path::PathBuf,
    std::sync::MutexGuard<'static, ()>,
);

/// A device and a project of its own (`name`): the atlas cache starts empty.
/// `None`: no GPU adapter.
fn setup(name: &str) -> Option<Setup> {
    let held = PROJECT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .with_test_writer()
        .try_init();
    let Some((device, queue)) = device() else {
        eprintln!("skipping: no GPU adapter available");
        return None;
    };
    let project = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&project);
    std::fs::create_dir_all(&project).expect("a project folder");
    if engine_state::get_project_path().is_none() {
        engine_state::EngineContext::new().set_global();
    }
    engine_state::set_project_path(project.to_string_lossy().into_owned());
    Some((Harness::new(device, queue), project, held))
}

#[test]
fn a_small_mesh_is_drawn_from_its_impostor_and_a_near_one_from_its_triangles() {
    let Some((harness, project, _held)) = setup("impostor-acceptance") else {
        return;
    };
    // The bounds span about 140 of the 512 lines: past the 256-pixel switch.
    let far = camera(6.0);
    // And about 560: the triangles draw.
    let near = camera(1.6);

    let state = scene(lumpy_mesh(false));
    let mut renderer = harness.unjittered(&state, far);
    // A cold renderer's first frames may not draw the mesh yet.
    harness.frames(&mut renderer, far, 4 * SETTLE);
    let far_classic = harness.frames(&mut renderer, far, SETTLE);
    far_classic.dump("far_triangles");
    let near_classic = harness.frames(&mut renderer, near, SETTLE);
    near_classic.dump("near_triangles");
    drop(renderer);

    let state = scene(lumpy_mesh(true));
    let mut renderer = harness.unjittered(&state, far);
    let far_impostor = harness.until_resident(&mut renderer, far);
    far_impostor.dump("far_impostor");
    let far_frames = harness.sequence(&mut renderer, far);
    let near_impostor = harness.frames(&mut renderer, near, SETTLE);
    near_impostor.dump("near_switched_back");

    let cache = project.join(".pulsar/cache/impostor");
    assert_eq!(
        std::fs::read_dir(&cache).map(Iterator::count).ok(),
        Some(1),
        "the atlas is kept in the project's cache"
    );

    // A later run reads the cached atlas; it does not bake again.
    let atlas = std::fs::read_dir(&cache)
        .expect("cache folder")
        .next()
        .expect("one atlas")
        .expect("readable entry")
        .path();
    let written = std::fs::metadata(&atlas)
        .and_then(|m| m.modified())
        .expect("atlas time");
    drop(renderer);
    let mut renderer = harness.unjittered(&state, far);
    let reloaded = harness.until_resident(&mut renderer, far);
    assert_eq!(
        std::fs::metadata(&atlas)
            .and_then(|m| m.modified())
            .expect("atlas time"),
        written,
        "the atlas was baked again"
    );
    let reload_difference = against_all(&harness.sequence(&mut renderer, far), &far_frames);
    println!("far, reloaded atlas against baked: {reload_difference:?}");
    assert!(
        reload_difference.coverage_error < 0.02 && reload_difference.color_error < 1.0,
        "the cached atlas draws differently: {reload_difference:?}"
    );

    let far_difference = far_impostor.against(&far_classic);
    println!("far, impostor against triangles: {far_difference:?}");
    let near_difference = near_impostor.against(&near_classic);
    println!("near, impostors on against off: {near_difference:?}");
    assert!(far_difference.covered[1] > 5000, "the mesh is not drawn");
    assert!(far_classic.clipped() < 0.01, "the frame is overexposed");
    assert!(
        far_difference.coverage_error < 0.08,
        "the impostor's silhouette differs: {far_difference:?}"
    );
    assert!(
        (0.9..1.1).contains(&far_difference.luminance_ratio),
        "the impostor's brightness differs: {far_difference:?}"
    );
    assert!(
        far_difference.color_error < 4.0,
        "the impostor's colours differ: {far_difference:?}"
    );
    assert!(
        near_difference.coverage_error < 0.005 && near_difference.color_error < 2.0,
        "up close the triangles must draw: {near_difference:?}"
    );
    // The far frame is not the triangles': its depth is the march's.
    let same_depth = (0..(SIZE * SIZE) as usize)
        .filter(|&pixel| {
            far_classic.drawn(pixel) && far_classic.depth_at(pixel) == far_impostor.depth_at(pixel)
        })
        .count();
    assert!(
        same_depth * 2 < far_difference.covered[1],
        "the far mesh is still drawn from its triangles ({same_depth} identical depths)"
    );
}

/// The upscaling preset for as long as this lives; dropping it restores the
/// shipped one (the settings are the process's).
struct Upscaling;

impl Upscaling {
    fn set(&self, preset: &str) {
        pulsar_settings::register_all_settings(engine_state::global_config());
        engine_state::global_config()
            .owner_handle(engine_state::settings::NS_PROJECT, "rendering")
            .expect("the rendering settings")
            .set("tsr_quality", preset)
            .expect("set");
    }
}

impl Drop for Upscaling {
    fn drop(&mut self) {
        self.set("auto");
    }
}

/// A size on screen is the display's: just inside the switch size the impostor
/// draws, just outside the triangles, at every render scale. A new scale is the
/// next frame's, in the graph that already drew, and its picture is the one of
/// a renderer made at it.
#[test]
fn a_new_render_scale_moves_no_hand_over_and_needs_no_new_graph() {
    let Some((harness, _project, _held)) = setup("impostor-render-scale") else {
        return;
    };
    // Where the bounds are as wide on the display as the switch: in radii from
    // the mesh, as `camera` takes it (45 degrees, up a third of the way).
    let shipped = helio_mesh_api::ImpostorSwitch {
        size: helio_core::DisplayPixels(680.0),
        ..Default::default()
    };
    let projection = 1.0 / 22.5f32.to_radians().tan();
    let width = helio_mesh_api::impostor_switch_width(RADIUS, shipped);
    let at_switch = projection * SIZE as f32 / width / (1.0f32 + 1.0 / 9.0).sqrt();
    let [near, far] = [0.85, 1.15].map(|side| camera(at_switch * side));

    // Any atlas shows which one draws: a small one is baked sooner.
    let _baking = [
        ("bake_views", 4.0, 12.0),
        ("bake_resolution", 64.0, 256.0),
        ("bake_texel_cm", 0.0, 5.5),
        ("bake_supersample", 1.0, 3.0),
        ("bake_occlusion_rays", 0.0, 6.0),
        ("bake_visibility_rays", 0.0, 12.0),
    ]
    .map(|(key, value, shipped)| ImpostorSetting::set(key, value, shipped));
    let upscaling = Upscaling;
    upscaling.set("performance");
    let state = scene(lumpy_mesh(true));
    let mut renderer = harness.unjittered(&state, far);
    harness.until_resident(&mut renderer, far);
    let built = renderer.graph_revision();
    let mut widths = Vec::new();
    for preset in ["performance", "native", "quality"] {
        upscaling.set(preset);
        harness.frames(&mut renderer, near, 1);
        let drawn = renderer.drawn_resolution().expect("a frame was drawn");
        widths.push(drawn.internal[0]);
        for (view, camera, impostors) in [("near", near, 0), ("far", far, 1)] {
            // The count is read back some frames later.
            harness.frames(&mut renderer, camera, 12);
            assert_eq!(
                stat(&renderer, helio_mesh_api::stats::IMPOSTOR_INSTANCES),
                impostors,
                "{preset}: impostors drawn {view} of the switch"
            );
        }
        println!("{preset}: the hand-over is where it was");
    }
    assert_eq!(widths, [SIZE / 2, SIZE, SIZE * 3 / 4]);
    assert_eq!(renderer.graph_revision(), built, "a scale built a graph");

    harness.frames(&mut renderer, far, SETTLE);
    let stepped = harness.sequence(&mut renderer, far);
    drop(renderer);
    let mut made = harness.unjittered(&state, far);
    harness.until_resident(&mut made, far);
    let difference = against_all(&stepped, &harness.sequence(&mut made, far));
    println!("stepped to a scale against made at it: {difference:?}");
    assert!(
        difference.coverage_error < 0.02 && difference.color_error < 1.0,
        "{difference:?}"
    );
}

#[test]
fn a_textured_cut_out_mesh_is_baked_with_its_materials() {
    let Some((harness, project, _held)) = setup("impostor-textured") else {
        return;
    };
    let (far, near) = (camera(6.0), camera(1.6));

    let state = scene(textured_mesh(&project, false));
    let mut renderer = harness.renderer(&state, far);
    // The graphs compile and the textures stream in.
    harness.frames(&mut renderer, near, 4 * SETTLE);
    harness
        .frames(&mut renderer, near, SETTLE)
        .dump("textured_near_triangles");
    let triangles = harness.frames(&mut renderer, far, 4 * SETTLE);
    triangles.dump("textured_far_triangles");
    drop(renderer);

    let state = scene(textured_mesh(&project, true));
    let mut renderer = harness.renderer(&state, far);
    harness.until_resident(&mut renderer, far);
    let impostor = harness.frames(&mut renderer, far, 4 * SETTLE);
    impostor.dump("textured_far_impostor");

    let difference = impostor.against(&triangles);
    println!("textured, impostor against triangles: {difference:?}");
    assert!(difference.covered[1] > 5000, "the mesh is not drawn");
    assert!(
        difference.coverage_error < 0.12,
        "the impostor's silhouette and holes differ: {difference:?}"
    );
    assert!(
        (0.9..1.1).contains(&difference.luminance_ratio),
        "the impostor's brightness differs: {difference:?}"
    );
    assert!(
        difference.color_error < 12.0,
        "the impostor's colours differ: {difference:?}"
    );
}

/// A mesh with a `.mesh` file keeps its atlas in a file beside it, which is
/// what ships with the mesh, and not in the project's cache.
#[test]
fn a_mesh_file_keeps_its_atlas_beside_it() {
    let Some((harness, project, _held)) = setup("impostor-mesh-file") else {
        return;
    };
    let far = camera(6.0);
    let file = project.join("assets/lumpy.mesh");
    // The upper half draws a material asset, the lower the imported surface.
    write_surface(&project.join(PAINT), [0.9, 0.2, 0.1]);
    write_mesh_file(&file, &lumpy_mesh(false), PAINT);
    // The asset's own setting turns the impostor on for a placed mesh.
    let placed = StaticMeshComponent::for_mesh_asset("assets/lumpy.mesh");
    assert!(placed.impostor, "the asset's setting seeds the instance");

    let state = scene(placed.clone());
    let mut renderer = harness.unjittered(&state, far);
    let baked = harness.until_resident(&mut renderer, far);
    baked.dump("mesh_file_far_impostor");
    let baked_frames = harness.sequence(&mut renderer, far);
    let atlas = project.join("assets/lumpy.mesh.impostor");
    assert_eq!(atlas_files(&file), [atlas.clone()]);
    // The bake's unfinished progress goes through the cache folder, which
    // stays; nothing may be left in it.
    let cached =
        std::fs::read_dir(project.join(".pulsar/cache/impostor")).map_or(0, Iterator::count);
    assert_eq!(cached, 0, "the atlas also went to the cache");
    let written = std::fs::metadata(&atlas)
        .and_then(|m| m.modified())
        .expect("atlas time");

    drop(renderer);
    let state = scene(placed);
    let mut renderer = harness.unjittered(&state, far);
    let reloaded = harness.until_resident(&mut renderer, far);
    assert_eq!(
        std::fs::metadata(&atlas)
            .and_then(|m| m.modified())
            .expect("atlas time"),
        written,
        "the atlas was baked again"
    );
    let reloaded_frames = harness.sequence(&mut renderer, far);
    let difference = against_all(&reloaded_frames, &baked_frames);
    println!("mesh file, reloaded atlas against baked: {difference:?}");
    assert!(difference.covered[1] > 5000, "the mesh is not drawn");
    assert!(
        difference.coverage_error < 0.02 && difference.color_error < 1.0,
        "the stored atlas draws differently: {difference:?}"
    );

    // Editing the material gives the atlas up and bakes it again.
    write_surface(&project.join(PAINT), [0.1, 0.8, 0.2]);
    state
        .scene
        .shared_scene()
        .write()
        .world
        .reload_asset(AssetId::of(MATERIAL_ASSET_KIND, PAINT));
    let start = Instant::now();
    while std::fs::metadata(&atlas)
        .and_then(|m| m.modified())
        .expect("atlas time")
        == written
    {
        harness.frames(&mut renderer, far, 4);
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "the edited material never rebaked the atlas"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let repainted = harness.until_resident(&mut renderer, far);
    repainted.dump("mesh_file_repainted_impostor");
    let change = against_all(&harness.sequence(&mut renderer, far), &reloaded_frames);
    println!("mesh file, repainted against before: {change:?}");
    assert!(
        change.coverage_error < 0.02 && change.color_error > 3.0,
        "the atlas does not show the edited material: {change:?}"
    );
}

/// The material asset the mesh file's upper half names.
const PAINT: &str = "assets/paint.mat";

/// A surface material document of colour `rgb` at `path`.
fn write_surface(path: &std::path::Path, rgb: [f32; 3]) {
    let document = SurfaceMaterialDocument {
        base_color: [rgb[0], rgb[1], rgb[2], 1.0],
        roughness: 0.8,
        ..Default::default()
    };
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("the assets folder");
    std::fs::write(path, serde_json::to_vec(&document).expect("a document"))
        .expect("write the material");
}

/// `mesh`'s geometry and surfaces as a native mesh asset with impostors on,
/// its first slot drawing the material asset `material`.
fn write_mesh_file(path: &std::path::Path, mesh: &StaticMeshComponent, material: &str) {
    let geometry = MeshUpload {
        vertices: mesh.source_vertices().to_vec(),
        indices: mesh.source_indices().to_vec(),
    };
    let asset = MeshAssetUpload {
        bounds: MeshLocalBounds::from_geometry(&geometry).expect("bounds"),
        sections: mesh.mesh_sections.clone(),
        material_slots: mesh
            .material_slots
            .slots
            .iter()
            .enumerate()
            .map(|(index, slot)| MeshMaterialSlot {
                source_material: None,
                name: format!("slot {index}"),
                surface: slot.surface_override.expect("a surface"),
                material_asset: if index == 0 {
                    material.into()
                } else {
                    String::new()
                },
            })
            .collect(),
        settings: MeshAssetSettings {
            impostor: true,
            ..Default::default()
        },
        geometry,
    };
    let id = content_id_for_bytes(&asset.geometry);
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("the assets folder");
    std::fs::write(path, encode_asset(&asset, id)).expect("write the mesh");
}

/// A level that streams, with one mesh drawn from its impostor.
fn rock_level() -> serde_json::Value {
    serde_json::json!({
        "version": "2.3", "components": {}, "metadata": {},
        "world_settings": {"level_streaming": true},
        "objects": [{
            "id": "rock", "name": "rock", "object_type": "Empty", "visible": true,
            "locked": false, "props": {},
            "transform": {"position": [3.0, -2.0, 1.0], "rotation": [10.0, 30.0, 5.0],
                          "scale": [1.1, 0.9, 1.0]},
            "component_instances": [{
                "class_name": "StaticMeshComponent",
                "data": {"mesh_asset": "assets/lumpy.mesh", "impostor": true},
            }],
        }],
    })
}

/// A streamed level's mesh whose cell is out is drawn from its atlas, as the
/// object itself is once its cell is in; no frame of the change is without it.
#[test]
fn a_mesh_whose_cell_is_out_is_drawn_as_the_one_that_is_in() {
    use engine_backend::scene::level_streaming::LevelStreaming;
    use engine_backend::scene::RuntimeLevel;
    let Some((harness, project, _held)) = setup("impostor-stand-in") else {
        return;
    };
    // Any atlas shows which one draws: a small one is baked sooner.
    let _baking = [
        ("bake_views", 4.0, 12.0),
        ("bake_resolution", 64.0, 256.0),
        ("bake_texel_cm", 0.0, 5.5),
        ("bake_supersample", 1.0, 3.0),
        ("bake_occlusion_rays", 0.0, 6.0),
        ("bake_visibility_rays", 0.0, 12.0),
    ]
    .map(|(key, value, shipped)| ImpostorSetting::set(key, value, shipped));
    write_surface(&project.join(PAINT), [0.9, 0.2, 0.1]);
    write_mesh_file(
        &project.join("assets/lumpy.mesh"),
        &lumpy_mesh(false),
        PAINT,
    );
    let path = project.join("far.level");
    std::fs::write(&path, rock_level().to_string()).expect("write the level");
    let mut prepared = RuntimeLevel::prepare(&path, &pulsar_class::ClassRegistry::default())
        .expect("the level loads");
    let cells = prepared
        .split_for_streaming(&Default::default())
        .expect("the mesh streams");
    let mut state = LevelEditorState::new();
    RuntimeLevel::apply_prepared(prepared, &mut state.scene.world_mut()).expect("it applies");
    let sun = add_sun(&mut state, Default::default());
    // A stand-in casts no shadow, not on itself either: all else is compared.
    let no_shadows = ui_level_editor::commands::execute_command(
        &mut state,
        ui_level_editor::commands::SceneCommand::SetComponentProperty {
            id: sun,
            class_name: "LightComponent".into(),
            component_index: 0,
            prop_name: "cast_shadows".into(),
            value: Box::new(false),
        },
    );
    assert!(no_shadows.changed);
    let mut streaming = LevelStreaming::new(cells);
    let mut go = |x: f64| {
        let shared = state.scene.shared_scene();
        let world = &mut shared.write().world;
        assert!(streaming.step(world, &[[x, 0.0, 0.0]], Duration::MAX));
        world.entity_for("rock")
    };
    let covered = |frame: &Frame| {
        let pixels = 0..(SIZE * SIZE) as usize;
        pixels.filter(|&pixel| frame.drawn(pixel)).count()
    };

    let (away, far) = (1e5, camera(6.0));
    assert!(go(away).is_none(), "the cell is out");
    let mut renderer = harness.unjittered(&state, far);
    harness.until_resident(&mut renderer, far).dump("stand_in");
    let instances =
        |renderer: &HelioRenderer| stat(renderer, helio_mesh_api::stats::IMPOSTOR_INSTANCES);
    assert_eq!(instances(&renderer), 1);
    let out = harness.sequence(&mut renderer, far);
    let whole = covered(&out[0]);
    assert!(whole > 5000, "nothing stands in for the mesh: {whole}");

    // Past the switch size too: there is no geometry to hand over to.
    // The last from inside the mesh's bounding sphere.
    for radii in [2.0, 1.4] {
        let near = harness.frames(&mut renderer, camera(radii), 12);
        assert!(
            covered(&near) > 4 * whole,
            "a wide one is not drawn at {radii}"
        );
    }
    harness.frames(&mut renderer, far, SETTLE);

    assert!(go(0.0).is_some(), "the cell is in");
    for frame in 0..60 {
        let now = covered(&harness.frames(&mut renderer, far, 1));
        assert!(
            now * 10 > whole * 9,
            "frame {frame} of coming in: {now} of {whole}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(instances(&renderer), 1, "the object alone");
    harness.frames(&mut renderer, far, SETTLE);
    let inside = harness.sequence(&mut renderer, far);
    let difference = against_all(&out, &inside);
    println!("stand-in against its object: {difference:?}");
    assert!(
        difference.coverage_error < 0.02 && difference.color_error < 1.0,
        "the change shows: {difference:?}"
    );

    assert!(go(away).is_none());
    for frame in 0..8 {
        let now = covered(&harness.frames(&mut renderer, far, 1));
        assert!(
            now * 10 > whole * 9,
            "frame {frame} of going out: {now} of {whole}"
        );
    }

    // What play destroyed is gone from afar too.
    let rock = go(0.0).expect("in again");
    let scene = state.scene.shared_scene();
    scene.write().world.despawn_tree(rock);
    assert!(go(away).is_none());
    let left = covered(&harness.frames(&mut renderer, far, 12));
    assert!(left * 50 < whole, "{left} pixels of a destroyed mesh");
}

/// With virtual geometry on the same mesh, a view small enough on screen draws
/// the impostor and no clusters, and a near one the clusters.
#[test]
fn a_virtualized_mesh_hands_over_to_its_impostor_in_the_distance() {
    let Some((harness, project, _held)) = setup("impostor-virtual") else {
        return;
    };
    let limits = harness.device.limits();
    if limits.max_storage_buffers_per_shader_stage < 20
        || limits.max_storage_textures_per_shader_stage < 8
    {
        eprintln!("skipping: the adapter lacks the virtual-geometry device limits");
        return;
    }
    let (far, near) = (camera(6.0), camera(1.6));
    write_surface(&project.join(PAINT), [0.9, 0.2, 0.1]);
    write_mesh_file(
        &project.join("assets/lumpy.mesh"),
        &lumpy_mesh(false),
        PAINT,
    );
    let mut placed = StaticMeshComponent::for_mesh_asset("assets/lumpy.mesh");
    placed.virtual_geometry = true;

    let state = scene(placed);
    let mut renderer = harness.renderer(&state, near);
    harness.until_resident(&mut renderer, far);
    let start = Instant::now();
    while !virtual_geometry_runtime(&renderer)
        .expect("the viewport renderer is built")
        .any_ready()
    {
        harness.frames(&mut renderer, near, 4);
        assert!(
            start.elapsed() < Duration::from_secs(240),
            "the virtual-geometry asset never became ready"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    harness.frames(&mut renderer, near, 4 * SETTLE);
    let near_shaded = harness.frames(&mut renderer, near, SETTLE);
    near_shaded.dump("virtual_near");
    harness.frames(&mut renderer, far, 4 * SETTLE);
    let far_shaded = harness.frames(&mut renderer, far, SETTLE);
    far_shaded.dump("virtual_far");

    // The cluster view gives every cluster a hashed colour and shows the rest
    // unlit, so only clusters have hues the two materials do not.
    renderer
        .editor_mailbox()
        .set_viewport_debug_mode(VgDebugView::ClusterId.id());
    let near_clusters = harness.frames(&mut renderer, near, SETTLE);
    near_clusters.dump("virtual_near_clusters");
    let far_clusters = harness.frames(&mut renderer, far, 4 * SETTLE);
    far_clusters.dump("virtual_far_clusters");

    let near_hues = near_clusters.foreign_patches();
    let far_hues = far_clusters.foreign_patches();
    println!("virtual geometry, share in cluster-coloured patches: near {near_hues:.3}, far {far_hues:.3}");
    let covered = far_shaded.against(&far_shaded).covered[0];
    assert!(covered > 5000, "the mesh is not drawn far");
    assert!(
        near_hues > 0.4,
        "up close the clusters must draw ({near_hues})"
    );
    assert!(
        far_hues < 0.01,
        "clusters still draw where the impostor does ({far_hues})"
    );
}

/// The depth bits of every resident tile of the sun's cached static layer (the
/// scene has no other light and nothing movable).
fn sun_faces(harness: &Harness, renderer: &HelioRenderer) -> Vec<Vec<u32>> {
    let residency = renderer
        .debug_offered(helio_light_api::SHADOW_VIEWS)
        .and_then(|views| views.residency.clone())
        .expect("shadow matrices");
    let tiles: Vec<[u32; 3]> = residency
        .residents
        .iter()
        .filter(|r| r.owner != 0)
        .flat_map(|r| {
            r.tiles
                .iter()
                .filter(|t| t.size > 0)
                .map(|t| [t.x, t.y, t.size])
        })
        .collect();
    assert!(!tiles.is_empty(), "the sun has no shadow faces");
    let atlas = renderer
        .debug_view_of(helio_light_api::STATIC_SHADOW_ATLAS)
        .expect("the static shadow atlas");
    tiles
        .iter()
        .map(|&tile| harness.depth_tile(atlas, tile))
        .collect()
}

fn caster_texels(faces: &[Vec<u32>]) -> usize {
    faces
        .iter()
        .flatten()
        .filter(|&&d| d != 1.0f32.to_bits())
        .count()
}

fn stat(renderer: &HelioRenderer, name: &str) -> u64 {
    renderer
        .frame_stats()
        .and_then(|s| s.get(name))
        .unwrap_or(0)
}

/// Renders until the tracer has been made (on a task), lists the caster and
/// writes its term, then settles: the cached faces are redrawn without it.
fn until_traced(
    harness: &Harness,
    renderer: &mut HelioRenderer,
    camera: EditorCameraState,
) -> Frame {
    let start = Instant::now();
    loop {
        harness.frames(renderer, camera, 4);
        assert_eq!(
            stat(renderer, "impostors.traced_unavailable"),
            0,
            "a traced shader was rejected"
        );
        // The grid alone lists casters too: the images are the tracer's own.
        if stat(renderer, "impostors.traced_casters") == 1
            && stat(renderer, "impostors.traced_image_bytes") > 0
        {
            return harness.frames(renderer, camera, 4 * SETTLE);
        }
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "the caster was never traced"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn tracer_ran(renderer: &HelioRenderer) -> bool {
    renderer
        .debug_pass_activity()
        .iter()
        .any(|(name, ran)| *ran && *name == "ImpostorTrace")
}

/// Whether the graph holds any of the tracer's passes.
fn has_tracer_passes(renderer: &HelioRenderer) -> bool {
    renderer
        .debug_pass_activity()
        .iter()
        .any(|(name, _)| name.starts_with("ImpostorTrace"))
}

#[test]
fn traced_casters_leave_the_sun_faces_and_come_back() {
    let Some((harness, _project, _held)) = setup("impostor-traced-faces") else {
        return;
    };
    if !harness
        .device
        .features()
        .contains(wgpu::Features::MULTI_DRAW_INDIRECT_COUNT)
        || !helio_core::texture_table_uses_binding_arrays(harness.device.features())
    {
        eprintln!("skipping: the tracer needs a GPU draw count and binding arrays");
        return;
    }
    let _off = traced_shadows(false);
    let far = camera(6.0);
    let state = shadowed_scene(false);
    let mut renderer = harness.renderer(&state, far);
    harness.until_resident(&mut renderer, far);
    harness.frames(&mut renderer, far, 4 * SETTLE);
    assert!(
        !has_tracer_passes(&renderer),
        "an off graph holds the tracer"
    );
    let off = sun_faces(&harness, &renderer);
    let cast = caster_texels(&off);
    println!("off: {} faces, {cast} caster texels", off.len());
    assert!(cast > 500, "the sphere casts into no sun face while off");

    let on_setting = traced_shadows(true);
    until_traced(&harness, &mut renderer, far);
    assert!(tracer_ran(&renderer), "the tracer does not run while on");
    // A debug mode two passes answer runs both.
    let views = renderer.editor_mailbox().viewport_debug_views();
    let ours: Vec<_> = views
        .iter()
        .filter(|v| v.name.starts_with("Traced"))
        .collect();
    assert_eq!(ours.len(), 4, "the tracer's debug views");
    for view in ours {
        let sharing: Vec<_> = views
            .iter()
            .filter(|v| v.debug_mode == view.debug_mode)
            .map(|v| v.name)
            .collect();
        assert_eq!(
            sharing.len(),
            1,
            "debug mode {} is shared: {sharing:?}",
            view.debug_mode
        );
    }
    let on = caster_texels(&sun_faces(&harness, &renderer));
    println!("on: {on} caster texels");
    assert_eq!(on, 0, "a traced caster is still in the sun's faces");

    drop(on_setting);
    harness.frames(&mut renderer, far, 4 * SETTLE);
    assert!(
        !has_tracer_passes(&renderer),
        "the graph still holds the tracer after it was turned off"
    );
    let back = sun_faces(&harness, &renderer);
    println!("off again: {} caster texels", caster_texels(&back));
    assert_eq!(back.len(), off.len());
    let differing: usize = off
        .iter()
        .zip(&back)
        .map(|(a, b)| a.iter().zip(b).filter(|(a, b)| a != b).count())
        .sum();
    assert_eq!(differing, 0, "the faces do not hold the caster as before");
}

/// The caster over an unbounded sea below it, whose planar reflection is a capture.
fn sea_scene() -> LevelEditorState {
    let mut state = shadowed_scene(false);
    let mut below = ui_level_editor::scene_edit::Transform::default();
    below.position = [0.0, -f64::from(RADIUS) * 1.5, 0.0];
    let sea = add_object_at(&mut state, "sea", below);
    assert!(
        ui_level_editor::commands::execute_command(
            &mut state,
            ui_level_editor::commands::SceneCommand::AddComponent {
                id: sea,
                class_name: "WaterVolumeComponent".into(),
                value: None,
            },
        )
        .changed
    );
    state
}

/// The bytes of tracer images the frame reports once the caster is traced:
/// the main view's, and a reflection capture's where it traces too.
fn traced_image_bytes(harness: &Harness, state: &LevelEditorState) -> u64 {
    let far = camera(6.0);
    let mut renderer = harness.renderer(state, far);
    harness.until_resident(&mut renderer, far);
    until_traced(harness, &mut renderer, far);
    let mut most = 0;
    for _ in 0..SETTLE {
        harness.frames(&mut renderer, far, 2);
        most = most.max(stat(&renderer, "impostors.traced_image_bytes"));
    }
    assert_eq!(stat(&renderer, "impostors.traced_unavailable"), 0);
    most
}

/// `impostors.traced_shadows_in_reflections`: a capture's graph traces too, so
/// the frame holds its images beside the main view's; off, only the main view's.
#[test]
fn a_reflection_capture_traces_the_casters_when_asked() {
    let Some((harness, _project, _held)) = setup("impostor-traced-capture") else {
        return;
    };
    if !harness
        .device
        .features()
        .contains(wgpu::Features::MULTI_DRAW_INDIRECT_COUNT)
        || !helio_core::texture_table_uses_binding_arrays(harness.device.features())
    {
        eprintln!("skipping: the tracer needs a GPU draw count and binding arrays");
        return;
    }
    let _traced = traced_shadows(true);
    let state = sea_scene();
    let without = traced_image_bytes(&harness, &state);
    let _reflections = ImpostorSetting::set("traced_shadows_in_reflections", true, false);
    let with = traced_image_bytes(&harness, &state);
    println!("tracer images: {without} bytes, {with} with the reflection's");
    assert!(without > 0, "the main view never traced");
    assert!(with > without, "the capture never traced");
}

/// Every debug view the impostors register paints the baked mesh, in a frame of
/// the engine's own: none is empty, and none shows the shaded surface instead.
#[test]
fn every_impostor_debug_view_paints_the_mesh() {
    let Some((harness, _project, _held)) = setup("impostor-debug-views") else {
        return;
    };
    // What the views show does not depend on how fine the atlas is, and the
    // shipped bake of a mesh this large takes minutes without a GPU.
    let _coarse = [
        ImpostorSetting::set("bake_max_resolution", 128, 448),
        ImpostorSetting::set("bake_supersample", 1, 3),
        ImpostorSetting::set("bake_occlusion_rays", 2, 6),
        ImpostorSetting::set("bake_visibility_rays", 2, 12),
    ];
    let far = camera(6.0);
    let state = scene(lumpy_mesh(true));
    let mut renderer = harness.unjittered(&state, far);
    let shaded = harness.until_resident(&mut renderer, far);
    shaded.dump("view_shaded");
    let mesh: Vec<usize> = (0..(SIZE * SIZE) as usize)
        .filter(|&pixel| shaded.drawn(pixel))
        .collect();
    assert!(mesh.len() > 5000, "the mesh is not drawn");

    let views: Vec<_> = renderer
        .editor_mailbox()
        .viewport_debug_views()
        .iter()
        .filter(|view| view.name.starts_with("Impostor") || view.name == "Mesh Representation")
        .map(|view| (view.name, view.debug_mode))
        .collect();
    // The drawer's twelve and the overlays' six (`helio_pass_impostor::views`).
    assert_eq!(views.len(), 18, "{views:?}");
    let mut unpainted = Vec::new();
    for (name, mode) in views {
        renderer.editor_mailbox().set_viewport_debug_mode(mode);
        let painted = harness.frames(&mut renderer, far, 8);
        painted.dump(&format!("view_{mode}"));
        // A view of a value paints the mesh other than it is shaded, and not black, which is what
        // nothing drawn would leave. This mesh lets no light through: that one view is all zero.
        let black = name == "Impostor Atlas: Transmission";
        let changed = mesh
            .iter()
            .filter(|&&pixel| {
                let rgb = |frame: &Frame| [0, 1, 2].map(|c| i32::from(frame.color[pixel * 4 + c]));
                let (a, b) = (rgb(&shaded), rgb(&painted));
                (0..3).any(|c| (a[c] - b[c]).abs() > 8) && b.iter().any(|&c| c > 8) != black
            })
            .count();
        println!(
            "{name} ({mode}): {changed} of {} mesh pixels painted",
            mesh.len()
        );
        if changed * 2 < mesh.len() {
            unpainted.push(name);
        }
    }
    assert!(
        unpainted.is_empty(),
        "views that show the surface: {unpainted:?}"
    );
}

/// Mean absolute channel difference of two frames (0..255) and the share of
/// pixels with a channel more than 8 apart.
fn frame_difference(a: &Frame, b: &Frame) -> (f64, f64) {
    let (mut sum, mut over) = (0u64, 0usize);
    for (a, b) in a.color.chunks_exact(4).zip(b.color.chunks_exact(4)) {
        let mut most = 0;
        for c in 0..3 {
            let d = a[c].abs_diff(b[c]);
            sum += u64::from(d);
            most = most.max(d);
        }
        over += usize::from(most > 8);
    }
    let pixels = (a.color.len() / 4) as f64;
    (sum as f64 / (3.0 * pixels), over as f64 / pixels)
}

#[test]
fn with_traced_shadows_off_the_frame_is_one_that_never_had_them() {
    let Some((harness, _project, _held)) = setup("impostor-traced-frames") else {
        return;
    };
    if !harness
        .device
        .features()
        .contains(wgpu::Features::MULTI_DRAW_INDIRECT_COUNT)
        || !helio_core::texture_table_uses_binding_arrays(harness.device.features())
    {
        eprintln!("skipping: the tracer needs a GPU draw count and binding arrays");
        return;
    }
    let _off = traced_shadows(false);
    let far = camera(6.0);
    let state = shadowed_scene(true);
    let fresh = || {
        let mut renderer = harness.renderer(&state, far);
        renderer.set_frame_delta_override(Some(1.0 / 60.0));
        renderer.set_camera_jitter_override(Some([0.0, 0.0]));
        harness.until_resident(&mut renderer, far);
        let frame = harness.frames(&mut renderer, far, 6 * SETTLE);
        (renderer, frame)
    };
    let (first_renderer, never) = fresh();
    never.dump("traced_never_on");
    drop(first_renderer);
    let (mut renderer, repeat) = fresh();
    let noise = frame_difference(&never, &repeat);
    println!(
        "never on, two renderers: mean {:.4}, over 8 {:.5}",
        noise.0, noise.1
    );

    let on_setting = traced_shadows(true);
    let on = until_traced(&harness, &mut renderer, far);
    assert!(tracer_ran(&renderer), "the tracer does not run while on");
    on.dump("traced_on");
    drop(on_setting);
    let after = harness.frames(&mut renderer, far, 6 * SETTLE);
    after.dump("traced_off_again");
    assert!(
        !has_tracer_passes(&renderer),
        "the graph still holds the tracer after it was turned off"
    );
    let difference = frame_difference(&never, &after);
    println!(
        "off after on, against never on: mean {:.4}, over 8 {:.5}",
        difference.0, difference.1
    );
    assert!(
        difference.0 <= 1.25 * noise.0 + 0.02 && difference.1 <= 1.25 * noise.1 + 0.0002,
        "off draws something else than a renderer that never traced: {difference:?}, noise {noise:?}"
    );

    // The traced frame against the triangles' shadows: the same shadow on the
    // ground, from another source.
    let triangles_setting = ImpostorSetting::set("cast_shadows", false, true);
    let triangles = harness.frames(&mut renderer, far, 6 * SETTLE);
    triangles.dump("traced_triangle_casters");
    drop(triangles_setting);
    let shadowed = |frame: &Frame| -> Vec<bool> {
        let mut light: Vec<f32> = (0..(SIZE * SIZE) as usize)
            .filter(|&p| frame.drawn(p))
            .map(|p| frame.luminance(p))
            .collect();
        light.sort_by(f32::total_cmp);
        let lit = light[light.len() * 3 / 4];
        (0..(SIZE * SIZE) as usize)
            .map(|p| frame.drawn(p) && frame.luminance(p) < 0.6 * lit)
            .collect()
    };
    let (a, b) = (shadowed(&on), shadowed(&triangles));
    let (both, either) = a
        .iter()
        .zip(&b)
        .fold((0usize, 0usize), |(both, either), (&a, &b)| {
            (both + usize::from(a && b), either + usize::from(a || b))
        });
    let count = b.iter().filter(|&&s| s).count();
    println!(
        "shadowed pixels: traced {}, triangles {count}, both {both}, either {either}; traced against triangles {:?}, mapped impostors against triangles {:?}",
        a.iter().filter(|&&s| s).count(),
        frame_difference(&on, &triangles),
        frame_difference(&never, &triangles),
    );
    assert!(count > 2000, "the sphere casts no shadow on the ground");
    assert!(
        both as f32 > 0.85 * either as f32,
        "the traced shadow lies elsewhere: {both} of {either}"
    );
}

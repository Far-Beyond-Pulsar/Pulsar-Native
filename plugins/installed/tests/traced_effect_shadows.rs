//! Effects in the shadow of the scene's meshes where the frame is ray traced
//! and draws no shadow maps: particles, neural fluids, lens flares and water. Each
//! plugin's feature builds its own node (so it is the node that chooses rays
//! over the maps nobody draws), beside a pass that publishes a sun, a TLAS and
//! its rows as the lights' and the meshes' plugins do. A wall between the sun
//! and the effect takes the sun's light from it, glass tints it, and a sun that
//! casts no shadows keeps it.
//!
//! Software ray queries will do (lavapipe): one effect's pass is small. Without
//! ray queries every test prints `skipped` and returns.

use std::sync::{Arc, Mutex, MutexGuard};

use bytemuck::Zeroable;
use glam::{Mat4, Vec3};
use helio_core::graph::ports::{Access, Buffer, Io, Opt, Port, PortDecl, Ports, Texture, Value};
use helio_core::render_environment::ENVIRONMENT;
use helio_core::{
    BlasGeometry, BlasManager, BlasSegment, BufferHandle, BufferKey, GpuCameraUniforms,
    PassContext, PassIo, PortReads, RenderEnvironment, RenderGraph, RenderPass,
    SceneBufferProjection, SceneInput, TlasInstanceInput, TlasManager,
};
use helio_feature_api::{BuildEnv, Feature, FeatureSet, FrameDesc, NodeBuild, NodeRegistry};
use helio_frame_api::color::SCENE_COLOR;
use helio_frame_api::depth::HIZ_NEAREST;
use helio_frame_api::{color::GLARE, media};
use helio_light_api::{GpuLight, LightType, LIGHT_LIST};
use helio_mesh_api::{RayInstance, MESH_INDICES, MESH_VERTICES, RAY_INSTANCES};
use installed_plugins as _;
use wgpu::util::DeviceExt;

const SIZE: u32 = 96;
const HDR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// The wall is the plane `x = 3`, right of the camera, which looks down -Z.
const WALL_X: f32 = 3.0;
/// Where the effects are.
const CENTRE: Vec3 = Vec3::new(0.0, 0.0, -5.0);

/// One device at a time (Pulsar-Native#1647).
static SERIAL: Mutex<()> = Mutex::new(());

type Gpu = (Arc<wgpu::Device>, Arc<wgpu::Queue>);

/// The device; none without ray queries.
fn gpu() -> Option<Gpu> {
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor().with_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    if !adapter
        .features()
        .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
    {
        eprintln!("skipped: no ray queries on {:?}", adapter.get_info().name);
        return None;
    }
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: wgpu::Features::EXPERIMENTAL_RAY_QUERY
            | adapter.features() & helio_mats::BINDLESS_MATERIAL_FEATURES,
        required_limits: adapter.limits(),
        // wgpu's ray queries are experimental, and what this test is about.
        experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
        ..Default::default()
    }))
    .expect("a device with the adapter's own limits");
    Some((Arc::new(device), Arc::new(queue)))
}

struct Scene {
    gpu: Gpu,
    camera: wgpu::Buffer,
    data: GpuCameraUniforms,
    projection: SceneBufferProjection,
    frame: u64,
}

impl SceneInput for Scene {
    fn world_origin(&self) -> glam::DVec3 {
        glam::DVec3::ZERO
    }
    fn device(&self) -> &Arc<wgpu::Device> {
        &self.gpu.0
    }
    fn queue(&self) -> &Arc<wgpu::Queue> {
        &self.gpu.1
    }
    fn camera(&self) -> &wgpu::Buffer {
        &self.camera
    }
    fn camera_data(&self) -> &GpuCameraUniforms {
        &self.data
    }
    fn camera_generation(&self) -> u64 {
        0
    }
    fn frame_count(&self) -> u64 {
        self.frame
    }
    fn scene_buffers(&self) -> &SceneBufferProjection {
        &self.projection
    }
}

/// The frame before the effect: a black scene colour, no depth, the TLAS rows,
/// the light grid (the sun in it) and the flare's settings.
struct Stage {
    decls: Vec<PortDecl>,
    io: StagePorts,
    rows: wgpu::Buffer,
    grid: wgpu::Buffer,
    flare: wgpu::Buffer,
}

#[derive(Clone, Copy)]
struct StagePorts {
    color: Port<Texture>,
    nearest: Port<Texture>,
    rows: Port<Buffer>,
    zbins: Port<Value<helio_light_api::LightZBinGrid>>,
    zbin_data: Port<Buffer>,
    flare: Port<Buffer>,
}

impl Ports for StagePorts {
    fn declare(io: &mut Io) -> Self {
        Self {
            color: io.draw("color", SCENE_COLOR),
            // Zeros, as made: nothing is near.
            nearest: io.write("nearest", HIZ_NEAREST, Access::StorageWrite),
            rows: io.publish("ray_instances", RAY_INSTANCES),
            zbins: io.publish("light_zbins", helio_light_api::LIGHT_ZBINS),
            zbin_data: io.publish("light_zbin_data", helio_light_api::LIGHT_ZBIN_DATA),
            flare: io.publish("flare_settings", helio_lens_api::FLARE_SETTINGS),
        }
    }
}

impl RenderPass for Stage {
    fn name(&self) -> &'static str {
        "Stage"
    }
    fn ports(&self) -> &[PortDecl] {
        &self.decls
    }
    fn publish(&self, ports: &mut PassIo<'_>) {
        ports.publish(
            self.io.zbins,
            helio_light_api::LightZBinGrid {
                data: self.grid.clone(),
                tile_light_counts: self.grid.clone(),
                num_tiles_x: 0,
                num_tiles_y: 0,
                tile_shift: 4,
            },
        );
        ports.publish_buffer(self.io.zbin_data, &self.grid);
        ports.publish_buffer(self.io.flare, &self.flare);
        ports.publish_buffer(self.io.rows, &self.rows);
    }
    fn execute(&mut self, ctx: &mut PassContext) -> helio_core::Result<()> {
        let view = ctx.view(self.io.color);
        let _ = self.io.nearest;
        let mut cmds = ctx.graphics_cmds();
        let _clear = cmds.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Stage"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        Ok(())
    }
}

/// The image an effect writes.
#[derive(Clone, Copy)]
enum Image {
    Colour,
    Glare,
    /// The medium's layer (its colour).
    Layer,
}

/// Sums the image the effect wrote.
struct Sum {
    decls: Vec<PortDecl>,
    io: SumPorts,
    image: Image,
    pipeline: wgpu::ComputePipeline,
    output: wgpu::Buffer,
}

#[derive(Clone, Copy)]
struct SumPorts {
    colour: Opt<Texture>,
    glare: Opt<Texture>,
    layers: Port<Value<media::MediaLayer>>,
}

impl Ports for SumPorts {
    fn declare(io: &mut Io) -> Self {
        Self {
            colour: io.maybe("colour", SCENE_COLOR),
            glare: io.maybe("glare", GLARE),
            layers: io.list("layers", media::LAYER),
        }
    }
}

const SUM: &str = "
@group(0) @binding(0) var image: texture_2d<f32>;
@group(0) @binding(1) var<storage, read_write> sum: vec4<f32>;
@compute @workgroup_size(1) fn main() {
    let size = textureDimensions(image);
    var total = vec4<f32>(0.0);
    for (var y = 0u; y < size.y; y++) {
        for (var x = 0u; x < size.x; x++) {
            total += textureLoad(image, vec2<u32>(x, y), 0);
        }
    }
    sum = total;
}
";

impl RenderPass for Sum {
    fn name(&self) -> &'static str {
        "Sum"
    }
    fn ports(&self) -> &[PortDecl] {
        &self.decls
    }
    fn execute(&mut self, ctx: &mut PassContext) -> helio_core::Result<()> {
        let image = match self.image {
            Image::Colour => ctx.try_view(self.io.colour),
            Image::Glare => ctx.try_view(self.io.glare),
            Image::Layer => ctx
                .reads()
                .values(self.io.layers)
                .next()
                .map(|layer| layer.colour.clone()),
        };
        let Some(view) = image else {
            // An effect with nothing to show yet publishes nothing.
            ctx.graphics_cmds().clear_buffer(&self.output, 0, None);
            return Ok(());
        };
        let group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.output.as_entire_binding(),
                },
            ],
        });
        let mut cmds = ctx.graphics_cmds();
        let mut pass = cmds.begin_compute_pass(&Default::default());
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(1, 1, 1);
        Ok(())
    }
}

/// An effect: its feature's node, the image it writes, its rows, the sun it
/// is lit by and the frames until a change shows whole.
struct Effect {
    feature: fn(&mut FeatureSet),
    /// The nodes its feature draws it with, in the order of the frame.
    nodes: &'static [&'static str],
    image: Image,
    rows: Vec<(&'static str, Vec<u8>)>,
    toward_sun: Vec3,
    settles: u32,
}

#[derive(Clone, Copy)]
enum Wall {
    None,
    Solid,
    Glass(Vec3),
}

struct Rig {
    scene: Scene,
    graph: RenderGraph,
    casters: Option<(BlasManager, TlasManager)>,
    rows: wgpu::Buffer,
    lights: wgpu::Buffer,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    output: wgpu::Buffer,
    target: wgpu::TextureView,
    depth: wgpu::TextureView,
    settles: u32,
    sun: GpuLight,
    /// Let go after the device.
    _serial: MutexGuard<'static, ()>,
}

impl Rig {
    fn new(effect: Effect) -> Option<Self> {
        let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let gpu = gpu()?;
        let (device, queue) = &gpu;
        let init = |contents: &[u8], usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("traced effect"),
                contents,
                usage,
            })
        };
        let storage = wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_DST
            | wgpu::BufferUsages::COPY_SRC;
        let proj = helio_core::depth::perspective(std::f32::consts::FRAC_PI_2, 1.0, 0.1);
        let data = GpuCameraUniforms::new(
            Mat4::IDENTITY,
            proj,
            Vec3::ZERO,
            0.1,
            100.0,
            0,
            [0.0; 2],
            proj,
        );
        let camera = init(
            bytemuck::cast_slice(&[data; 2]),
            storage | wgpu::BufferUsages::UNIFORM,
        );
        let sun = GpuLight {
            light_type: LightType::Directional as u32,
            direction_outer: (-effect.toward_sun).extend(0.0).to_array(),
            color_intensity: [1.0, 1.0, 1.0, 10.0],
            ..Default::default()
        };
        let lights = init(bytemuck::bytes_of(&sun), storage);
        // A grid of one directional light: row 0.
        let mut grid = [0u32; 176];
        (grid[2], grid[4], grid[7]) = (4, 1, 64);
        let flare = helio_lens_api::GpuLensFlare {
            enabled: 1,
            intensity: 1.0,
            ghost_intensity: 1.0,
            light_sources: 1,
            light_intensity: 1.0,
            field_margin: 0.35,
            ..Default::default()
        };

        // A unit quad in the mesh pool (`PackedVertex`, positions first).
        let stride = helio_mesh_api::PackedVertex::STRIDE as usize;
        let mut words = vec![0u8; stride * 4];
        for (i, (y, z)) in [(-1.0f32, 0.0f32), (1.0, 0.0), (1.0, -1.0), (-1.0, -1.0)]
            .into_iter()
            .enumerate()
        {
            words[i * stride..i * stride + 12].copy_from_slice(bytemuck::cast_slice(&[0.0, y, z]));
        }
        let pool = storage | wgpu::BufferUsages::BLAS_INPUT;
        let vertices = init(&words, pool);
        let indices = init(bytemuck::cast_slice(&[0u32, 1, 2, 0, 2, 3]), pool);
        let mut rows: Vec<_> = effect
            .rows
            .iter()
            .map(|(name, bytes)| (*name, init(bytes, storage)))
            .collect();
        rows.extend([
            (LIGHT_LIST, lights.clone()),
            (MESH_VERTICES.name(), vertices.clone()),
            (MESH_INDICES.name(), indices.clone()),
        ]);
        let handles = rows.into_iter().map(|(name, buffer)| {
            let handle = BufferHandle {
                buffer,
                epoch: 0,
                // Untyped: the contract's stride is not checked.
                row_bytes: 0,
                content_generation: 0,
            };
            (BufferKey::of(name), handle)
        });

        let mut graph = RenderGraph::new_with_external_device(device, queue);
        let ray_rows = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ray instances"),
            size: std::mem::size_of::<RayInstance>() as u64,
            usage: storage,
            mapped_at_creation: false,
        });
        let (decls, io) = StagePorts::declared(Vec::new());
        graph.add_pass(Box::new(Stage {
            decls,
            io,
            rows: ray_rows.clone(),
            grid: init(bytemuck::cast_slice(&grid), storage),
            flare: init(bytemuck::bytes_of(&flare), wgpu::BufferUsages::UNIFORM),
        }));
        let frame = FrameDesc {
            width: SIZE,
            height: SIZE,
            internal_width: SIZE,
            internal_height: SIZE,
            surface_format: wgpu::TextureFormat::Rgba8Unorm,
            xr: false,
        };
        let stats = helio_core::FrameStats::new(device);
        let mut env = BuildEnv::new(device, queue, frame, &camera, &camera, &stats, true);
        let mut features = FeatureSet::new();
        (effect.feature)(&mut features);
        let mut registry = NodeRegistry::new();
        features.register_into(&mut registry);
        for prepare in registry.preparers().to_vec() {
            prepare(&mut env);
        }
        for name in effect.nodes {
            let node = registry.get(name).expect("the effect's node");
            let params = node.effective_params(&Default::default());
            node.run(&mut NodeBuild {
                graph: &mut graph,
                env: &mut env,
                params: &params,
                node_id: "effect",
            })
            .expect("the node builds");
        }
        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16,
            usage: storage,
            mapped_at_creation: false,
        });
        let (decls, io) = SumPorts::declared(Vec::new());
        graph.add_pass(Box::new(Sum {
            decls,
            io,
            image: effect.image,
            pipeline: device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: None,
                layout: None,
                module: &helio_core::shader::module(device, "sum", SUM),
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            }),
            output: output.clone(),
        }));
        graph.lock(SIZE, SIZE);
        let texture = |format, usage| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d {
                        width: SIZE,
                        height: SIZE,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: usage | wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
                .create_view(&Default::default())
        };
        let target = texture(HDR, wgpu::TextureUsages::empty());
        // Zeros, as made: infinitely far (reversed depth).
        let depth = texture(
            wgpu::TextureFormat::Depth32Float,
            wgpu::TextureUsages::TEXTURE_BINDING,
        );
        Some(Self {
            scene: Scene {
                gpu: gpu.clone(),
                projection: SceneBufferProjection::from_handles(handles),
                camera: camera.clone(),
                data,
                frame: 0,
            },
            graph,
            casters: None,
            rows: ray_rows,
            lights,
            vertices,
            indices,
            output,
            target,
            depth,
            settles: effect.settles,
            sun,
            _serial: serial,
        })
    }

    /// The TLAS with `wall` in it, from behind the camera to far past the
    /// effect.
    fn wall(&mut self, wall: Wall) {
        let (device, queue) = self.scene.gpu.clone();
        let transmission = match wall {
            Wall::Glass(tint) => tint.to_array(),
            _ => [0.0; 3],
        };
        queue.write_buffer(
            &self.rows,
            0,
            bytemuck::bytes_of(&RayInstance {
                transmission,
                ..Zeroable::zeroed()
            }),
        );
        let mut blas = BlasManager::new(device.clone());
        let mut tlas = TlasManager::new(device.clone(), 1);
        let mut encoder = device.create_command_encoder(&Default::default());
        blas.build(
            0,
            &mut encoder,
            vec![BlasSegment {
                geometry: BlasGeometry {
                    positions_revision: 0,
                    topology_revision: 0,
                    vertices: &self.vertices,
                    first_vertex: 0,
                    vertex_count: 4,
                    vertex_stride: helio_mesh_api::PackedVertex::STRIDE,
                    indices: Some(&self.indices),
                    first_index: 0,
                    index_count: 6,
                },
                opaque: transmission == [0.0; 3],
            }],
            helio_core::Movability::Static,
        )
        .unwrap();
        #[rustfmt::skip]
        let placed = TlasInstanceInput {
            geometry_id: 0,
            custom_data: 0,
            transform: [
                1.0, 0.0, 0.0, WALL_X,
                0.0, 100.0, 0.0, 0.0,
                0.0, 0.0, 110.0, 10.0,
            ],
        };
        let instances = match wall {
            Wall::None => vec![],
            _ => vec![placed],
        };
        let masks = vec![helio_mesh_api::ray_instance_mask(0, false); instances.len()];
        tlas.build_masked(&mut encoder, &instances, &blas, &masks)
            .unwrap();
        queue.submit([encoder.finish()]);
        self.casters = Some((blas, tlas));
    }

    fn sun(&self, sun: GpuLight) {
        self.scene
            .gpu
            .1
            .write_buffer(&self.lights, 0, bytemuck::bytes_of(&sun));
    }

    /// Draws `frames` frames; the light in the last one's image.
    fn draw(&mut self, frames: u32) -> Vec3 {
        let (device, queue) = self.scene.gpu.clone();
        for _ in 0..frames {
            self.scene.frame += 1;
            let dt = 1.0 / 60.0;
            self.graph.set_frame_clock(self.scene.frame as f32 * dt, dt);
            if let Some(environment) = self.graph.host(ENVIRONMENT) {
                self.graph.set_value(
                    environment,
                    RenderEnvironment {
                        clear_color: [0.0; 4],
                        ambient_color: [0.0; 3],
                        ambient_intensity: 0.0,
                        tlas: self.casters.as_ref().and_then(|(_, tlas)| tlas.shared()),
                    },
                );
            }
            self.graph
                .execute(&self.scene, &self.target, &self.depth)
                .unwrap();
            // Rows are read back and pipelines made off the frame.
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            while helio_core::compile::in_flight() > 0 {
                std::thread::yield_now();
            }
        }
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&self.output, 0, &read, 0, 16);
        queue.submit([encoder.finish()]);
        read.slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = read.slice(..).get_mapped_range().unwrap().to_vec();
        Vec3::from_slice(bytemuck::cast_slice(&bytes))
    }

    /// The image's light once it has settled on what is there now.
    fn settled(&mut self) -> Vec3 {
        self.draw(self.settles)
    }
}

/// A wall takes the sun from the effect, all but `kept` of its light at most;
/// glass tints the rest (`tints`; an effect that only dims takes the tint's
/// mean), and a sun without shadows is everywhere.
fn is_shadowed_by_meshes(effect: Effect, tints: bool, kept: f32) {
    let Some(mut rig) = Rig::new(effect) else {
        return;
    };
    rig.wall(Wall::None);
    // What an effect loads in the background arrives.
    let started = std::time::Instant::now();
    while rig.draw(1) == Vec3::ZERO {
        assert!(started.elapsed().as_secs() < 60, "the effect never showed");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let open = rig.settled();
    eprintln!("in the open: {open}");
    assert!(open.min_element() > 0.0, "{open}");

    rig.wall(Wall::Solid);
    let behind = rig.settled();
    eprintln!("behind the wall: {behind}");
    assert!(
        (behind / open).max_element() < kept,
        "behind the wall {behind}, in the open {open}"
    );

    let tint = Vec3::new(0.75, 0.5, 0.25);
    rig.wall(Wall::Glass(tint));
    let glass = (rig.settled() - behind) / (open - behind);
    eprintln!("behind glass: {glass} of it");
    let expected = if tints { tint } else { Vec3::splat(0.5) };
    assert!((glass - expected).abs().max_element() < 0.03, "{glass}");

    rig.wall(Wall::Solid);
    let mut unshadowed = rig.sun;
    unshadowed.set_ray_traced_shadows(false);
    rig.sun(unshadowed);
    let share = rig.settled() / open;
    eprintln!("a sun without shadows: {share} of it");
    assert!((share - 1.0).abs().max_element() < 0.03, "{share}");
}

fn with(feature: impl Feature, set: &mut FeatureSet) {
    set.add(Arc::new(feature));
}

fn bytes_of<T: bytemuck::Pod>(rows: &[T]) -> Vec<u8> {
    bytemuck::cast_slice(rows).to_vec()
}

#[test]
fn particles() {
    use helio_pass_corona::{
        instance_flags, ParticleEmitterRow, ParticleInstanceRow, MAX_PARTICLE_INSTANCES,
        NO_TEXTURE, PARTICLE_EFFECT_EMITTERS,
    };
    // Lit particles that stay where they start.
    let mut emitter = ParticleEmitterRow::zeroed();
    emitter.max_particles = 64;
    emitter.rate = 1e6;
    emitter.lifetime = 1e6;
    emitter.size = 1.0;
    emitter.brightness = 1.0;
    emitter.lighting = 1.0;
    emitter.set_size_curve([]);
    emitter.set_colors([]);
    let axis = |i: usize| {
        let mut axis = [0.0; 4];
        axis[i] = 1.0;
        axis[3] = CENTRE[i];
        axis
    };
    let mut placed = vec![ParticleInstanceRow::zeroed(); MAX_PARTICLE_INSTANCES as usize];
    placed[0] = ParticleInstanceRow {
        flags: instance_flags::LIVE | instance_flags::SPAWNING,
        size_scale: 1.0,
        tint: [1.0; 4],
        textures: [NO_TEXTURE; PARTICLE_EFFECT_EMITTERS],
        axes: [axis(0), axis(1), axis(2)],
        generation: 1,
        ..Zeroable::zeroed()
    };
    let collider = helio_frame_api::collision::PlacedCollider::zeroed();
    is_shadowed_by_meshes(
        Effect {
            feature: |set| with(helio_pass_corona::CoronaFeature, set),
            nodes: &["helio.pass.corona"],
            image: Image::Colour,
            rows: vec![
                (helio_pass_corona::CORONA_EMITTERS.name(), bytes_of(&placed)),
                (
                    helio_pass_corona::PARTICLE_COLLIDERS.name(),
                    bytes_of(&[collider]),
                ),
                (
                    helio_pass_corona::PARTICLE_EMITTERS_BUFFER.name(),
                    bytes_of(&[emitter]),
                ),
                (
                    helio_pass_corona::PARTICLE_EMITTERS_HANDLES.name(),
                    bytes_of(&[[0u32, 1]]),
                ),
            ],
            toward_sun: Vec3::X,
            settles: 4,
        },
        true,
        0.01,
    );
}

/// A unit box at [`CENTRE`], as the volumes' rows have it.
fn unit_box() -> [[f32; 4]; 3] {
    std::array::from_fn(|i| {
        let mut row = [0.0; 4];
        row[i] = 1.0;
        row[3] = -CENTRE[i];
        row
    })
}

#[test]
fn neural_fluids() {
    use helio_pass_neural_fluids::shapes::{self, ShapeSource};
    let shape_key = shapes::register(ShapeSource::Preset {
        kind: helio_pass_neural_fluids::presets::VolumeKind::Smoke,
        seed: 1,
    });
    let volume = helio_pass_neural_fluids::NeuralFluidsVolumeRow {
        inv: unit_box(),
        shape_key,
        density: 2.0,
        ..Default::default()
    };
    is_shadowed_by_meshes(
        Effect {
            feature: |set| with(helio_pass_neural_fluids::NeuralFluidsFeature, set),
            nodes: &[
                "helio.pass.neural_fluids_density",
                "helio.pass.neural_fluids",
            ],
            image: Image::Layer,
            rows: vec![(
                helio_pass_neural_fluids::NEURAL_FLUIDS_VOLUMES,
                bytes_of(&[volume]),
            )],
            toward_sun: Vec3::X,
            settles: 120,
        },
        true,
        0.01,
    );
}

/// A sun just past the frame's right edge flares through the lens; behind the
/// wall it does not reach it.
#[test]
fn lens_flares() {
    is_shadowed_by_meshes(
        Effect {
            feature: |set| with(helio_pass_flare::LensFlareFeature, set),
            nodes: &["helio.pass.lens_flare"],
            image: Image::Glare,
            // Any lens that is on: what the pass asks of the rows.
            rows: vec![("camera_lenses", bytes_of(&[1u32; 64]))],
            toward_sun: Vec3::new(1.15, 0.0, -1.0).normalize(),
            settles: 2,
        },
        false,
        0.01,
    );
}

/// A pool under the sun. Its sky and its reflections are not the sun's.
#[test]
fn water() {
    // Lavapipe (Mesa 25.2) crashes in the water's underwater shaders.
    let software = |adapter: wgpu::Adapter| adapter.get_info().device_type == wgpu::DeviceType::Cpu;
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor().with_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default()));
    if adapter.is_ok_and(software) {
        eprintln!("skipped: a software device");
        return;
    }
    let toward_sun = Vec3::new(1.0, 1.0, 0.0).normalize();
    let mut pool = helio_pass_water_sim::GpuWaterVolume::default_ocean();
    pool.bounds_min = [-2.0, -4.0, -7.0, 0.0];
    pool.bounds_max = [2.0, -1.0, -3.0, -2.0];
    pool.wave_params[0] = 0.0;
    pool.water_color = [0.2, 0.2, 0.4, 0.05];
    pool.sun_direction = toward_sun.extend(1.0).to_array();
    pool.world_phase[2] = 1.0;
    is_shadowed_by_meshes(
        Effect {
            feature: |set| with(helio_pass_water_sim::WaterFeature, set),
            nodes: &["helio.pass.water_sim"],
            image: Image::Colour,
            rows: vec![("water_volumes", bytes_of(&[pool]))],
            toward_sun,
            settles: 4,
        },
        true,
        0.5,
    );
}

//! GPU parity proof for `//!use frame_light_evaluate`:
//! confirms that a compute kernel calling `light_evaluate_draw`,
//! `light_evaluate_at`, and `light_evaluate_density` (plus `light_tree_choose`
//! and `light_tree_probability`) produces the exact same `LightSample` rows and
//! densities as the batch path (`light_samples::sample`: `LightSamplePass` +
//! `EmitterResolvePass`) across all 7 light types (point, spot, directional
//! with disc, rect, disk, sphere, tube) and an emitting mesh.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use glam::{Mat4, Vec3};
use helio::{
    required_experimental_features, required_wgpu_features, required_wgpu_limits, Camera,
    RendererBuilder, RendererConfig,
};
use helio_core::{
    gpu_cache::GpuCache, graph::ResourceBuilder, PassContext, PrepareContext, RenderPass,
    Result as HelioResult,
};
use helio_feature_api::{Feature, FeatureRegistrar, NodeBuild, NodeDescriptor};
use helio_frame_api::rays::light_samples::{
    self, LightBatch, LightBatchBuffers, LightEvaluation, LightQuery, LightSample,
    ShaderResourceCounts, QUERY_ANY_SIDE,
};
use helio_frame_api::rays::stream::{self, pack_unit, StreamHeader};
use helio_frame_api::{sampling::hash, FrameNode, Slot};
use helio_light_api::{GpuLight, LightRow, LightShape, LightType};
use helio_light_host::LightComponent;
use helio_mats::host_rows::MaterialComponent;
use helio_mesh_host::ray_tracing::SceneDbRayTracing;
use helio_mesh_host::{MeshComponent, StaticObjectComponent};
use installed_plugins as _;
use pulsar_scenedb::SceneDb;

const SIZE: u32 = 32;
const QUERIES: u32 = 512;
const GUARD: Duration = Duration::from_secs(300);

#[derive(Clone)]
struct Staging {
    batch_draw: wgpu::Buffer,
    inline_draw: wgpu::Buffer,
    batch_at: wgpu::Buffer,
    inline_at: wgpu::Buffer,
    inline_density: wgpu::Buffer,
}

impl Staging {
    fn new(device: &wgpu::Device) -> Self {
        let sample_bytes = u64::from(QUERIES) * LightSample::BYTES;
        let density_bytes = u64::from(QUERIES) * 4;
        let buf = |label, size| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        Self {
            batch_draw: buf("parity_rb_batch_draw", sample_bytes),
            inline_draw: buf("parity_rb_inline_draw", sample_bytes),
            batch_at: buf("parity_rb_batch_at", sample_bytes),
            inline_at: buf("parity_rb_inline_at", sample_bytes),
            inline_density: buf("parity_rb_inline_density", density_bytes),
        }
    }
}

struct ParityFeature(Arc<Mutex<Option<Staging>>>);

impl Feature for ParityFeature {
    fn id(&self) -> &'static str {
        "test.light_evaluate_parity"
    }

    fn register(&self, registrar: &mut FeatureRegistrar<'_>) {
        let out = self.0.clone();
        registrar.node(
            NodeDescriptor::new(
                "test.light_evaluate_parity.node",
                "Light Evaluate Parity",
                "Tests",
                "Tests inline frame_light_evaluate parity against batch light_samples::sample",
                move |build| add_passes(build, out.clone()),
            )
            .with_generated_pins()
            .in_slot(Slot::LightingInputs, 90),
        );
    }
}

fn add_passes(
    build: &mut NodeBuild<'_, '_>,
    slot: Arc<Mutex<Option<Staging>>>,
) -> Result<(), String> {
    let Some(evaluation) = light_samples::evaluation(build.env, 1) else {
        return Ok(());
    };
    let staging = Staging::new(build.env.device);
    *slot.lock().unwrap() = Some(staging.clone());
    light_samples::tree(build)?;

    let batch_draw = LightBatch::new("parity_draw", QUERIES);
    let batch_at = LightBatch::new("parity_at", QUERIES);
    let draw_bufs = Arc::new(LightBatchBuffers::new(build.env.device, &batch_draw));
    let at_bufs = Arc::new(LightBatchBuffers::new(build.env.device, &batch_at));

    build.graph.add_pass(Box::new(SeedQueriesPass {
        batch_draw,
        draw_bufs: draw_bufs.clone(),
        batch_at,
        at_bufs: at_bufs.clone(),
        frame: 0,
    }));
    light_samples::sample(build, &batch_draw)?;
    build.graph.add_pass(Box::new(InlineEvalPass::new(
        build.env.device,
        evaluation,
        batch_draw,
        batch_at,
        at_bufs.clone(),
    )?));
    light_samples::sample(build, &batch_at)?;
    build.graph.add_pass(Box::new(ReadbackPass {
        batch_draw,
        draw_bufs,
        batch_at,
        at_bufs,
        staging,
    }));
    Ok(())
}

struct SeedQueriesPass {
    batch_draw: LightBatch,
    draw_bufs: Arc<LightBatchBuffers>,
    batch_at: LightBatch,
    at_bufs: Arc<LightBatchBuffers>,
    frame: u32,
}

impl RenderPass for SeedQueriesPass {
    fn name(&self) -> &'static str {
        "ParitySeed"
    }

    fn writes(&self) -> &'static [&'static str] {
        helio_frame_api::static_names(&[
            self.batch_draw.header,
            self.batch_draw.queries,
            self.batch_draw.samples,
            self.batch_at.header,
            self.batch_at.samples,
        ])
    }

    fn prepare(&mut self, ctx: &PrepareContext) -> HelioResult<()> {
        let seed_base = self.frame.wrapping_mul(QUERIES * 4);
        self.frame = self.frame.wrapping_add(1);
        let mut rows = Vec::with_capacity(QUERIES as usize);
        for i in 0..QUERIES {
            let angle = (i as f32) * 0.17;
            let p = Vec3::new(angle.cos() * 1.2, 0.3, angle.sin() * 1.2);
            let n = pack_unit(Vec3::Y.into());
            let r1 = hash(seed_base + i * 3 + 1);
            let r2 = hash(seed_base + i * 3 + 2);
            let u = (r1 >> 16) | ((r2 >> 16) << 16);
            rows.push(LightQuery {
                position: p.to_array(),
                width: 0.01,
                normal: n,
                random: u,
                pick: hash(seed_base + i * 3 + 3),
                space: QUERY_ANY_SIDE,
            });
        }
        ctx.write_buffer(
            &self.draw_bufs.header,
            0,
            bytemuck::bytes_of(&StreamHeader::of(QUERIES)),
        );
        ctx.write_buffer(&self.draw_bufs.queries, 0, bytemuck::cast_slice(&rows));
        ctx.write_buffer(
            &self.at_bufs.header,
            0,
            bytemuck::bytes_of(&StreamHeader::of(QUERIES)),
        );
        Ok(())
    }

    fn execute(&mut self, ctx: &mut PassContext) -> HelioResult<()> {
        let mut cmds = ctx.graphics_cmds();
        self.draw_bufs.clear(&mut cmds);
        self.at_bufs.clear(&mut cmds);
        Ok(())
    }

    fn publish<'a>(&self, frame: &mut helio_core::ResourceRegistry<'a>) {
        self.draw_bufs.publish(&self.batch_draw, frame, self.name());
        self.at_bufs.publish(&self.batch_at, frame, self.name());
    }
}

const INLINE_WGSL: &str = r#"
//!use frame_ray_stream
//!use frame_light_samples
//!use frame_light_evaluate

@group(0) @binding(0) var<storage, read> draw_queries: array<LightQuery>;
@group(0) @binding(1) var<storage, read> draw_samples: array<LightSample>;
@group(0) @binding(2) var<storage, read_write> inline_draw: array<LightSample>;
@group(0) @binding(3) var<storage, read_write> at_queries: array<LightQuery>;
@group(0) @binding(4) var<storage, read_write> inline_at: array<LightSample>;
@group(0) @binding(5) var<storage, read_write> inline_density: array<f32>;

@compute @workgroup_size(64)
fn parity(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x;
    if i >= arrayLength(&draw_queries) { return; }
    let q = draw_queries[i];
    let ch = light_tree_choose(q);
    if ch.light != 0u && ch.probability > 0.0 {
        let d = light_evaluate_draw(q, ch.light);
        inline_draw[i] = light_sample_of(ch.light, ch.probability, d.radiance, d.dir, d.distance, d.density, d.point);
    } else {
        inline_draw[i] = LightSample(vec3<f32>(0.0), 0.0, 0u, 0.0, 0u, 0u);
    }

    let s = draw_samples[i];
    if !light_sample_found(s) {
        at_queries[i] = light_query_at(vec3<f32>(0.0), 0.0, vec3<f32>(0.0, 1.0, 0.0), true, 0u, 0u, 0u);
        inline_at[i] = LightSample(vec3<f32>(0.0), 0.0, 0u, 0.0, 0u, 0u);
        inline_density[i] = 0.0;
        return;
    }
    let shifted = q.position + vec3<f32>(0.15, 0.05, -0.1);
    let qa = light_query_at(shifted, q.width, vec3<f32>(0.0, 1.0, 0.0), true, light_sample_light(s), light_sample_point(s), q.space);
    at_queries[i] = qa;

    let d_at = light_evaluate_at(qa, light_sample_light(s), light_sample_point(s));
    let record = light_tree_record(light_id_sampler(s.light), light_id_local(s.light));
    let chosen = light_tree_probability(qa, record);
    if any(d_at.radiance > vec3<f32>(0.0)) {
        inline_at[i] = light_sample_at(qa, chosen, d_at.radiance, d_at.dir, d_at.distance, d_at.density);
    } else {
        inline_at[i] = LightSample(vec3<f32>(0.0), 0.0, 0u, 0.0, 0u, 0u);
    }
    inline_density[i] = chosen * light_evaluate_density(qa, light_sample_light(s), light_sample_point(s));
}
"#;

const INLINE_OUT: &str = "parity_inline_draw";
const INLINE_AT_OUT: &str = "parity_inline_at";
const INLINE_DENSITY_OUT: &str = "parity_inline_density";

struct InlineEvalPass {
    evaluation: LightEvaluation,
    layout: wgpu::BindGroupLayout,
    pipeline: helio_core::shader::DeferredCompute,
    batch_draw: LightBatch,
    at_bufs: Arc<LightBatchBuffers>,
    inline_draw: wgpu::Buffer,
    inline_at: wgpu::Buffer,
    inline_density: wgpu::Buffer,
    cache: GpuCache,
    reads: &'static [&'static str],
    writes: &'static [&'static str],
}

impl InlineEvalPass {
    fn new(
        device: &wgpu::Device,
        evaluation: LightEvaluation,
        batch_draw: LightBatch,
        batch_at: LightBatch,
        at_bufs: Arc<LightBatchBuffers>,
    ) -> Result<Self, String> {
        evaluation.check_limits(
            device,
            ShaderResourceCounts {
                bind_groups: 2,
                storage_buffers: 6,
                ..Default::default()
            },
        )?;
        let storage = |binding, read_only| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Parity inline eval"),
            entries: &[
                storage(0, true),
                storage(1, true),
                storage(2, false),
                storage(3, false),
                storage(4, false),
                storage(5, false),
            ],
        });
        let resolved = evaluation.resolve(INLINE_WGSL, &[stream::SNIPPET, light_samples::SNIPPET]);
        let module = helio_core::shader::module(device, "Parity inline eval", resolved.as_str());
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Parity inline eval"),
            bind_group_layouts: &[Some(&layout), Some(evaluation.layout())],
            immediate_size: 0,
        });
        let pipeline = helio_core::shader::create_compute_pipeline_deferred(
            device,
            wgpu::ComputePipelineDescriptor {
                label: Some("Parity inline eval"),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some("parity"),
                compilation_options: Default::default(),
                cache: None,
            },
        );
        let buf = |label, size| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            })
        };
        let mut reads = vec![batch_draw.queries, batch_draw.samples, batch_at.queries];
        for &r in evaluation.reads() {
            if !reads.contains(&r) {
                reads.push(r);
            }
        }
        Ok(Self {
            inline_draw: buf(
                "Parity inline draw",
                u64::from(QUERIES) * LightSample::BYTES,
            ),
            inline_at: buf("Parity inline at", u64::from(QUERIES) * LightSample::BYTES),
            inline_density: buf("Parity inline density", u64::from(QUERIES) * 4),
            evaluation,
            layout,
            pipeline,
            batch_draw,
            at_bufs,
            cache: GpuCache::new(),
            reads: helio_frame_api::static_names(&reads),
            writes: helio_frame_api::static_names(&[
                batch_at.queries,
                INLINE_OUT,
                INLINE_AT_OUT,
                INLINE_DENSITY_OUT,
            ]),
        })
    }
}

impl RenderPass for InlineEvalPass {
    fn name(&self) -> &'static str {
        "ParityInlineEval"
    }

    fn reads(&self) -> &'static [&'static str] {
        self.reads
    }

    fn writes(&self) -> &'static [&'static str] {
        self.writes
    }

    fn scene_buffers(&self) -> &'static [&'static str] {
        self.evaluation.scene_buffers()
    }

    fn declare_resources(&self, builder: &mut ResourceBuilder) {
        for &name in self.evaluation.optional_reads() {
            builder.read_optional(name);
        }
    }

    fn prepare(&mut self, ctx: &PrepareContext) -> HelioResult<()> {
        self.evaluation.prepare(ctx);
        Ok(())
    }

    fn execute(&mut self, ctx: &mut PassContext) -> HelioResult<()> {
        self.cache.end_frame();
        let (Some(draw_q), Some(draw_s)) = (
            ctx.registry.buffer_binding(self.batch_draw.queries),
            ctx.registry.buffer_binding(self.batch_draw.samples),
        ) else {
            return Ok(());
        };
        let group0 = self.cache.bind_group(
            ctx.device,
            &wgpu::BindGroupDescriptor {
                label: Some("Parity inline eval"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: draw_q.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: draw_s.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: self.inline_draw.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: self.at_bufs.queries.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: self.inline_at.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: self.inline_density.as_entire_binding(),
                    },
                ],
            },
        );
        let group1 = self.evaluation.bind_group(ctx);
        let mut cmds = ctx.graphics_cmds();
        let mut pass = cmds.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Parity inline eval"),
            timestamp_writes: None,
        });
        pass.set_bind_group(0, Some(&group0), &[]);
        pass.set_bind_group(1, Some(&group1), &[]);
        pass.set_pipeline(&self.pipeline);
        pass.dispatch_workgroups(QUERIES.div_ceil(64), 1, 1);
        Ok(())
    }

    fn publish<'a>(&self, frame: &mut helio_core::ResourceRegistry<'a>) {
        frame.write_buffer_binding(INLINE_OUT, &self.inline_draw, self.name());
        frame.write_buffer_binding(INLINE_AT_OUT, &self.inline_at, self.name());
        frame.write_buffer_binding(INLINE_DENSITY_OUT, &self.inline_density, self.name());
    }
}

struct ReadbackPass {
    batch_draw: LightBatch,
    draw_bufs: Arc<LightBatchBuffers>,
    batch_at: LightBatch,
    at_bufs: Arc<LightBatchBuffers>,
    staging: Staging,
}

impl RenderPass for ReadbackPass {
    fn name(&self) -> &'static str {
        "ParityReadback"
    }

    fn reads(&self) -> &'static [&'static str] {
        helio_frame_api::static_names(&[
            self.batch_draw.samples,
            self.batch_at.samples,
            INLINE_OUT,
            INLINE_AT_OUT,
            INLINE_DENSITY_OUT,
        ])
    }

    fn execute(&mut self, ctx: &mut PassContext) -> HelioResult<()> {
        let Some(inline_draw) = ctx.registry.buffer_binding(INLINE_OUT) else {
            return Ok(());
        };
        let Some(inline_at) = ctx.registry.buffer_binding(INLINE_AT_OUT) else {
            return Ok(());
        };
        let Some(inline_density) = ctx.registry.buffer_binding(INLINE_DENSITY_OUT) else {
            return Ok(());
        };
        let sample_bytes = u64::from(QUERIES) * LightSample::BYTES;
        let density_bytes = u64::from(QUERIES) * 4;
        let mut cmds = ctx.graphics_cmds();
        cmds.copy_buffer_to_buffer(
            &self.draw_bufs.samples,
            0,
            &self.staging.batch_draw,
            0,
            sample_bytes,
        );
        cmds.copy_buffer_to_buffer(inline_draw, 0, &self.staging.inline_draw, 0, sample_bytes);
        cmds.copy_buffer_to_buffer(
            &self.at_bufs.samples,
            0,
            &self.staging.batch_at,
            0,
            sample_bytes,
        );
        cmds.copy_buffer_to_buffer(inline_at, 0, &self.staging.inline_at, 0, sample_bytes);
        cmds.copy_buffer_to_buffer(
            inline_density,
            0,
            &self.staging.inline_density,
            0,
            density_bytes,
        );
        Ok(())
    }
}

fn read_buf<T: bytemuck::Pod>(device: &wgpu::Device, buf: &wgpu::Buffer) -> Vec<T> {
    let slice = buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv().unwrap().unwrap();
    let data = slice.get_mapped_range().unwrap();
    let out = bytemuck::cast_slice(&data).to_vec();
    drop(data);
    buf.unmap();
    out
}

fn spawn_box(world: &mut pulsar_scenedb::World, centre: Vec3, half: Vec3, glow: f32) {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for axis in 0..3 {
        for sign in [-1.0f32, 1.0] {
            let mut n = [0.0f32; 3];
            n[axis] = sign;
            let u = [(axis + 1) % 3, (axis + 2) % 3];
            let base = vertices.len() as u32;
            for (a, b) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let mut p = [0.0f32; 3];
                p[axis] = sign * half[axis];
                p[u[0]] = a * half[u[0]];
                p[u[1]] = b * half[u[1]];
                let mut t = [0.0f32; 3];
                t[u[0]] = 1.0;
                vertices.push(helio_mesh_api::PackedVertex::from_components(
                    p,
                    n,
                    [(a + 1.0) * 0.5, (b + 1.0) * 0.5],
                    t,
                    1.0,
                ));
            }
            if sign > 0.0 {
                indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
            } else {
                indices.extend([base, base + 2, base + 1, base, base + 3, base + 2]);
            }
        }
    }
    let mesh = world.spawn();
    world.insert(mesh, MeshComponent { vertices, indices });
    let row = MaterialComponent::from(helio_mats::MaterialRow::new(
        [0.5, 0.5, 0.5, 1.0],
        0.5,
        0.0,
        [1.0, 0.8, 0.6],
        glow,
    ));
    let material = world.spawn();
    world.insert(material, row);
    let store = world.gpu_mirror().cloned().unwrap();
    let v = MeshComponent::vertices_gpu_handle(store.store(), mesh.index()).unwrap();
    let idx = MeshComponent::indices_gpu_handle(store.store(), mesh.index()).unwrap();
    let obj = StaticObjectComponent::from(helio_mesh_api::StaticObjectRow::new(
        mesh.index(),
        mesh.generation().wrapping_add(1),
        material.index(),
        material.generation().wrapping_add(1),
        Mat4::from_translation(centre),
        [centre.x, centre.y, centre.z, half.length()],
        idx.count,
        idx.offset,
        v.offset as i32,
        row.material_class,
        0,
        0,
    ));
    let entity = world.spawn();
    world.insert(entity, obj);
}

fn spawn_light(world: &mut pulsar_scenedb::World, row: GpuLight) {
    let e = world.spawn();
    world.insert(e, LightComponent::from(LightRow::from(row)));
}

#[test]
fn inline_evaluation_matches_batch_for_every_shape_and_emitter() {
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    })) else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: light_evaluate_parity");
        return;
    };
    let features = required_wgpu_features(helio::usable_adapter_features(&adapter));
    if !features.contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY) {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_RAY_QUERY: light_evaluate_parity");
        return;
    }
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        required_limits: required_wgpu_limits(adapter.limits()),
        experimental_features: required_experimental_features(features),
        ..Default::default()
    }))
    .expect("device");
    let (device, queue) = (Arc::new(device), Arc::new(queue));

    let mut scene = SceneDb::new();
    let ctx = pulsar_scenedb::gpu::EngineGpuContext::new(device.clone(), queue.clone());
    let store = pulsar_scenedb::gpu::SceneGpuStore::new(
        &ctx,
        pulsar_scenedb::gpu::SceneGpuConfig {
            classes: Vec::new(),
            tombstone_headroom: 0,
            max_cells_metadata: 0,
        },
    );
    MeshComponent::register_gpu_columns_growable(&store, 64, &device);
    MaterialComponent::register_gpu_columns_growable(&store, 64, &device);
    StaticObjectComponent::register_gpu_columns_growable(&store, 64, &device);
    LightComponent::register_gpu_columns_growable(&store, helio_light_api::MAX_LIGHTS, &device);
    scene
        .world
        .attach_gpu_mirror(pulsar_scenedb::gpu::GpuMirrorHandle::new(
            Arc::new(store),
            queue.clone(),
        ));

    // All 7 light types + an emitting mesh box with comparable power at ~3 m.
    spawn_light(
        &mut scene.world,
        GpuLight {
            position_range: [2.0, 2.5, 0.0, 100.0],
            color_intensity: [1.0, 0.8, 0.6, 80.0],
            light_type: LightType::Point as u32,
            ..Default::default()
        },
    );
    spawn_light(
        &mut scene.world,
        GpuLight {
            position_range: [-2.0, 2.5, 0.0, 100.0],
            direction_outer: [0.5, -0.866, 0.0, 0.1],
            inner_angle: 0.5,
            color_intensity: [0.6, 1.0, 0.7, 80.0],
            light_type: LightType::Spot as u32,
            ..Default::default()
        },
    );
    spawn_light(
        &mut scene.world,
        GpuLight {
            direction_outer: [0.0, -1.0, 0.0, 0.0],
            color_intensity: [1.0, 0.95, 0.9, 25.0],
            light_type: LightType::Directional as u32,
            shape: [0.0, 0.01, 0.0, 0.0],
            ..Default::default()
        },
    );
    spawn_light(
        &mut scene.world,
        GpuLight {
            position_range: [0.0, 3.0, 2.0, 100.0],
            direction_outer: [0.0, -1.0, 0.0, 0.0],
            color_intensity: [0.7, 0.8, 1.0, 80.0],
            light_type: LightType::Area as u32,
            shape: [LightShape::Rect as u32 as f32, 0.0, 1.0, 0.6],
            tangent: [1.0, 0.0, 0.0, 1.0],
            ..Default::default()
        },
    );
    spawn_light(
        &mut scene.world,
        GpuLight {
            position_range: [0.0, 3.0, -2.0, 100.0],
            direction_outer: [0.0, -1.0, 0.0, 0.0],
            color_intensity: [1.0, 0.6, 0.9, 80.0],
            light_type: LightType::Area as u32,
            shape: [LightShape::Disk as u32 as f32, 0.5, 0.0, 0.0],
            tangent: [1.0, 0.0, 0.0, 1.0],
            ..Default::default()
        },
    );
    spawn_light(
        &mut scene.world,
        GpuLight {
            position_range: [1.5, 2.5, 1.5, 100.0],
            color_intensity: [0.9, 1.0, 0.5, 80.0],
            light_type: LightType::Area as u32,
            shape: [LightShape::Sphere as u32 as f32, 0.35, 0.0, 0.0],
            tangent: [1.0, 0.0, 0.0, 0.0],
            ..Default::default()
        },
    );
    spawn_light(
        &mut scene.world,
        GpuLight {
            position_range: [-1.5, 2.5, -1.5, 100.0],
            direction_outer: [0.0, -1.0, 0.0, 0.0],
            color_intensity: [0.5, 0.9, 1.0, 80.0],
            light_type: LightType::Area as u32,
            shape: [LightShape::Tube as u32 as f32, 0.15, 0.9, 0.0],
            tangent: [1.0, 0.0, 0.0, 0.0],
            ..Default::default()
        },
    );
    spawn_box(
        &mut scene.world,
        Vec3::new(1.5, 2.5, -1.5),
        Vec3::splat(0.35),
        25.0,
    );

    let staging_slot = Arc::new(Mutex::new(None));
    let config = RendererConfig::new(SIZE, SIZE, wgpu::TextureFormat::Rgba8Unorm).with_feature(
        helio_light_api::DirectSettings {
            enabled: false,
            ..Default::default()
        },
    );
    let mut renderer =
        RendererBuilder::new(config.clone(), scene.world.gpu_mirror().cloned().unwrap())
            .with_graph(helio_mesh_host::presets::with(
                helio_presets::Preset::Deferred,
                &helio_feature_api::FeatureSet::new().with(ParityFeature(staging_slot.clone())),
            ))
            .with_external_device()
            .build(
                device.clone(),
                queue.clone(),
                SIZE,
                SIZE,
                config.surface_format,
            );
    let staging = staging_slot
        .lock()
        .unwrap()
        .clone()
        .expect("ParityFeature built");

    let target = device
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
            format: config.surface_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&Default::default());
    let camera = Camera::perspective_look_at(
        Vec3::new(0.0, 4.0, 5.0),
        Vec3::ZERO,
        Vec3::Y,
        std::f32::consts::FRAC_PI_3,
        1.0,
        0.1,
        100.0,
    );
    let mut rays = SceneDbRayTracing::partial(device.clone(), queue.clone());

    let start = Instant::now();
    let mut seen_lights = HashSet::new();
    let mut last_counts = (0usize, 0usize, 0usize, 0usize);
    let (batch_draw, inline_draw, batch_at, inline_at, inline_density) = loop {
        assert!(
            start.elapsed() < GUARD,
            "parity test timed out waiting for GPU pipelines (last_counts={last_counts:?}, seen_lights={seen_lights:?})"
        );
        scene.world.flush_gpu_mirror(&queue);
        rays.prepare(&scene.world).unwrap();
        rays.publish(&mut renderer);
        renderer.render(&camera, &target).unwrap();

        let bd: Vec<LightSample> = read_buf(&device, &staging.batch_draw);
        let id: Vec<LightSample> = read_buf(&device, &staging.inline_draw);
        let ba: Vec<LightSample> = read_buf(&device, &staging.batch_at);
        let ia: Vec<LightSample> = read_buf(&device, &staging.inline_at);
        let dens: Vec<f32> = read_buf(&device, &staging.inline_density);
        last_counts = (
            bd.iter().filter(|s| s.found()).count(),
            id.iter().filter(|s| s.found()).count(),
            ba.iter().filter(|s| s.found()).count(),
            ia.iter().filter(|s| s.found()).count(),
        );
        if last_counts.0 > 0 && last_counts.1 > 0 && last_counts.2 > 0 && last_counts.3 > 0 {
            for s in &bd {
                if s.found() {
                    seen_lights.insert(s.light);
                }
            }
            if seen_lights.len() >= 8 {
                break (bd, id, ba, ia, dens);
            }
        }
    };

    assert!(
        seen_lights.len() >= 8,
        "expected all 7 light shapes + emitter to be drawn, saw {:?}",
        seen_lights
    );
    let luminance = |rgb: [f32; 3]| 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
    let mut sampler_counts = std::collections::HashMap::<u32, usize>::new();
    for &l in &seen_lights {
        *sampler_counts.entry(l >> 28).or_default() += 1;
    }
    let emitter_sampler = sampler_counts
        .into_iter()
        .find_map(|(s, c)| (c == 1).then_some(s))
        .expect("unique emitter sampler id");

    for i in 0..QUERIES as usize {
        let a = batch_draw[i];
        let b = inline_draw[i];
        assert_eq!(a.light, b.light, "draw[{i}] light mismatch");
        assert_eq!(a.point, b.point, "draw[{i}] point mismatch");
        assert_eq!(a.dir, b.dir, "draw[{i}] dir mismatch");
        assert!(
            (a.distance - b.distance).abs() <= 1e-4 * a.distance.abs().max(1.0),
            "draw[{i}] distance: {} vs {}",
            a.distance,
            b.distance
        );
        assert!(
            (a.pdf - b.pdf).abs() <= 1e-4 * a.pdf.abs().max(1e-5),
            "draw[{i}] pdf: {} vs {}",
            a.pdf,
            b.pdf
        );
        if (a.light >> 28) == emitter_sampler {
            let la = luminance(a.radiance);
            assert!(
                (la - b.radiance[0]).abs() <= 1e-4 * la.abs().max(1e-5),
                "draw[{i}] emitter luminance: {:?} (lum {la}) vs {:?}",
                a.radiance,
                b.radiance
            );
        } else {
            for c in 0..3 {
                assert!(
                    (a.radiance[c] - b.radiance[c]).abs() <= 1e-4 * a.radiance[c].abs().max(1e-5),
                    "draw[{i}] radiance[{c}]: {:?} vs {:?}",
                    a.radiance,
                    b.radiance
                );
            }
        }

        let aa = batch_at[i];
        let bb = inline_at[i];
        assert_eq!(aa.light, bb.light, "at[{i}] light mismatch");
        assert_eq!(aa.point, bb.point, "at[{i}] point mismatch");
        assert_eq!(aa.dir, bb.dir, "at[{i}] dir mismatch");
        assert!(
            (aa.distance - bb.distance).abs() <= 1e-4 * aa.distance.abs().max(1.0),
            "at[{i}] distance: {} vs {}",
            aa.distance,
            bb.distance
        );
        assert!(
            (aa.pdf - bb.pdf).abs() <= 1e-4 * aa.pdf.abs().max(1e-5),
            "at[{i}] pdf: {} vs {}",
            aa.pdf,
            bb.pdf
        );
        assert!(
            (inline_density[i] - aa.pdf).abs() <= 1e-4 * aa.pdf.abs().max(1e-5),
            "density[{i}]: {} vs {}",
            inline_density[i],
            aa.pdf
        );
        if (aa.light >> 28) == emitter_sampler {
            let la = luminance(aa.radiance);
            assert!(
                (la - bb.radiance[0]).abs() <= 1e-4 * la.abs().max(1e-5),
                "at[{i}] emitter luminance: {:?} (lum {la}) vs {:?}",
                aa.radiance,
                bb.radiance
            );
        } else {
            for c in 0..3 {
                assert!(
                    (aa.radiance[c] - bb.radiance[c]).abs()
                        <= 1e-4 * aa.radiance[c].abs().max(1e-5),
                    "at[{i}] radiance[{c}]: {:?} vs {:?}",
                    aa.radiance,
                    bb.radiance
                );
            }
        }
    }
}

//! The sun's shadow maps are drawn only while something samples them (Plugin_Lights#18).
//!
//! While the direct pass shadows the sun, the shadow allocator (`ShadowMatrixPass`) skips its maps
//! unless a pass of the frame names `SUN_SHADOW_MAPS` in `declare_frame_demands`. A
//! consumer that forgets loses its shadows silently; one that always asks keeps the maps
//! alive for nothing. Each consumer here is the real pass of its plugin, driven as the
//! graph drives it (every pass declares, then every pass prepares), beside the real
//! allocator: idle it lets the maps go, working it brings them back.
//!
//! No ray hardware is needed: the allocator is told that the direct pass was built, as
//! that pass tells it. Two consumers decide by what they drew and are held in their own
//! crates: transparent surfaces (`helio-pass-transparent`) and the atlas's transmittance
//! (`helio-pass-shadow-matrix`, with the allocator's own cases).

use helio_core::{
    BufferHandle, BufferKey, FrameDemands, GpuCameraUniforms, PrepareContext, RenderPass,
    ResourceKey, ResourceRegistry, SceneBufferProjection, FRAME_DEMANDS,
};
use helio_light_api::{DirectBuilt, DirectQuality, DIRECTIONAL_LIGHTS, SUN_SHADOW_MAPS};
use helio_pass_shadow_matrix::ShadowMatrixPass;
use installed_plugins as _;

const HDR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

struct Rig {
    device: wgpu::Device,
    queue: wgpu::Queue,
    storage: wgpu::Buffer,
    allocator: ShadowMatrixPass,
    frame: u64,
}

impl Rig {
    fn new() -> Self {
        let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor().with_env());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .unwrap();
        // Zeroed, and large enough for every row and matrix here.
        let buffer = || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("sun map demand test"),
                size: 1 << 18,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::UNIFORM
                    | wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let direct = DirectBuilt::default();
        direct.set(DirectQuality::Resampled);
        let (lights, matrices, camera) = (buffer(), buffer(), buffer());
        let (dirty, hashes) = (buffer(), buffer());
        let allocator =
            ShadowMatrixPass::new(&device, &lights, &matrices, &camera, &dirty, &hashes, 1024)
                .with_direct(direct);
        let storage = buffer();
        Self {
            device,
            queue,
            storage,
            allocator,
            frame: 0,
        }
    }

    /// One frame of a graph that holds `consumer` and the allocator, in a scene with a sun
    /// and, for each of `rows`, a buffer whose contents changed this frame. Returns whether
    /// the sun's maps are drawn, by what the allocator asks for next: the pyramid that
    /// places the cascades.
    fn frame(&mut self, consumer: &mut dyn RenderPass, rows: &[&'static str]) -> bool {
        self.frame += 1;
        let mut scene_buffers = SceneBufferProjection::empty();
        for key in rows.iter().chain([&DIRECTIONAL_LIGHTS]) {
            let handle = BufferHandle {
                buffer: self.storage.clone(),
                epoch: 1,
                row_bytes: 16,
                content_generation: self.frame,
            };
            scene_buffers.insert(BufferKey::of(key), handle);
        }
        let camera_data: GpuCameraUniforms = bytemuck::Zeroable::zeroed();
        let empty = ResourceRegistry::empty();
        let context = |registry| PrepareContext {
            device: &self.device,
            queue: &self.queue,
            frame_num: self.frame,
            camera: &self.storage,
            camera_data: &camera_data,
            camera_generation: 0,
            scene_buffers: &scene_buffers,
            registry,
            resize: false,
            width: 64,
            height: 64,
            delta_time: 0.0,
            time: 0.0,
            time_delta: 0.0,
            world_origin: glam::DVec3::ZERO,
            owns_device: true,
            uploads: None,
        };
        let mut demands = FrameDemands::default();
        consumer.declare_frame_demands(&context(&empty), &mut demands);
        let mut registry = ResourceRegistry::empty();
        registry.write(ResourceKey::new(FRAME_DEMANDS), &demands, "graph");
        let context = context(&registry);
        self.allocator.prepare(&context).unwrap();
        consumer.prepare(&context).unwrap();
        let mut asked = FrameDemands::default();
        self.allocator.declare_frame_demands(&context, &mut asked);
        let drawn = asked.contains(helio_frame_api::depth::HIZ_NEAREST);
        assert_eq!(
            drawn,
            demands.contains(SUN_SHADOW_MAPS),
            "the allocator follows the demand"
        );
        drawn
    }

    /// Frames of `consumer` until the maps are `drawn`, at most `limit` of them.
    fn settles(
        &mut self,
        consumer: &mut dyn RenderPass,
        rows: &[&'static str],
        drawn: bool,
        limit: u32,
    ) -> bool {
        (0..limit).any(|_| self.frame(consumer, rows) == drawn)
            // And they stay so.
            && (0..4).all(|_| self.frame(consumer, rows) == drawn)
    }

    /// `consumer` lets the maps go while its rows are absent, asks for them once there are
    /// some, and lets them go again after they went.
    fn follows_rows(&mut self, consumer: &mut dyn RenderPass, rows: &[&'static str]) {
        let name = consumer.name();
        assert!(
            self.settles(consumer, &[], false, 16),
            "{name}: idle, the maps go"
        );
        for row in rows {
            assert!(
                self.settles(consumer, &[row], true, 2),
                "{name}: `{row}` brings them back"
            );
            assert!(
                self.settles(consumer, &[], false, 16),
                "{name}: without `{row}` they go"
            );
        }
    }
}

struct Nothing;

impl RenderPass for Nothing {
    fn name(&self) -> &'static str {
        "Nothing"
    }
    fn execute(&mut self, _ctx: &mut helio_core::PassContext) -> helio_core::Result<()> {
        Ok(())
    }
}

#[test]
fn with_no_consumer_a_traced_suns_maps_are_not_drawn() {
    let mut rig = Rig::new();
    assert!((0..4).all(|_| !rig.frame(&mut Nothing, &[])));
}

#[test]
fn volumetric_fog_asks_for_the_maps_while_the_level_has_a_medium() {
    let mut rig = Rig::new();
    let mut fog = helio_pass_volumetric_fog::VolumetricFogPass::new(&rig.device);
    rig.follows_rows(&mut fog, &["global_fog_media", "local_fog_media"]);
}

/// The kind that marches the maps. Built with ray queries it traces instead and never asks;
/// that kind needs ray hardware to be made.
#[test]
fn ray_fog_without_ray_queries_asks_for_the_maps_while_it_has_shafts() {
    use helio_pass_ray_fog::{RayFogPass, RAY_FOG_GLOBAL, RAY_FOG_VOLUMES};
    let mut rig = Rig::new();
    let mut fog = RayFogPass::new(&rig.device, Default::default());
    rig.follows_rows(&mut fog, &[RAY_FOG_GLOBAL, RAY_FOG_VOLUMES]);
}

#[test]
fn lens_flare_asks_for_the_maps_while_a_camera_has_a_lens() {
    let mut rig = Rig::new();
    let mut flare = helio_pass_flare::LensFlarePass::new_hdr(&rig.device, 64, 64);
    rig.follows_rows(&mut flare, &["camera_lenses"]);
}

#[test]
fn deferred_lighting_asks_for_the_maps_while_it_does_not_trace_the_sun() {
    let mut rig = Rig::new();
    let mut lighting = helio_pass_deferred_light::DeferredLightPass::new(
        &rig.device,
        &rig.queue,
        &rig.storage,
        HDR,
    );
    for traced in [false, true, false] {
        lighting.set_sun_traced(traced);
        assert_eq!(rig.frame(&mut lighting, &[]), !traced, "traced: {traced}");
    }
}

/// Built for a frame that traces its shadows, it asks its rays instead.
#[test]
fn water_asks_for_the_maps_while_the_level_has_water() {
    use helio_pass_water_sim::{WaterSettings, WaterSimPass};
    let mut rig = Rig::new();
    let settings = WaterSettings::default();
    let mut water = WaterSimPass::new_for(&rig.device, &rig.storage, 64, 64, HDR, &settings);
    rig.follows_rows(&mut water, &["water_volumes"]);
}

/// Fresh, so nothing transparent was drawn.
#[test]
fn transparent_surfaces_leave_the_maps_alone_while_nothing_is_drawn() {
    let mut rig = Rig::new();
    let mut glass = helio_pass_transparent::TransparentPass::new(&rig.device, HDR);
    assert!(!rig.frame(&mut glass, &[]));
}

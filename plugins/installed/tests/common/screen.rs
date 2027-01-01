//! A level as the editor draws it, read back as a picture.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use engine_backend::scene::{SceneWorldExt, SharedScene, SpawnObject, Transform};
use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use pulsar_world_registry::pulsar_scene_model::attachments::NewInstance;
use pulsar_world_registry::{place_component, ComponentPayload};
use serde_json::{json, Value};
use ui_level_editor::LevelEditorState;

pub const WIDTH: u32 = 640;
pub const HEIGHT: u32 = 360;
/// The reference path tracer's debug view (`helio_pass_reference::REFERENCE_VIEW`),
/// and the paths it traces a frame.
const REFERENCE_VIEW: u32 = 62;
const REFERENCE_PATHS_A_FRAME: u32 = 1 << 19;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

pub struct Screen {
    device: wgpu::Device,
    queue: wgpu::Queue,
    target: wgpu::Texture,
}

impl Screen {
    /// With `rays`, the frame traces its shadows where the adapter can. Without
    /// `water` in its levels a software adapter will do.
    fn new(rays: bool, water: bool) -> Option<Self> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        // Lavapipe (Mesa 25.2) crashes in the water's underwater shaders,
        // which run until the GPU has said the eye is out of the water.
        if water && adapter.get_info().device_type == wgpu::DeviceType::Cpu {
            return None;
        }
        let features = helio::usable_adapter_features(&adapter);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: helio::required_wgpu_features_with(features, rays),
            required_limits: helio::required_wgpu_limits(adapter.limits()),
            experimental_features: helio::required_experimental_features(features),
            ..Default::default()
        }))
        .ok()?;
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("screen-target"),
            size: wgpu::Extent3d {
                width: WIDTH,
                height: HEIGHT,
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
            target,
        })
    }

    /// Whether its frames trace their shadows.
    pub fn traces_shadows(&self) -> bool {
        let rays = wgpu::Features::EXPERIMENTAL_RAY_QUERY;
        self.device.features().contains(rays)
    }

    fn draw(&self, renderer: &mut HelioRenderer, view: &wgpu::TextureView) {
        renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
        renderer.render_frame(&self.device, &self.queue, view, WIDTH, HEIGHT, FORMAT);
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
    }

    /// The level as the reference path tracer sees it, from `paths` paths a
    /// pixel.
    pub fn reference(
        &self,
        level: &LevelEditorState,
        renderer: &mut HelioRenderer,
        name: &str,
        paths: u32,
    ) -> image::RgbaImage {
        renderer
            .editor_mailbox()
            .set_viewport_debug_mode(REFERENCE_VIEW);
        // Loads and compiles everything first.
        self.frame(level, renderer, name);
        let view = self.target.create_view(&Default::default());
        for _ in 0..(paths * WIDTH * HEIGHT).div_ceil(REFERENCE_PATHS_A_FRAME) {
            self.draw(renderer, &view);
        }
        self.frame(level, renderer, name)
    }

    /// The level as it stands (with `SCREEN_DUMP_DIR`, written there as a PNG).
    /// Its assets load and its pipelines compile off
    /// the frame, so the frames that count towards settling come after both.
    pub fn frame(
        &self,
        level: &LevelEditorState,
        renderer: &mut HelioRenderer,
        name: &str,
    ) -> image::RgbaImage {
        self.frame_after(level, renderer, name, u32::MAX)
    }

    /// [`Self::frame`], after `most` frames where it takes more until all the
    /// light has settled.
    pub fn frame_after(
        &self,
        level: &LevelEditorState,
        renderer: &mut HelioRenderer,
        name: &str,
        most: u32,
    ) -> image::RgbaImage {
        let view = self.target.create_view(&Default::default());
        let started = Instant::now();
        let mut settled = 0;
        while settled <= renderer.capture_settling_frames().min(most) {
            assert!(
                started.elapsed() < Duration::from_secs(600),
                "{name}: still loading or compiling after ten minutes"
            );
            self.draw(renderer, &view);
            let loading = level.scene.world().asset_work_pending();
            settled = if loading || helio_core::compile::in_flight() > 0 {
                0
            } else {
                settled + 1
            };
        }
        self.read(name)
    }

    /// The level once the renderer has nothing left to do: what streams is in,
    /// all the light has settled, and it draws no more frames by itself. For a
    /// renderer whose viewport is not in real time. `loading` says whether the
    /// scene still waits for assets.
    pub fn at_rest(
        &self,
        renderer: &mut HelioRenderer,
        name: &str,
        loading: impl Fn() -> bool,
    ) -> image::RgbaImage {
        let view = self.target.create_view(&Default::default());
        let started = Instant::now();
        let mut idle = 0;
        while idle < 8 {
            assert!(
                started.elapsed() < Duration::from_secs(600),
                "{name}: not at rest after ten minutes: {:?}",
                renderer.diagnostics()
            );
            let waits = loading() || helio_core::compile::in_flight() > 0;
            if waits {
                // What was loaded is taken in by a frame.
                renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
            }
            let frame =
                renderer.render_frame(&self.device, &self.queue, &view, WIDTH, HEIGHT, FORMAT);
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
            idle = if waits || frame.is_some() || !renderer.pipeline_settled() {
                0
            } else {
                idle + 1
            };
            if frame.is_none() {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        self.read(name)
    }

    /// The picture of the last frame.
    fn read(&self, name: &str) -> image::RgbaImage {
        let row = (WIDTH * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("screen-readback"),
            size: u64::from(row * HEIGHT),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            self.target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            self.target.size(),
        );
        self.queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |mapped| mapped.expect("it maps"));
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let bytes: Vec<u8> = slice
            .get_mapped_range()
            .expect("mapped")
            .chunks_exact(row as usize)
            .flat_map(|line| &line[..WIDTH as usize * 4])
            .copied()
            .collect();
        let image = image::RgbaImage::from_raw(WIDTH, HEIGHT, bytes).expect("a whole frame");
        if let Some(folder) = std::env::var_os("SCREEN_DUMP_DIR") {
            let path = std::path::Path::new(&folder).join(format!("{name}.png"));
            image.save(path).expect("the frame is written");
        }
        image
    }
}

impl Screen {
    /// What each pass costs in a settled frame of `size` pixels: the median of
    /// 60 frames, milliseconds.
    pub fn costs(
        &self,
        level: &LevelEditorState,
        renderer: &mut HelioRenderer,
        size: [u32; 2],
    ) -> BTreeMap<&'static str, f32> {
        // Loads and compiles everything first.
        self.frame(level, renderer, "costs");
        self.costs_now(renderer, size)
    }

    /// [`Self::costs`] of a renderer that has everything already and draws every
    /// frame it is asked for.
    pub fn costs_now(
        &self,
        renderer: &mut HelioRenderer,
        size: [u32; 2],
    ) -> BTreeMap<&'static str, f32> {
        let [width, height] = size;
        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("screen-costs"),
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
        let mut taken = BTreeMap::<_, Vec<f32>>::new();
        for frame in 0..120 {
            renderer.render_frame(&self.device, &self.queue, &view, width, height, FORMAT);
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
            if frame < 60 {
                continue;
            }
            for (pass, ms) in renderer.gpu_timings().map(|t| t.1).unwrap_or_default() {
                taken.entry(pass).or_default().push(ms);
            }
        }
        let median = |mut ms: Vec<f32>| {
            ms.sort_by(f32::total_cmp);
            ms[ms.len() / 2]
        };
        taken.into_iter().map(|(k, ms)| (k, median(ms))).collect()
    }
}

/// What a frame costs in all, and each pass that takes more or less than it does
/// in `than` ([`Screen::costs`]), milliseconds.
pub fn compared(costs: &BTreeMap<&str, f32>, than: &BTreeMap<&str, f32>) -> String {
    // The timers round all passes of a queue: the others are in them.
    let all = costs.iter().filter(|(name, _)| name.starts_with("__graph"));
    let all: f32 = all.map(|(_, ms)| ms).sum();
    let mut more: Vec<(&str, f32)> = costs
        .iter()
        .map(|(name, ms)| (*name, ms - than.get(name).copied().unwrap_or(0.0)))
        .filter(|(_, ms)| ms.abs() > 0.005)
        .collect();
    more.sort_by(|a, b| b.1.total_cmp(&a.1));
    format!("{all:.3} ms, more than in the first: {more:.3?}")
}

/// The engine as a level needs it, and a renderer that looks at one.
pub fn stage(level: &LevelEditorState, camera: EditorCameraState) -> HelioRenderer {
    stage_scene(level.scene.shared_scene(), camera)
}

/// [`stage`] of any world: a game's, for one.
pub fn stage_scene(scene: SharedScene, camera: EditorCameraState) -> HelioRenderer {
    let mut renderer = HelioRenderer::new(scene);
    renderer.set_editor_camera_state(camera);
    renderer.editor_mailbox().set_viewport_grid(false);
    renderer
        .editor_mailbox()
        .set_render_pipeline(Some(pipelines::migrate_pipeline_id(
            pipelines::LEGACY_DEFAULT_PIPELINE.to_string(),
        )));
    renderer
}

/// An object with one component.
pub struct Object {
    pub class: &'static str,
    pub position: [f64; 3],
    pub rotation: [f32; 3],
    pub scale: [f32; 3],
    pub properties: Value,
}

impl Object {
    pub fn new(class: &'static str, position: [f64; 3], properties: Value) -> Self {
        Self {
            class,
            position,
            rotation: [0.0; 3],
            scale: [1.0; 3],
            properties,
        }
    }

    /// A box of one colour, `size` metres.
    pub fn block(position: [f64; 3], size: [f32; 3], material: Value) -> Self {
        let cube = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/meshes/primitives/SM_Cube.fbx"
        );
        let properties = json!({ "mesh_asset": cube, "legacy_material_override": material });
        Self {
            // The cube is 200 units wide.
            scale: size.map(|metres| metres / 200.0),
            ..Self::new("StaticMeshComponent", position, properties)
        }
    }
}

pub fn level(objects: &[Object]) -> LevelEditorState {
    let level = LevelEditorState::new();
    for (index, object) in objects.iter().enumerate() {
        let world = &mut *level.scene.world_mut();
        let name = format!("{} {index}", object.class);
        let entity = world
            .spawn_object(SpawnObject::new(&name).with_id(&name))
            .unwrap();
        let mut transform = world.get_mut::<Transform>(entity).unwrap();
        let placed = transform.get_mut();
        placed.position = object.position;
        placed.rotation = object.rotation;
        placed.scale = object.scale;
        drop(transform);
        let payload = ComponentPayload::Json(object.properties.clone());
        place_component(world, entity, NewInstance::new(object.class), payload).unwrap();
    }
    level
}

/// `None` (and the test says so) without a hardware GPU.
pub fn screen() -> Option<Screen> {
    screen_with(true, true)
}

/// One whose frames draw shadow maps.
pub fn screen_without_rays() -> Option<Screen> {
    screen_with(false, true)
}

/// One for levels without water, which a software adapter draws too.
pub fn screen_of_dry_land() -> Option<Screen> {
    screen_with(true, false)
}

fn screen_with(rays: bool, water: bool) -> Option<Screen> {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_test_writer()
        .try_init();
    let screen = Screen::new(rays, water);
    if screen.is_none() {
        eprintln!("skipping: no GPU that draws it");
    }
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(env!("CARGO_MANIFEST_DIR").to_string());
    screen
}

/// The mean of a part of the frame, in hundredths of it: left, top, right,
/// bottom.
pub fn mean(image: &image::RgbaImage, [left, top, right, bottom]: [u32; 4]) -> [f64; 3] {
    let mut sum = [0.0; 3];
    let mut count = 0.0;
    for y in top * HEIGHT / 100..bottom * HEIGHT / 100 {
        for x in left * WIDTH / 100..right * WIDTH / 100 {
            let pixel = image.get_pixel(x, y);
            for (sum, value) in sum.iter_mut().zip(pixel.0) {
                *sum += f64::from(value);
            }
            count += 1.0;
        }
    }
    sum.map(|sum| sum / count)
}

/// How many of the pixels in a part of the frame differ. The part is in
/// hundredths of the frame: left, top, right, bottom.
pub fn changed(a: &image::RgbaImage, b: &image::RgbaImage, part: [u32; 4]) -> f64 {
    let [left, top, right, bottom] = part;
    let (mut differ, mut all) = (0, 0);
    for y in top * HEIGHT / 100..bottom * HEIGHT / 100 {
        for x in left * WIDTH / 100..right * WIDTH / 100 {
            let (a, b) = (a.get_pixel(x, y), b.get_pixel(x, y));
            let apart: u32 = (0..3).map(|c| u32::from(a[c].abs_diff(b[c]))).sum();
            differ += u32::from(apart > 9);
            all += 1;
        }
    }
    f64::from(differ) / f64::from(all)
}

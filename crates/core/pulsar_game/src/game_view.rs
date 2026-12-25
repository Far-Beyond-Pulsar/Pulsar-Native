//! The drawing half of a Play-in-Editor game: its renderer and the picture it
//! draws. The game thread ticks and leaves [`FrameOrders`]; [`GameView`] draws
//! them, on the engine's render thread (an in-editor game, as a
//! [`RuntimeRenderer`]) or inline (a game library, which has its own copy of
//! the engine and no render thread of the editor's).

use std::sync::Arc;

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SharedScene;
use engine_backend::services::render_runtimes::RuntimeRenderer;
use engine_backend::services::PieBlit;
use engine_backend::subsystems::render::SceneRenderer;
use parking_lot::Mutex;

use crate::camera_selection::select_world_camera;
use crate::freecam::FreeCam;

/// What the game thread asks of the next frame. Orders nobody has drawn yet
/// accumulate: a slow renderer draws the latest state once.
#[derive(Default)]
pub(crate) struct FrameOrders {
    /// Game time that passed since the last drawn frame, in seconds.
    pub passed: f32,
    /// The game switched levels: follow its render pipeline.
    pub follow_pipeline: bool,
    /// The camera the local player looks through, when the game names one.
    pub view_target: Option<pulsar_scenedb::Entity>,
    /// The player flies the free camera instead of the world's.
    pub ejected: bool,
    /// Whether a frame is owed.
    pub due: bool,
    /// The game ended: nothing more is drawn.
    pub stopped: bool,
}

pub(crate) struct GameView {
    /// The scene's renderer, as the editor viewport builds it.
    renderer: SceneRenderer,
    scene: SharedScene,
    orders: Arc<Mutex<FrameOrders>>,
    /// Shared with the game thread, which feeds it input.
    freecam: Arc<Mutex<FreeCam>>,
    /// When the free camera last moved.
    flown: crate::clock::Instant,
    device: wgpu::Device,
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
    /// The offscreen render target. Recreated on resize.
    out_texture: wgpu::Texture,
    out_view: wgpu::TextureView,
    /// Copies the target into a scheduled frame's surface.
    blit: Option<PieBlit>,
}

impl GameView {
    #[allow(clippy::too_many_arguments)] // one-time construction from the parts
    pub fn new(
        renderer: SceneRenderer,
        scene: SharedScene,
        orders: Arc<Mutex<FrameOrders>>,
        freecam: Arc<Mutex<FreeCam>>,
        device: wgpu::Device,
        format: wgpu::TextureFormat,
        width: u32,
        height: u32,
    ) -> Self {
        let (out_texture, out_view) = make_target(&device, format, width, height);
        Self {
            renderer,
            scene,
            orders,
            freecam,
            flown: crate::clock::Instant::now(),
            device,
            format,
            width,
            height,
            out_texture,
            out_view,
            blit: None,
        }
    }

    pub fn out_texture(&self) -> &wgpu::Texture {
        &self.out_texture
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        let (width, height) = (width.max(1), height.max(1));
        if (width, height) == (self.width, self.height) {
            return;
        }
        self.width = width;
        self.height = height;
        (self.out_texture, self.out_view) = make_target(&self.device, self.format, width, height);
        self.renderer.renderer.set_render_size(width, height);
    }

    /// Bring the scene up to the orders without drawing: the game clock, a
    /// level's pipeline and the world's authoritative state.
    pub fn step(&mut self) {
        let (passed, follow) = {
            let mut orders = self.orders.lock();
            (
                std::mem::take(&mut orders.passed),
                std::mem::take(&mut orders.follow_pipeline),
            )
        };
        if follow {
            self.renderer.follow_level_pipeline();
        }
        // The game's animation (foliage wind, particles, shader-graph
        // `time`) runs on the game clock: it stops while the game is paused
        // and advances by exactly a stepped frame.
        self.renderer.renderer.set_frame_clock_delta(Some(passed));
        // Advance the shared world's authoritative SceneDB state and flush
        // its GPU mirror. Helio's scene join reads the mirrored rows
        // directly, so a runtime-spawned entity or a moved object shows on
        // the very next frame.
        self.renderer.step_scene(&mut self.scene.write_traced());
    }

    /// Step the scene and draw it into the offscreen target.
    pub fn draw(&mut self) {
        self.step();
        let (view_target, ejected) = {
            let mut orders = self.orders.lock();
            orders.due = false;
            (orders.view_target, orders.ejected)
        };
        let now = crate::clock::Instant::now();
        let flown = now.duration_since(std::mem::replace(&mut self.flown, now));
        self.freecam
            .lock()
            .fly(flown.as_secs_f32().min(0.1), &self.renderer);
        // The shared world's camera drives the view when present (the view
        // target's, the best CameraComponent, a Camera-typed entity); the free
        // camera seeded from the editor view remains the fallback, on the
        // ground's local vertical.
        let world_camera = (!ejected)
            .then(|| select_world_camera(&self.scene.read_traced(), view_target))
            .flatten();
        let cam = world_camera.unwrap_or_else(|| {
            let position = self.freecam.lock().position();
            let ground = self.renderer.camera_ground(position);
            let mut freecam = self.freecam.lock();
            freecam.follow_ground(ground);
            freecam.to_render_camera()
        });
        let aspect = self.width as f32 / self.height.max(1) as f32;
        let frame = self
            .renderer
            .prepare_frame(&cam.frame_view(aspect), [self.width, self.height]);
        if let Err(e) = self.renderer.render(frame, &self.out_view) {
            tracing::error!("PiE render error: {:?}", e);
        }
    }
}

impl RuntimeRenderer for GameView {
    fn render_frame_to_surface(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
    ) -> Option<wgpu::SubmissionIndex> {
        {
            let orders = self.orders.lock();
            if orders.stopped || !orders.due {
                return None;
            }
        }
        self.resize(width, height);
        self.draw();
        if self.blit.is_none() {
            self.blit = Some(PieBlit::new(device, format));
        }
        if let Some(blit) = self.blit.as_mut() {
            blit.blit(device, queue, &self.out_texture, view);
        }
        queue.submit(std::iter::empty::<wgpu::CommandBuffer>())
    }
}

/// Create the offscreen color target the game renders into and the editor
/// samples. `TEXTURE_BINDING` lets the editor bind it in a blit; `COPY_SRC`
/// allows thumbnail/readback paths.
fn make_target(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("pie_offscreen_color"),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

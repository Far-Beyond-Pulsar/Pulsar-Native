//! The drawing half of a Play-in-Editor game: its renderer and the picture it
//! draws. The game thread ticks, steps the scene and leaves [`FrameOrders`];
//! [`GameView`] draws them, on the engine's render thread (an in-editor game, as a
//! [`RuntimeRenderer`]) or inline (a game library, which has its own copy of
//! the engine and no render thread of the editor's).

use std::sync::Arc;

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SharedScene;
use engine_backend::services::render_runtimes::RuntimeRenderer;
use engine_backend::services::PieBlit;
use engine_backend::subsystems::render::SceneRenderer;
use parking_lot::Mutex;

use crate::camera_selection::camera_for_frame;
use crate::freecam::FreeCam;
use crate::game_control::GameControl;

mod flight;
pub(crate) use flight::FlightOrder;

/// The profiler frame stream of a game's frames, as a game's window marks them.
const STREAM: &str = "Game";

/// What the game thread asks of the next frame. Orders nobody has drawn yet
/// accumulate: a slow renderer draws the latest state once.
#[derive(Default)]
pub(crate) struct FrameOrders {
    /// Game time the next frame advances by, in seconds: what passed since
    /// the last drawn frame, or in the latest tick while nothing draws.
    pub passed: f32,
    /// The game switched levels: follow its render pipeline.
    pub follow_pipeline: bool,
    /// What the local player looks through.
    pub view: crate::view_target::PlayerView,
    /// The player flies the free camera instead of the world's.
    pub ejected: bool,
    /// Whether a frame is owed.
    pub due: bool,
    /// A camera flight to make from the next frame.
    pub flight: Option<FlightOrder>,
    /// A camera flight is being made: the free camera is its, not the player's.
    pub flying: bool,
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
    /// Whether the picture holds a frame yet.
    drawn: bool,
    control: GameControl,
    /// The camera flight being made.
    flight: Option<flight::GameFlight>,
    device: wgpu::Device,
    queue: wgpu::Queue,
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
    #[expect(clippy::too_many_arguments)] // one-time construction from the parts
    pub fn new(
        mut renderer: SceneRenderer,
        scene: SharedScene,
        orders: Arc<Mutex<FrameOrders>>,
        freecam: Arc<Mutex<FreeCam>>,
        control: GameControl,
        device: wgpu::Device,
        queue: wgpu::Queue,
        format: wgpu::TextureFormat,
        width: u32,
        height: u32,
    ) -> Self {
        let (out_texture, out_view) = make_target(&device, format, width, height);
        renderer.set_profiler_stream(STREAM);
        Self {
            renderer,
            scene,
            orders,
            freecam,
            flown: crate::clock::Instant::now(),
            drawn: false,
            control,
            flight: None,
            device,
            queue,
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

    /// Whether a frame has been drawn into [`Self::out_texture`].
    pub fn has_picture(&self) -> bool {
        self.drawn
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

    /// Draw the latest orders into the offscreen target. The game thread has
    /// stepped the scene.
    pub fn draw(&mut self) {
        profiling::profile_scope!("Game::Frame");
        let started = crate::clock::Instant::now();
        let (passed, follow, view, ejected, flight) = {
            let mut orders = self.orders.lock();
            orders.due = false;
            (
                std::mem::take(&mut orders.passed),
                std::mem::take(&mut orders.follow_pipeline),
                orders.view.clone(),
                orders.ejected,
                orders.flight.take(),
            )
        };
        if let Some(order) = flight {
            self.begin_flight(order);
        }
        if follow {
            self.renderer.follow_level_pipeline();
        }
        let pose = self.steer_flight(started);
        // The game's animation (foliage wind, particles, shader-graph
        // `time`) runs on the game clock: it stops while the game is paused
        // and advances by exactly a stepped frame. A flight may hold it or
        // set its step.
        self.renderer
            .renderer
            .set_frame_clock_delta(Some(self.frame_seconds(passed)));
        let now = crate::clock::Instant::now();
        let flown = now.duration_since(std::mem::replace(&mut self.flown, now));
        if self.drawn {
            profiling::record_frame(STREAM, flown.as_secs_f32() * 1000.0);
            engine_backend::services::vram_capture::sample_frame();
        }
        if pose.is_none() {
            self.freecam
                .lock()
                .fly(flown.as_secs_f32().min(0.1), &self.renderer);
        }
        let turn = self.renderer.begin_frame();
        // The shared world's camera drives the view when present (the view
        // target's, the best CameraComponent, a Camera-typed entity); the free
        // camera seeded from the editor view remains the fallback, on the
        // ground's local vertical.
        let world_camera = (!ejected && pose.is_none())
            .then(|| camera_for_frame(None, &self.scene.read_traced(), view))
            .flatten();
        let mut altitude = None;
        let cam = world_camera.unwrap_or_else(|| {
            let position = match pose {
                Some(pose) => glam::DVec3::from_array(pose.position),
                None => self.freecam.lock().position(),
            };
            let ground = self.renderer.camera_ground(position);
            altitude = ground.altitude;
            let lens = self.renderer.plain_lens();
            // Posed under the same lock, so no input comes between.
            let mut freecam = self.freecam.lock();
            if let Some(pose) = pose {
                flight::place(&mut freecam, pose);
            }
            freecam.stand(ground, lens)
        });
        let aspect = self.width as f32 / self.height.max(1) as f32;
        let camera_done = started.elapsed();
        let frame = self
            .renderer
            .prepare_frame(&cam.frame_view(aspect), [self.width, self.height]);
        drop(turn);
        let prepare_done = started.elapsed();
        let rendered = self.renderer.render(frame, &self.out_view);
        if let Err(e) = &rendered {
            tracing::error!("PiE render error: {:?}", e);
        }
        self.drawn = true;
        if self.flight.is_some() {
            let ms = |time: std::time::Duration| time.as_secs_f32() * 1000.0;
            let total = started.elapsed();
            let phases = [
                ("camera", ms(camera_done)),
                ("prepare", ms(prepare_done - camera_done)),
                ("render", ms(total - prepare_done)),
            ];
            self.record_flight(started, rendered.is_ok(), ms(total), &phases, altitude);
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

    fn frame_kind(&self) -> engine_backend::services::render_runtimes::FrameKind {
        use engine_backend::services::render_runtimes::FrameKind;
        match self.flight {
            Some(_) => FrameKind::Measured,
            None => FrameKind::Interactive,
        }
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

//! The movie render process (`<game> --render-movie <job.json>`): the game
//! with a renderer and no window, its clock the frame number.
//!
//! The job's level loads, the job's [`MovieDriver`] is asked for the length,
//! and every frame from time 0 is simulated: a tick of exactly the time since
//! the last one, then the driver's pose. Frames in the job's range that no
//! earlier run finished are drawn, kept once nothing that shows in them is
//! still loading or compiling, and written. Nothing of the picture reads a
//! wall clock: the game ticks by the frame rate, and the renderer's frame
//! clock and filters advance by the same step.
//!
//! The session is headless to the plugins (no audio device is opened).
//!
//! The job's format, the driver seam and the files are `pulsar_movie`; how to
//! launch it and what it prints is `docs/public/docs/engine-dev/rendering/movie-rendering.md`.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_backend::gpu::{TextureCopy, TextureReadback};
use engine_backend::scene::level_streaming::sources::{self, AreaState, SourceId, StreamingSource};
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::subsystems::render::{DeviceOwner, SceneRenderer, SceneRendererOptions};
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_movie::{ImageSequence, MovieDriver, MovieJob, Pose, Progress};

use crate::camera_selection::select_world_camera;
use crate::render_camera::RenderCamera;
use crate::tick::TickLoop;

/// Render the movie the job file at `job` describes. `setup` is the game's,
/// as for a run in a window.
pub fn render(
    setup: impl FnOnce(&mut TickLoop) -> Result<(), String>,
    content: &ContentRoot,
    threads: usize,
    job: &Path,
) -> Result<(), String> {
    let result = run(setup, content, threads, job);
    if let Err(message) = &result {
        say(Progress::Failed {
            message: message.clone(),
        });
    }
    result
}

fn say(event: Progress) {
    // The process's interface: whoever launched it reads these.
    // style: allow println - the render process's progress protocol
    println!("{}", event.line());
}

fn phase(name: &str) {
    tracing::info!("Movie: {name}");
    say(Progress::Phase { name: name.into() });
}

fn run(
    setup: impl FnOnce(&mut TickLoop) -> Result<(), String>,
    content: &ContentRoot,
    threads: usize,
    job_path: &Path,
) -> Result<(), String> {
    let job = MovieJob::load(job_path)?;
    let step = Duration::from_secs_f64(job.frame_rate.frame_seconds());
    crate::standalone::prepare_engine(content)?;
    let mut game = TickLoop::new(TickMode::Fixed { dt: step }, threads);
    setup(&mut game).map_err(|e| format!("Level setup failed: {e}"))?;
    // No host listens: the audio plugin opens no device.
    game.set_session_kind(pulsar_world_registry::SessionKind::Headless);
    // A level, and what streams into it, is whole within the tick that asks.
    game.set_blocking_level_loads(true);
    let control = game.control();
    if let Some(level) = &job.level {
        if !content.exists(level) {
            return Err(format!("the job's level `{level}` is not in the content"));
        }
        game.request_level(level.clone());
    }
    phase("loading the level");
    if crate::standalone::start_game(&mut game, content).is_none() {
        return Err(
            "no level to render: the job names none and the game has no startup level".into(),
        );
    }
    game.process_level_requests()?;
    control.take_level_events();

    let mut driver = pulsar_movie::driver::create(&job.driver, &job.driver_input)?;
    driver.prepare(&mut game.scene_store.write_traced().world)?;
    let range = job.frames(driver.length())?;
    let files = ImageSequence::open(&job)?;
    let total = range.end - range.start;
    let skipped = range
        .clone()
        .filter(|&frame| files.is_finished(frame))
        .count() as u64;
    let estimated_bytes = files.estimate(range.clone());
    files.check_room(estimated_bytes)?;
    say(Progress::Started {
        total,
        skipped,
        estimated_bytes,
    });
    if skipped < total {
        let mut movie = Movie::new(game, driver, &job)?;
        movie.render(&files, range, total, skipped)?;
        movie.end();
    }
    say(Progress::Finished {
        written: total - skipped,
        skipped,
        output: files.folder().display().to_string(),
    });
    Ok(())
}

/// The renderer of a movie and the game it draws.
struct Movie<'a> {
    job: &'a MovieJob,
    game: TickLoop,
    driver: Box<dyn MovieDriver>,
    renderer: SceneRenderer,
    device: wgpu::Device,
    queue: wgpu::Queue,
    picture: wgpu::Texture,
    view: wgpu::TextureView,
    readback: TextureReadback,
    /// Where content is wanted for the shot.
    viewer: Option<SourceId>,
    /// The camera drawn last, to notice a cut the driver does not tell.
    camera: Option<engine_backend::scene::CameraIdentity>,
    /// The time the game has been ticked to.
    time: f64,
}

/// What a pose showed.
struct Shot {
    camera: RenderCamera,
    /// Another shot than the pose before it.
    cut: bool,
}

impl<'a> Movie<'a> {
    fn new(
        game: TickLoop,
        driver: Box<dyn MovieDriver>,
        job: &'a MovieJob,
    ) -> Result<Self, String> {
        let (device, queue) = engine_backend::services::render_runtimes::global()
            .device()
            .ok_or("no GPU device to render with")?;
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let limit = device.limits().max_texture_dimension_2d;
        if job.width > limit || job.height > limit {
            return Err(format!(
                "{}x{} is larger than this GPU's textures ({limit} a side)",
                job.width, job.height
            ));
        }
        let picture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Movie frame"),
            size: wgpu::Extent3d {
                width: job.width,
                height: job.height,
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
        let view = picture.create_view(&Default::default());
        let readback = TextureReadback::new(&device, "Movie frame", (job.width, job.height));
        let renderer = SceneRenderer::new(
            Arc::new(device.clone()),
            Arc::new(queue.clone()),
            &game.scene_store,
            job.width,
            job.height,
            format,
            SceneRendererOptions::game(DeviceOwner::Host, false),
        );
        Ok(Self {
            job,
            game,
            driver,
            renderer,
            device,
            queue,
            picture,
            view,
            readback,
            viewer: None,
            camera: None,
            time: 0.0,
        })
    }

    fn render(
        &mut self,
        files: &ImageSequence,
        range: std::ops::Range<u64>,
        total: u64,
        skipped: u64,
    ) -> Result<(), String> {
        let step = self.job.frame_rate.frame_seconds();
        // Whether the renderer drew the frame before the one at hand: its
        // histories and its own effects are then of this moment.
        let mut drawing = false;
        let mut done = skipped;
        // Every frame from the start, so a range or a resumed run simulates
        // what a whole run does.
        for frame in 0..range.end {
            if self.game.control().quit_requested() {
                return Err("the game asked to quit".into());
            }
            let time = self.job.frame_rate.time_of(frame);
            let wanted = frame >= range.start && !files.is_finished(frame);
            let shot = self.advance(time)?;
            if !wanted {
                drawing = false;
                // The pose is taken all the same (a driver sees every time),
                // and the next drawn frame warms up for itself.
                continue;
            }
            let shot = shot.ok_or_else(|| {
                format!("frame {frame}: the level has no camera and the driver names none")
            })?;
            let warmup = if !drawing {
                phase("warming up");
                self.job.warmup_frames
            } else if shot.cut {
                self.job.cut_warmup_frames
            } else {
                0
            };
            for _ in 0..warmup {
                // The game stands still; the renderer's own effects and
                // histories run up.
                self.draw(&shot.camera, step)?;
            }
            let pixels = self.draw_final(frame, &shot, warmup > 0, step)?;
            files.write_png(frame, &pixels)?;
            drawing = true;
            done += 1;
            say(Progress::Frame { frame, done, total });
        }
        Ok(())
    }

    /// Tick the game to `time` and pose it there.
    fn advance(&mut self, time: f64) -> Result<Option<Shot>, String> {
        if time > self.time {
            self.game.tick_by(Duration::from_secs_f64(time - self.time));
            self.time = time;
        }
        self.pose(time)
    }

    fn pose(&mut self, time: f64) -> Result<Option<Shot>, String> {
        let Pose { camera, cut } = self
            .driver
            .pose(&mut self.game.scene_store.write_traced().world, time)
            .map_err(|e| format!("the driver failed at {time:.3} s: {e}"))?;
        // A pose may spawn and change things the scene's plugins build from.
        crate::standalone::step_scene(&self.game);
        let target = camera.or_else(|| self.game.view_targets().local());
        let Some(camera) = select_world_camera(&self.game.scene_store.read_traced(), target) else {
            return Ok(None);
        };
        let cut = cut || (self.camera.is_some() && self.camera != camera.identity);
        self.camera = camera.identity;
        let source = StreamingSource::at(camera.position.to_array());
        let store = self.game.scene_store.read_traced();
        match self.viewer {
            Some(id) if sources::set(&store.world, id, source) => {}
            // None yet, or a level change took it.
            _ => self.viewer = Some(sources::add(&store.world, source)),
        }
        drop(store);
        Ok(Some(Shot { camera, cut }))
    }

    /// Draw one frame, the renderer's clock and filters `seconds` on.
    fn draw(&mut self, camera: &RenderCamera, seconds: f64) -> Result<(), String> {
        self.renderer.follow_level_pipeline();
        let renderer = &mut self.renderer.renderer;
        renderer.set_frame_clock_delta(Some(seconds as f32));
        // The filters need a time above zero even while the clock stands.
        renderer.set_frame_delta_override(Some(self.job.frame_rate.frame_seconds() as f32));
        let aspect = self.job.width as f32 / self.job.height as f32;
        let turn = self.renderer.begin_frame();
        let frame = self.renderer.prepare_frame(
            &camera.frame_view(aspect),
            [self.job.width, self.job.height],
        );
        drop(turn);
        self.renderer
            .render(frame, &self.view)
            .map_err(|e| format!("the renderer failed: {e:?}"))?;
        self.wait_for_gpu()
    }

    fn wait_for_gpu(&self) -> Result<(), String> {
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map(drop)
            .map_err(|e| format!("the GPU stopped answering: {e}"))
    }

    /// What still keeps the last drawn frame from being final.
    fn pending(&self, area: bool) -> Result<Option<String>, String> {
        let (status, _) = self.renderer.health();
        if let helio::PipelineStatus::Invalid { id, reason, .. } = &status {
            return Err(format!(
                "the render pipeline `{id}` did not build: {reason}"
            ));
        }
        if matches!(status, helio::PipelineStatus::None) {
            return Err("the level has no render pipeline (World Settings)".into());
        }
        if !status.is_ready() {
            return Ok(Some("the render pipeline is building".into()));
        }
        let compiling = helio_core::compile::in_flight();
        if compiling > 0 {
            return Ok(Some(format!("{compiling} shader compiles in flight")));
        }
        let store = self.game.scene_store.read_traced();
        if area {
            if let Some(AreaState::Loading { left }) =
                self.viewer.map(|id| sources::area_state(&store.world, id))
            {
                return Ok(Some(format!("{left} level cells still streaming in")));
            }
        }
        if store.world.asset_work_pending() {
            return Ok(Some("assets are loading".into()));
        }
        drop(store);
        Ok(self
            .renderer
            .needs_frame()
            .then(|| "the renderer or the scene is still settling".into()))
    }

    /// Draw the shot until it has everything it shows, and read it back.
    /// `jumped`: the camera has just arrived, so the level around it may
    /// still have to stream in.
    fn draw_final(
        &mut self,
        frame: u64,
        shot: &Shot,
        jumped: bool,
        step: f64,
    ) -> Result<Vec<u8>, String> {
        let started = Instant::now();
        let timeout = Duration::from_secs_f32(self.job.settle_timeout_seconds);
        // The first drawing moves the renderer's clock on; further ones of the
        // same moment do not.
        let mut seconds = step;
        // A frame nothing held back is kept as drawn (it has its motion).
        // One that had to wait is drawn until it stays complete, since what
        // the GPU asks for comes back a frame or two later.
        let mut needed = 1;
        let mut complete = 0;
        loop {
            let compiles = helio_core::compile::started();
            crate::standalone::step_scene(&self.game);
            self.draw(&shot.camera, seconds)?;
            seconds = 0.0;
            let pending = match self.pending(jumped)? {
                Some(reason) => Some(reason),
                None => (helio_core::compile::started() != compiles)
                    .then(|| "shaders were asked for".into()),
            };
            match pending {
                None => {
                    complete += 1;
                    if complete >= needed {
                        break;
                    }
                }
                Some(reason) => {
                    complete = 0;
                    needed = 3;
                    if started.elapsed() > timeout {
                        return Err(format!(
                            "frame {frame} was not final after {:.0} s: {reason}",
                            self.job.settle_timeout_seconds
                        ));
                    }
                    if jumped {
                        // Streaming is the tick's: one of no time, then the
                        // pose again over what came in.
                        self.game.tick_by(Duration::ZERO);
                        self.pose(self.time)?;
                    }
                    // For the loader threads.
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        }
        self.read_picture()
    }

    fn read_picture(&mut self) -> Result<Vec<u8>, String> {
        self.readback.copy(&self.device, &self.queue, &self.picture);
        self.wait_for_gpu()?;
        match self.readback.take() {
            TextureCopy::Ready(pixels) => Ok(pixels),
            _ => Err("the frame could not be read back from the GPU".into()),
        }
    }

    fn end(mut self) {
        self.driver
            .finish(&mut self.game.scene_store.write_traced().world);
        drop(self.renderer);
        self.game.end_session();
    }
}

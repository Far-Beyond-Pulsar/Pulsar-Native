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
//! A job with `samples` above 1 ticks to each moment the shutter is open
//! and draws it, jittered; the render graph's accumulation node averages them
//! in linear HDR before the tone map. Moments of another shot are left out.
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
use pulsar_movie::video::Video;
use pulsar_movie::{ImageSequence, Listener, MovieDriver, MovieJob, MovieSound, Pose, Progress};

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
    // Before the first tick: what is mixed starts at time 0.
    let sound = job
        .audio
        .then(pulsar_movie::sound::create)
        .transpose()?
        .map(|mut sound| {
            sound.prepare(&mut game.scene_store.write_traced().world);
            sound
        });
    if Video::of(&job).next().is_some() {
        pulsar_movie::video::find_encoder()?;
    }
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
    // The sound is mixed by simulating, so it needs the run even when every
    // picture is on disk.
    if skipped < total || job.audio {
        let mut movie = Movie::new(game, driver, &job)?;
        movie.sound = sound;
        movie.render(&files, range.clone(), total, skipped)?;
        if job.audio {
            movie.write_sound(&files, range.clone())?;
        }
        movie.end();
    }
    for video in Video::of(&job) {
        phase("encoding the video");
        pulsar_movie::video::encode(video, &job, &files, range.clone())?;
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
    /// The shots the driver does not tell of, and the one the camera is in.
    shots: engine_backend::scene::Shots,
    shot: u64,
    /// The time the game has been ticked to.
    time: f64,
    /// The driver told of a cut since the last one was handled.
    cut: bool,
    /// The plugin mixing the movie's sound, and what it mixed from time 0.
    sound: Option<Box<dyn MovieSound>>,
    mixed: Vec<[f32; 2]>,
    /// Where the movie is heard from.
    listener: Option<Listener>,
    /// The moment of the last picture kept, and its shot.
    drawn: f64,
    shown: u64,
}

/// What a pose showed.
struct Shot {
    camera: RenderCamera,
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
            shots: Default::default(),
            shot: 0,
            time: 0.0,
            cut: false,
            sound: None,
            mixed: Vec::new(),
            listener: None,
            drawn: 0.0,
            shown: 0,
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
            let times = self.job.sample_times(frame);
            let wanted = frame >= range.start && !files.is_finished(frame);
            if !wanted {
                drawing = false;
                // Every moment is ticked and posed all the same (a driver sees
                // every time, and the game runs as in a whole run), and the
                // next drawn frame warms up for itself.
                for &time in &times {
                    self.advance(time)?;
                }
                continue;
            }
            let shot = self.advance(times[0])?;
            let shot = shot.ok_or_else(|| {
                format!("frame {frame}: the level has no camera and the driver names none")
            })?;
            let cut = std::mem::take(&mut self.cut) || self.shown != self.shot;
            let warmup = if !drawing {
                phase("warming up");
                self.job.warmup_frames
            } else if cut {
                self.job.cut_warmup_frames
            } else {
                0
            };
            self.sample(None);
            for _ in 0..warmup {
                // The game stands still; the renderer's own effects and
                // histories run up.
                self.draw(&shot.camera, step)?;
            }
            // The renderer's clock follows the game's from picture to picture.
            let seconds = if warmup > 0 {
                step
            } else {
                times[0] - self.drawn
            };
            self.draw_frame(frame, &times, shot, warmup > 0, seconds)?;
            self.write(files, frame)?;
            drawing = true;
            done += 1;
            say(Progress::Frame { frame, done, total });
        }
        Ok(())
    }

    /// Draw the frame's moments, the first of which `shot` is posed at.
    fn draw_frame(
        &mut self,
        frame: u64,
        times: &[f64],
        shot: Shot,
        jumped: bool,
        seconds: f64,
    ) -> Result<(), String> {
        let accumulating = times.len() > 1 || self.job.exr;
        let drawn = self.shot;
        self.shown = drawn;
        self.sample(accumulating.then_some(0));
        self.draw_final(frame, &shot, jumped, seconds)?;
        self.converge(&shot)?;
        self.drawn = self.time;
        if accumulating && self.renderer.accumulated_image().is_none() {
            return Err(
                "the level's render pipeline has no Sub-sample Accumulation node, which \
                 `samples` and `exr` need: add it to the pipeline, before Post Process"
                    .into(),
            );
        }
        let mut index = 0;
        // Moments past a cut within the exposure belong to the next shot.
        let mut same_shot = true;
        for &time in &times[1..] {
            let shot = self.advance(time)?;
            same_shot &= !self.cut && self.shot == drawn;
            let Some(shot) = shot.filter(|_| same_shot) else {
                continue;
            };
            index += 1;
            self.sample(Some(index));
            let seconds = time - self.drawn;
            self.draw_final(frame, &shot, false, seconds)?;
            self.converge(&shot)?;
            self.drawn = time;
        }
        Ok(())
    }

    /// Draw the moment further, the game standing still, until the job's
    /// draws are spent.
    fn converge(&mut self, shot: &Shot) -> Result<(), String> {
        if let Some(view) = self.job.debug_view {
            let views = self.renderer.renderer.available_debug_views();
            if !views.iter().any(|known| known.debug_mode == view) {
                return Err(format!(
                    "the level's render pipeline has no debug view {view} (the reference path \
                     tracer's node is in the Deferred pipelines)"
                ));
            }
        }
        for _ in 1..self.job.draws_per_moment {
            self.draw(&shot.camera, 0.0)?;
        }
        Ok(())
    }

    /// The next drawings are sample `sample` of a picture, or ordinary ones.
    fn sample(&mut self, sample: Option<u32>) {
        self.renderer.set_accumulation(sample);
        let jitter = sample
            .filter(|_| self.job.samples > 1)
            .map(|index| [halton(index + 1, 2) - 0.5, halton(index + 1, 3) - 0.5]);
        self.renderer.renderer.set_camera_jitter_override(jitter);
    }

    /// Mix to the end of the last frame and write `<name>.wav` beside the
    /// frames.
    fn write_sound(
        &mut self,
        files: &ImageSequence,
        range: std::ops::Range<u64>,
    ) -> Result<(), String> {
        let rate = self.job.frame_rate;
        let (from, to) = (rate.time_of(range.start), rate.time_of(range.end));
        self.advance(to)?;
        let path = files.folder().join(format!("{}.wav", self.job.name));
        files.check_room((to - from) as u64 * 192_000 + 44)?;
        pulsar_movie::sound::write_wav(&path, &self.mixed, from, to)
    }

    /// Read back the finished picture and write the frame's files.
    fn write(&mut self, files: &ImageSequence, frame: u64) -> Result<(), String> {
        if self.job.exr {
            let linear = self
                .renderer
                .accumulated_image()
                .ok_or("the accumulated picture is gone")?;
            let size = (linear.width(), linear.height());
            let readback =
                TextureReadback::with_texel_bytes(&self.device, "Movie linear frame", size, 16);
            let pixels = self.read(&readback, &linear)?;
            files.write_exr(frame, size.0, size.1, &pixels)?;
        }
        // The PNG last: a frame with one is finished.
        let mut pixels = self.read(&self.readback, &self.picture)?;
        if self.job.background.is_some() {
            pulsar_movie::alpha::unmultiply(&mut pixels);
        }
        files.write_png(frame, &pixels)
    }

    /// Tick the game to `time` and pose it there.
    fn advance(&mut self, time: f64) -> Result<Option<Shot>, String> {
        if time > self.time {
            if let Some(sound) = &mut self.sound {
                let mut scene = self.game.scene_store.write_traced();
                sound.advance_to(&mut scene.world, time, self.listener);
            }
            self.game.tick_by(Duration::from_secs_f64(time - self.time));
            self.time = time;
            if let Some(sound) = &mut self.sound {
                let mut scene = self.game.scene_store.write_traced();
                sound.take(&mut scene.world, &mut self.mixed);
            }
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
        let view = match camera {
            Some(camera) => Some(camera).into(),
            None => self.game.view_targets().local_view(),
        };
        let Some(camera) = select_world_camera(&self.game.scene_store.read_traced(), view) else {
            return Ok(None);
        };
        self.cut |= cut;
        self.shot = self
            .shots
            .follow(camera.identity, !camera.blend.is_empty(), camera.cuts);
        self.listener = Some(Listener {
            position: camera.position.to_array(),
            forward: camera.forward.to_array(),
            up: camera.up.to_array(),
        });
        let source = StreamingSource::at(camera.position.to_array());
        let store = self.game.scene_store.read_traced();
        match self.viewer {
            Some(id) if sources::set(&store.world, id, source) => {}
            // None yet, or a level change took it.
            _ => self.viewer = Some(sources::add(&store.world, source)),
        }
        drop(store);
        Ok(Some(Shot { camera }))
    }

    /// Draw one frame, the renderer's clock and filters `seconds` on.
    fn draw(&mut self, camera: &RenderCamera, seconds: f64) -> Result<(), String> {
        self.renderer.follow_level_pipeline();
        let renderer = &mut self.renderer.renderer;
        if let Some(view) = self.job.debug_view {
            renderer.set_debug_mode(view);
        }
        renderer.set_frame_clock_delta(Some(seconds as f32));
        // The filters need a time above zero even while the clock stands.
        let sample_seconds = self.job.frame_rate.frame_seconds() / f64::from(self.job.samples);
        renderer.set_frame_delta_override(Some(sample_seconds as f32));
        let aspect = self.job.width as f32 / self.job.height as f32;
        if let Some(background) = self.job.background {
            renderer.set_clear_color(pulsar_movie::alpha::multiplied(background));
        }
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

    /// Draw the shot until it has everything it shows.
    /// `jumped`: the camera has just arrived, so the level around it may
    /// still have to stream in.
    fn draw_final(
        &mut self,
        frame: u64,
        shot: &Shot,
        jumped: bool,
        step: f64,
    ) -> Result<(), String> {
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
        Ok(())
    }

    fn read(&self, readback: &TextureReadback, texture: &wgpu::Texture) -> Result<Vec<u8>, String> {
        readback.copy(&self.device, &self.queue, texture);
        self.wait_for_gpu()?;
        match readback.take() {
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

/// Term `index` of the Halton sequence of `base`, in `0..1`.
fn halton(mut index: u32, base: u32) -> f32 {
    let (mut result, mut fraction) = (0.0, 1.0);
    while index > 0 {
        fraction /= base as f32;
        result += fraction * (index % base) as f32;
        index /= base;
    }
    result
}

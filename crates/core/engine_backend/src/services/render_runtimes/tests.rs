//! Tests for the runtime lifecycle, update modes, driven runtimes and the
//! scheduler drawing an offscreen output.
use super::*;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::services::gpu_renderer::GpuRendererBuilder;

fn description(label: &str, mode: UpdateMode) -> RuntimeDescription {
    RuntimeDescription {
        label: label.into(),
        origin: pulsar_plugins::engine_origin!(),
        scene_label: "test".into(),
        priority: 0,
        mode,
    }
}

fn renderer() -> SharedRenderer {
    Arc::new(Mutex::new(GpuRendererBuilder::new(1, 1).build()))
}

/// A test's runtime that draws on the GPU. Dropping it waits until its renderer
/// is freed: the scheduler does that, and a test program that ends meanwhile
/// unloads the graphics driver under it.
struct Drawing(Option<RuntimeHandle>);

fn draw_with<R: RuntimeRenderer>(
    label: &str,
    mode: UpdateMode,
    renderer: Arc<Mutex<R>>,
) -> Drawing {
    Drawing(Some(global().create(description(label, mode), renderer)))
}

impl std::ops::Deref for Drawing {
    type Target = RuntimeHandle;

    fn deref(&self) -> &RuntimeHandle {
        self.0.as_ref().expect("held until dropped")
    }
}

impl Drop for Drawing {
    fn drop(&mut self) {
        let renderer = self.renderer().clone();
        self.0 = None;
        if !std::thread::panicking() {
            eventually("its renderer is freed", || {
                let retired = global().retired.lock();
                !retired.iter().any(|held| Arc::ptr_eq(held, &renderer))
            });
        }
    }
}

fn task_of(label: &str) -> Option<editor_task_queue::TaskSnapshot> {
    let title = format!("Helio runtime: {label}");
    editor_task_queue::global()
        .snapshots()
        .into_iter()
        .find(|task| task.title == title)
}

#[test]
fn a_runtime_is_a_task_listed_with_its_details_until_its_last_handle_drops() {
    let label = "unit: lifecycle";
    let handle = global().create(description(label, UpdateMode::WhenVisible), renderer());
    assert!(global().list().iter().any(|(id, _, _)| *id == handle.id()));
    // No output yet: it waits to start, and its task says so (idle).
    assert_eq!(handle.state(), RuntimeState::Starting);
    let task = task_of(label).expect("the runtime's task");
    assert_eq!(task.category, RUNTIME_CATEGORY);
    assert!(task.idle);
    let details: Vec<&str> = task.details.iter().map(|(k, _)| k.as_str()).collect();
    for key in ["Owner", "Scene", "Size", "Mode", "State"] {
        assert!(details.contains(&key), "{key} in {details:?}");
    }
    assert!(task.details.contains(&("Size".into(), "no output".into())));

    let clone = handle.clone();
    let id = handle.id();
    drop(handle);
    assert!(global().list().iter().any(|(listed, _, _)| *listed == id));
    drop(clone);
    assert!(!global().list().iter().any(|(listed, _, _)| *listed == id));
    assert!(task_of(label).unwrap().status.is_finished());
}

#[test]
fn update_modes_decide_whether_a_runtime_wants_frames() {
    let handle = global().create(
        description("unit: modes", UpdateMode::WhenVisible),
        renderer(),
    );
    let runtime = &handle.runtime;
    assert!(runtime.wants_frames(), "shown by default");
    handle.set_visible(false);
    assert!(!runtime.wants_frames(), "hidden");
    handle.set_mode(UpdateMode::Always);
    assert!(runtime.wants_frames(), "always, hidden or not");
    handle.set_mode(UpdateMode::OnDemand(0));
    assert!(!runtime.wants_frames());
    handle.request_frames(2);
    assert!(runtime.wants_frames());
    handle.set_mode(UpdateMode::OnDemand(0));
    for _ in 0..3 {
        handle.want_frame();
    }
    let owed = runtime.demanded.load(std::sync::atomic::Ordering::Acquire);
    assert_eq!(owed, 1, "asking again does not queue another frame");
    handle.set_mode(UpdateMode::Disabled);
    assert!(!runtime.wants_frames());
}

#[test]
fn a_paused_driven_runtime_draws_nothing() {
    let runtime = DrivenRuntime::register(description("unit: driven", UpdateMode::Always));
    {
        let _frame = runtime.begin_frame().expect("running");
    }
    runtime.pause();
    assert!(runtime.begin_frame().is_none());
    runtime.resume();
    assert!(runtime.begin_frame().is_some());
    let task = task_of("unit: driven").expect("its task");
    assert!(task.beats >= 1, "a frame is a heartbeat");
}

/// A renderer that is not a `GpuRenderer`, as a game in the editor is.
#[derive(Default)]
struct Counting(Arc<std::sync::atomic::AtomicU32>);

impl RuntimeRenderer for Counting {
    fn render_frame_to_surface(
        &mut self,
        _device: &wgpu::Device,
        queue: &wgpu::Queue,
        _view: &wgpu::TextureView,
        _width: u32,
        _height: u32,
        _format: wgpu::TextureFormat,
    ) -> Option<wgpu::SubmissionIndex> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        queue.submit(std::iter::empty::<wgpu::CommandBuffer>())
    }
}

#[test]
fn an_on_demand_runtime_draws_its_own_renderer_once_for_each_request() {
    let Some(output) = OffscreenTarget::new(32, 32) else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: render runtimes");
        return;
    };
    let renderer = Counting::default();
    let drawn = renderer.0.clone();
    let count = move || drawn.load(std::sync::atomic::Ordering::Acquire);
    let handle = draw_with(
        "unit: custom renderer",
        UpdateMode::OnDemand(0),
        Arc::new(Mutex::new(renderer)),
    );
    handle.set_output(Arc::new(output));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(count(), 0, "nothing was asked for");
    for frame in 1..=3 {
        handle.request_frames(1);
        eventually("the requested frame", || count() >= frame);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(count(), frame, "one frame for one request");
    }
}

/// Nothing else may be polling the device: an owed frame must not wait on a
/// consumer that never takes the last one.
#[test]
fn an_offscreen_output_is_ready_again_without_its_frame_being_taken() {
    let Some(output) = OffscreenTarget::new(32, 32) else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: render runtimes");
        return;
    };
    let queue = output.queue();
    assert!(output.draw(&mut |_, _, _| { queue.submit(std::iter::empty::<wgpu::CommandBuffer>()) }));
    eventually("ready again", || output.ready());
}

/// A renderer whose first frame waits for the test, as a slow frame is still
/// drawing when the game ticks again.
struct HeldFirstFrame {
    drawn: Arc<std::sync::atomic::AtomicU32>,
    drawing: std::sync::mpsc::Sender<()>,
    go_on: std::sync::mpsc::Receiver<()>,
}

impl RuntimeRenderer for HeldFirstFrame {
    fn render_frame_to_surface(
        &mut self,
        _device: &wgpu::Device,
        queue: &wgpu::Queue,
        _view: &wgpu::TextureView,
        _width: u32,
        _height: u32,
        _format: wgpu::TextureFormat,
    ) -> Option<wgpu::SubmissionIndex> {
        if self.drawn.fetch_add(1, std::sync::atomic::Ordering::AcqRel) == 0 {
            let _ = self.drawing.send(());
            let _ = self.go_on.recv_timeout(Duration::from_secs(60));
        }
        queue.submit(std::iter::empty::<wgpu::CommandBuffer>())
    }
}

#[test]
fn a_frame_wanted_while_one_is_drawing_is_drawn_after_it() {
    let Some(output) = OffscreenTarget::new(32, 32) else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: render runtimes");
        return;
    };
    let drawn = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let (drawing, is_drawing) = std::sync::mpsc::channel();
    let (go_on, wait) = std::sync::mpsc::channel();
    let handle = draw_with(
        "unit: wanted mid-frame",
        UpdateMode::OnDemand(0),
        Arc::new(Mutex::new(HeldFirstFrame {
            drawn: drawn.clone(),
            drawing,
            go_on: wait,
        })),
    );
    handle.set_output(Arc::new(output));
    handle.want_frame();
    is_drawing
        .recv_timeout(Duration::from_secs(60))
        .expect("the first frame starts");
    handle.want_frame();
    go_on.send(()).expect("the frame is waiting");
    let count = || drawn.load(std::sync::atomic::Ordering::Acquire);
    eventually("the frame wanted meanwhile", || count() >= 2);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(count(), 2, "one more frame, not a stream of them");
}

/// An output whose first frame panics, as drawing on a dying GPU can.
struct PanicsOnce {
    inner: OffscreenTarget,
    panicked: std::sync::atomic::AtomicBool,
    message: String,
}

impl FrameTarget for PanicsOnce {
    fn device(&self) -> wgpu::Device {
        self.inner.device()
    }
    fn queue(&self) -> wgpu::Queue {
        self.inner.queue()
    }
    fn format(&self) -> wgpu::TextureFormat {
        self.inner.format()
    }
    fn size(&self) -> (u32, u32) {
        self.inner.size()
    }
    fn is_lost(&self) -> bool {
        false
    }
    fn ready(&self) -> bool {
        true
    }
    fn frame_interval(&self) -> Duration {
        self.inner.frame_interval()
    }
    fn draw(
        &self,
        draw: &mut dyn FnMut(&wgpu::TextureView, u32, u32) -> Option<wgpu::SubmissionIndex>,
    ) -> bool {
        if !self
            .panicked
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            panic!("{}", self.message);
        }
        self.inner.draw(draw)
    }
}

#[test]
fn a_panicking_frame_fails_its_runtime_and_a_new_output_draws_again() {
    let (Some(first), Some(second)) = (OffscreenTarget::new(32, 32), OffscreenTarget::new(32, 32))
    else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: render runtimes");
        return;
    };
    let first = Arc::new(PanicsOnce {
        inner: first,
        panicked: Default::default(),
        message: "the output died while drawing".into(),
    });
    let handle = draw_with("unit: panic", UpdateMode::Always, renderer());
    handle.set_output(first);
    let deadline = Instant::now() + Duration::from_secs(120);
    while !matches!(handle.state(), RuntimeState::Failed(_)) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        matches!(handle.state(), RuntimeState::Failed(_)),
        "{:?}",
        handle.state()
    );
    // The owner can still use its renderer.
    assert!(handle.renderer().lock().is_ok());

    // Pausing does not hide the failure from an owner that looks later.
    handle.pause();
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        matches!(handle.state(), RuntimeState::Failed(_)),
        "{:?}",
        handle.state()
    );
    handle.resume();

    // The same scheduler thread draws the runtime on a new output.
    let drawn = handle.frames();
    handle.set_output(Arc::new(second));
    let deadline = Instant::now() + Duration::from_secs(120);
    while handle.frames() == drawn && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(handle.frames() > drawn, "{:?}", handle.state());
}

/// Video memory running out mid-frame is said plainly, and the runtime then
/// waits for a new output rather than trying again on the same one.
#[test]
fn running_out_of_video_memory_fails_once_and_says_so() {
    use crate::services::device_loss::OUT_OF_GPU_MEMORY;
    let Some(target) = OffscreenTarget::new(32, 32) else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: render runtimes");
        return;
    };
    let error = wgpu::Error::OutOfMemory {
        source: "a texture".into(),
    };
    let target = Arc::new(PanicsOnce {
        inner: target,
        panicked: Default::default(),
        message: format!("wgpu error: {error}"),
    });
    let handle = draw_with("unit: out of memory", UpdateMode::Always, renderer());
    handle.set_output(target);
    let deadline = Instant::now() + Duration::from_secs(120);
    while !matches!(handle.state(), RuntimeState::Failed(_)) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let said = |state: RuntimeState| matches!(state, RuntimeState::Failed(why) if why == OUT_OF_GPU_MEMORY);
    assert!(said(handle.state()), "{:?}", handle.state());
    // The output would draw now, so a retry would show as a frame.
    let drawn = handle.frames();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(handle.frames(), drawn, "it tried again");
    assert!(said(handle.state()), "{:?}", handle.state());
    assert!(handle.renderer().lock().is_ok());
}

/// The next frame `target` reads back that `wanted` accepts, showing
/// `picture` as a headset session does while waiting.
fn frame_like(
    target: &OffscreenTarget,
    claim: &HeadsetClaim,
    picture: &Picture,
    wanted: impl Fn(&[u8]) -> bool,
) -> bool {
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        claim.show(picture.clone());
        if target.take_image().is_some_and(|image| wanted(&image)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

#[test]
fn a_headsets_viewport_shows_its_picture_and_the_others_wait() {
    let (Some(shown), Some(other)) = (OffscreenTarget::new(32, 32), OffscreenTarget::new(32, 32))
    else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: render runtimes");
        return;
    };
    let (shown, other) = (Arc::new(shown), Arc::new(other));
    let watched = renderer();
    let viewport = draw_with("unit: vr viewport", UpdateMode::Always, watched.clone());
    let split = draw_with("unit: vr other", UpdateMode::Always, renderer());
    viewport.set_output(shown.clone());
    split.set_output(other.clone());
    let wait_until = |what: &str, done: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(120);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait_until("both draw", &|| viewport.frames() > 0 && split.frames() > 0);

    // A red eye.
    let (device, queue) = (shown.device(), shown.queue());
    let size = wgpu::Extent3d {
        width: 4,
        height: 4,
        depth_or_array_layers: 1,
    };
    let eye = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("a red eye"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    queue.write_texture(
        eye.as_image_copy(),
        &[255, 0, 0, 255].repeat(16),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(16),
            rows_per_image: Some(4),
        },
        size,
    );
    let picture = Picture {
        view: eye.create_view(&Default::default()),
        size: [4, 4],
    };
    let claim = global().claim_for_headset(&watched);
    // Whichever of red and blue the target stores first, one is full and the
    // other and green empty.
    let red = |image: &[u8]| {
        image
            .chunks(4)
            .all(|p| p[1] == 0 && p[0].max(p[2]) == 255 && p[0].min(p[2]) == 0)
    };
    assert!(
        frame_like(&shown, &claim, &picture, red),
        "the viewport shows the eye"
    );
    // The other waits: no frame of its own while the headset keeps drawing.
    claim.show(picture.clone());
    std::thread::sleep(Duration::from_millis(150));
    let waiting = split.frames();
    let mirrored = viewport.frames();
    for _ in 0..40 {
        claim.show(picture.clone());
        // It has a reason to draw, and still must not.
        split.reset_history();
        // Offscreen outputs wait for their frame to be taken.
        let _ = (shown.take_image(), other.take_image());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(split.frames(), waiting, "the other viewport drew");
    assert!(viewport.frames() > mirrored, "the mirror stopped");

    // The session ends: both draw again.
    drop(claim);
    let after = viewport.frames();
    wait_until("both draw again", &|| {
        // A viewport with nothing new to show draws nothing: give each a
        // reason.
        split.reset_history();
        viewport.reset_history();
        // Offscreen outputs wait for their frame to be taken.
        let _ = (shown.take_image(), other.take_image());
        split.frames() > waiting && viewport.frames() > after
    });
}

/// An offscreen output whose device can be declared lost.
struct CanBeLost {
    inner: OffscreenTarget,
    lost: std::sync::atomic::AtomicBool,
}

impl FrameTarget for CanBeLost {
    fn device(&self) -> wgpu::Device {
        self.inner.device()
    }
    fn queue(&self) -> wgpu::Queue {
        self.inner.queue()
    }
    fn format(&self) -> wgpu::TextureFormat {
        self.inner.format()
    }
    fn size(&self) -> (u32, u32) {
        self.inner.size()
    }
    fn is_lost(&self) -> bool {
        self.lost.load(std::sync::atomic::Ordering::Acquire)
    }
    fn ready(&self) -> bool {
        self.inner.ready()
    }
    fn frame_interval(&self) -> Duration {
        self.inner.frame_interval()
    }
    fn draw(
        &self,
        draw: &mut dyn FnMut(&wgpu::TextureView, u32, u32) -> Option<wgpu::SubmissionIndex>,
    ) -> bool {
        self.inner.draw(draw)
    }
}

fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(120);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn is_built(renderer: &AnyRenderer) -> bool {
    renderer
        .lock()
        .is_ok_and(|renderer| renderer.is_initialized())
}

/// A closed viewport's runtime is destroyed while views may still hold its
/// renderer: its GPU resources go anyway.
#[test]
fn a_destroyed_runtime_frees_its_renderer_even_while_it_is_still_held() {
    let Some(target) = OffscreenTarget::new(32, 32) else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: render runtimes");
        return;
    };
    let target = Arc::new(target);
    let handle = draw_with("unit: closed viewport", UpdateMode::Always, renderer());
    handle.set_output(target.clone());
    eventually("it draws", || handle.frames() > 0);
    // As a view that outlives its tab would.
    let lingering = handle.renderer().clone();
    assert!(is_built(&lingering));
    drop(handle);
    eventually("its GPU resources are freed", || !is_built(&lingering));
}

/// A lost device is let go of at once, drawn or not: the renderer is freed and
/// the dead output dropped.
#[test]
fn a_lost_output_frees_the_renderer_and_is_let_go() {
    let (Some(first), Some(second)) = (OffscreenTarget::new(32, 32), OffscreenTarget::new(32, 32))
    else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: render runtimes");
        return;
    };
    let first = Arc::new(CanBeLost {
        inner: first,
        lost: Default::default(),
    });
    let handle = draw_with("unit: lost and freed", UpdateMode::Always, renderer());
    handle.set_output(first.clone());
    eventually("it draws", || handle.frames() > 0);
    // Hidden: it draws no more, and must still let go.
    handle.set_visible(false);
    handle.set_mode(UpdateMode::WhenVisible);
    first.lost.store(true, std::sync::atomic::Ordering::Release);
    global().wake();
    eventually("the renderer is freed and the output dropped", || {
        handle.state() == RuntimeState::Lost
            && !is_built(handle.renderer())
            && Arc::strong_count(&first) == 1
    });
    // A replacement draws again.
    let drawn = handle.frames();
    handle.set_mode(UpdateMode::Always);
    handle.set_output(Arc::new(second));
    eventually("it draws on the replacement", || handle.frames() > drawn);
}

/// After a lost GPU the window offers its new lock; work gated by the engine
/// has to take that one.
#[test]
fn the_latest_submit_gate_is_the_one_used() {
    let used = Arc::new(Mutex::new(Vec::new()));
    for name in ["the first window's", "the replacement's"] {
        let used = used.clone();
        global().offer_submit_gate(Arc::new(move |_, work| {
            used.lock().unwrap().push(name);
            work();
        }));
    }
    let mut ran = false;
    global().submit_gate()(true, &mut || ran = true);
    assert!(ran);
    assert_eq!(*used.lock().unwrap(), ["the replacement's"]);
}

/// The scheduler draws an offscreen runtime on the engine's device and its
/// readback arrives without blocking; stopping frees the renderer and
/// resuming builds it again.
#[test]
fn the_scheduler_draws_an_offscreen_runtime_and_stop_frees_its_renderer() {
    let Some(target) = OffscreenTarget::new(32, 32) else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: render runtimes");
        return;
    };
    let target = Arc::new(target);
    let handle = draw_with("unit: offscreen", UpdateMode::Always, renderer());
    handle.set_output(target.clone());
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut image = None;
    while image.is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        image = target.take_image();
    }
    let image = image.expect("a frame was drawn and read back");
    assert_eq!(image.len(), 32 * 32 * 4);
    assert_eq!(handle.state(), RuntimeState::Running);

    handle.stop();
    let deadline = Instant::now() + Duration::from_secs(10);
    while handle.state() != RuntimeState::Stopped && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(handle.state(), RuntimeState::Stopped);
    assert!(!handle.renderer().lock().unwrap().is_initialized());

    let drawn = handle.frames();
    handle.resume();
    let deadline = Instant::now() + Duration::from_secs(120);
    while handle.frames() == drawn && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(handle.frames() > drawn, "resumed: built again and drawing");
}

/// The policy's first row, through the scheduler: a hidden tab and a minimized
/// window draw nothing, and draw again when shown.
#[test]
fn a_hidden_or_minimized_runtime_draws_nothing_until_shown() {
    let Some(target) = OffscreenTarget::new(32, 32) else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: render runtimes");
        return;
    };
    let target = Arc::new(target);
    let handle = draw_with("unit: asleep", UpdateMode::WhenVisible, renderer());
    handle.set_output(target.clone());
    eventually("it draws", || handle.frames() > 0);
    // Takes the last frame (an output holding one draws nothing anyway) and
    // gives the renderer a reason to draw.
    let poke = || {
        let _ = target.take_image();
        handle.reset_history();
    };
    let minimized = Presence {
        focused: false,
        minimized: true,
    };
    let sleeps: [(&dyn Fn(), &dyn Fn()); 2] = [
        (&|| handle.set_visible(false), &|| handle.set_visible(true)),
        (&|| handle.set_presence(minimized), &|| {
            handle.set_presence(Presence::default())
        }),
    ];
    for (sleep, wake) in sleeps {
        sleep();
        // A frame under way may still land.
        std::thread::sleep(Duration::from_millis(200));
        let drawn = handle.frames();
        for _ in 0..30 {
            poke();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(handle.frames(), drawn, "it drew while asleep");
        wake();
        eventually("it draws again", || {
            poke();
            handle.frames() > drawn
        });
    }
}

#[test]
fn performance_is_read_while_the_renderer_is_drawing() {
    let shared = renderer();
    let handle = global().create(
        description("unit: performance", UpdateMode::WhenVisible),
        Arc::clone(&shared),
    );
    let read = || {
        global()
            .performance(Duration::from_millis(1))
            .into_iter()
            .find(|runtime| runtime.id == handle.id())
            .expect("the runtime is listed")
    };
    assert_eq!(read().fps, None, "it has drawn nothing yet");
    let drawing = shared.lock().unwrap();
    // What its first frame does.
    handle.runtime.stats.get_or_init(|| drawing.stats_feed());
    assert_eq!(read().fps, Some(0.0));
}

/// Outputs and runtimes come and go, as viewports and windows do. Each new
/// output is drawn, though nothing in the scene changed, and another runtime
/// keeps its renderer and its task.
#[test]
fn making_and_destroying_surfaces_draws_each_and_leaves_the_others_alone() {
    let Some(beside) = OffscreenTarget::new(32, 32) else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: render runtimes");
        return;
    };
    let neighbour = draw_with("unit: neighbour", UpdateMode::Always, renderer());
    neighbour.set_output(Arc::new(beside));
    eventually("the neighbour draws", || neighbour.frames() > 0);
    let task = task_of("unit: neighbour").expect("its task").id;

    let reused = draw_with("unit: reused", UpdateMode::Always, renderer());
    for _ in 0..5 {
        let output = Arc::new(OffscreenTarget::new(32, 32).expect("an adapter"));
        let drawn = reused.frames();
        reused.set_output(output);
        eventually("the new output is drawn", || reused.frames() > drawn);

        let second = Arc::new(OffscreenTarget::new(32, 32).expect("an adapter"));
        let short_lived = draw_with("unit: short lived", UpdateMode::Always, renderer());
        short_lived.set_output(second);
        eventually("the new runtime draws", || short_lived.frames() > 0);
        drop(short_lived);
        assert!(is_built(reused.renderer()));
        assert!(is_built(neighbour.renderer()));
    }

    assert_eq!(neighbour.state(), RuntimeState::Running);
    assert_eq!(task_of("unit: neighbour").expect("its task").id, task);
}

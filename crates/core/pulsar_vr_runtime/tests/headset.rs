//! Against a real headset, so ignored unless asked for:
//!
//! ```text
//! cargo test --release -p pulsar_vr_runtime -p scenedb_impl -p profiling_impl --all-targets
//! cargo test --release -p pulsar_vr_runtime -p scenedb_impl -p profiling_impl \
//!     --test headset -- --ignored --nocapture
//! ```
//!
//! It needs a running VR runtime with a headset, and shows an empty level in
//! it for a few seconds. It then destroys the GPU and checks that another
//! can be made through OpenXR and a session run on it, as the editor does
//! after a lost one.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine_backend::services::device_loss::DeviceLoss;
use engine_backend::services::gpu_renderer::GpuRendererBuilder;
use pulsar_vr_runtime::{SessionSetup, Status};

/// What the window system asks of the GPU (wgpui's own features, and what it
/// always adds).
fn window_features() -> wgpu::Features {
    wgpu::Features::TEXTURE_BINDING_ARRAY
        | wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING
        | wgpu::Features::PRIMITIVE_INDEX
        | wgpu::Features::INDIRECT_FIRST_INSTANCE
        | wgpu::Features::VERTEX_WRITABLE_STORAGE
        | wgpu::Features::MULTI_DRAW_INDIRECT_COUNT
        | wgpu::Features::TIMESTAMP_QUERY
        | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS
}

fn wait_for(what: &str, within: Duration, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        let status = pulsar_vr_runtime::status();
        assert!(
            !matches!(status, Status::Failed { .. }),
            "waiting for {what}: {status:?}"
        );
        assert!(
            start.elapsed() < within,
            "no {what} after {within:?}: {status:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// As [`wait_for`], where a failed session on the way is expected.
fn wait_for_any(what: &str, within: Duration, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        let status = pulsar_vr_runtime::status();
        assert!(
            start.elapsed() < within,
            "no {what} after {within:?}: {status:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// One test: a process has one connection to the runtime at a time.
#[test]
#[ignore = "needs a VR runtime with a headset"]
fn the_gpu_is_made_through_openxr_and_a_session_runs() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("info,wgpu_hal=warn,wgpu_core=warn,naga=warn")
        .with_test_writer()
        .try_init();
    let factory = pulsar_vr_runtime::gpu_factory(true).expect("a factory with Vulkan");
    let made = factory(window_features()).expect("no VR runtime is running");
    let (_instance, adapter, device, _queue) = made.expect("the GPU through OpenXR");
    // As the window system does: watch the device for its loss.
    let _watched = DeviceLoss::watch(&device);
    println!("adapter: {:?}", adapter.get_info().name);
    println!("status: {:?}", pulsar_vr_runtime::status());
    assert!(matches!(pulsar_vr_runtime::status(), Status::Ready { .. }));

    // Anything wgpu rejects, from either eye, fails the test.
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = errors.clone();
    device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
        seen.lock().unwrap().push(error.to_string());
    }));

    let viewport = Arc::new(Mutex::new(GpuRendererBuilder::new(1, 1).build()));
    pulsar_vr_runtime::start(SessionSetup {
        viewport,
        eye: glam::DVec3::new(0.0, 2.0, 5.0),
        yaw: 0.0,
    })
    .expect("a session starts");

    // The session begins once the runtime is ready; it tracks once the
    // headset knows where it is, which it may not while nobody wears it.
    let start = Instant::now();
    let mut tracked = false;
    while start.elapsed() < Duration::from_secs(20) {
        let status = pulsar_vr_runtime::status();
        assert!(matches!(status, Status::Running { .. }), "{status:?}");
        if pulsar_vr_runtime::tracking().is_some() {
            tracked = true;
            std::thread::sleep(Duration::from_secs(4));
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("status: {:?}", pulsar_vr_runtime::status());
    match pulsar_vr_runtime::tracking() {
        Some(tracking) => println!(
            "head {:?}, hands {:?}",
            tracking.head.position, tracking.hands
        ),
        None => println!("never tracked (is the headset awake?)"),
    }
    println!("tracked: {tracked}");

    pulsar_vr_runtime::stop();
    wait_for("the session to end", Duration::from_secs(10), || {
        matches!(pulsar_vr_runtime::status(), Status::Ready { .. })
    });
    {
        let errors = errors.lock().unwrap();
        assert!(errors.is_empty(), "GPU errors: {errors:#?}");
    }

    // Lose the GPU.
    device.destroy();
    let _ = device.poll(wgpu::PollType::Poll);
    wait_for("the loss to be seen", Duration::from_secs(5), || {
        pulsar_vr_runtime::status() == Status::DeviceLost
    });
    println!("status: {:?}", pulsar_vr_runtime::status());

    // The window asks for another, as at startup.
    let made = factory(window_features()).expect("a replacement is offered");
    let (_instance2, _adapter2, replacement, _queue2) = made.expect("a replacement GPU");
    println!("status: {:?}", pulsar_vr_runtime::status());
    assert!(matches!(pulsar_vr_runtime::status(), Status::Ready { .. }));
    // While it is alive, nothing else gets one made this way.
    let _watched = DeviceLoss::watch(&replacement);
    let seen = errors.clone();
    replacement.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
        seen.lock().unwrap().push(error.to_string());
    }));
    assert!(factory(window_features()).is_none());

    let viewport = Arc::new(Mutex::new(GpuRendererBuilder::new(1, 1).build()));
    pulsar_vr_runtime::start(SessionSetup {
        viewport,
        eye: glam::DVec3::new(0.0, 2.0, 5.0),
        yaw: 0.0,
    })
    .expect("a session starts on the replacement");
    for _ in 0..80 {
        std::thread::sleep(Duration::from_millis(50));
        let status = pulsar_vr_runtime::status();
        assert!(matches!(status, Status::Running { .. }), "{status:?}");
    }
    println!("second session: {:?}", pulsar_vr_runtime::status());
    {
        let errors = errors.lock().unwrap();
        assert!(errors.is_empty(), "GPU errors: {errors:#?}");
    }

    // Lose it with the session running, and ask for another at once, as the
    // window does: the session has to be gone before the next is made.
    replacement.destroy();
    let _ = replacement.poll(wgpu::PollType::Poll);
    wait_for_any("the second loss to be seen", Duration::from_secs(5), || {
        pulsar_vr_runtime::status() == Status::DeviceLost
    });
    let made = factory(window_features()).expect("a second replacement is offered");
    let (_instance3, _adapter3, third, _queue3) = made.expect("a second replacement GPU");
    println!("status: {:?}", pulsar_vr_runtime::status());
    let _watched = DeviceLoss::watch(&third);
    let seen = errors.clone();
    third.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
        seen.lock().unwrap().push(error.to_string());
    }));

    let viewport = Arc::new(Mutex::new(GpuRendererBuilder::new(1, 1).build()));
    pulsar_vr_runtime::start(SessionSetup {
        viewport,
        eye: glam::DVec3::new(0.0, 2.0, 5.0),
        yaw: 0.0,
    })
    .expect("a session starts on the second replacement");
    for _ in 0..60 {
        std::thread::sleep(Duration::from_millis(50));
        let status = pulsar_vr_runtime::status();
        assert!(matches!(status, Status::Running { .. }), "{status:?}");
    }
    println!("third session: {:?}", pulsar_vr_runtime::status());
    pulsar_vr_runtime::stop();
    wait_for("the third session to end", Duration::from_secs(10), || {
        matches!(pulsar_vr_runtime::status(), Status::Ready { .. })
    });
    let errors = errors.lock().unwrap();
    assert!(errors.is_empty(), "GPU errors: {errors:#?}");
}

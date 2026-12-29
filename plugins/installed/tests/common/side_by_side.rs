//! A game that ticks on a thread of its own while frames are drawn, as a game
//! runs, and where in the code the two waited for the scene (each test that
//! measures this includes this file with `#[path]`).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use engine_backend::scene::lock;

pub const SIZE: [u32; 2] = [1920, 1080];
pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// Frames submitted but unfinished at most, as a window's swapchain allows.
const IN_FLIGHT: usize = 2;
/// The game's time from a frame to the next.
pub const STEP: Duration = Duration::from_micros(16_667);

/// The graphics card, with ray queries where `rays` asks for them and it has
/// them. With `FRAMES_CARD=none` it is one that does nothing: what the
/// processor takes by itself, on a machine without a card too. What is copied
/// from one of its buffers to another is copied by the processor, so of two
/// builds compare the difference.
pub fn device(rays: bool) -> Option<(wgpu::Device, wgpu::Queue)> {
    let mut instance = helio_core::wgpu_instance_descriptor();
    let none = std::env::var("FRAMES_CARD").is_ok_and(|card| card.trim() == "none");
    if none {
        instance.backends = wgpu::Backends::NOOP;
        instance.backend_options.noop = wgpu::NoopBackendOptions::enabled();
    }
    let instance = wgpu::Instance::new(instance);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .ok()?;
    let mut usable = helio::usable_adapter_features(&adapter);
    let mut limits = adapter.limits();
    if none {
        // It counts as a software one, whose rays are not used, and its limits
        // have no end, which wgpu makes room for.
        usable |= wgpu::Features::EXPERIMENTAL_RAY_QUERY;
        limits.max_bind_groups = 8;
        limits.max_color_attachments = 8;
        limits.max_vertex_buffers = 16;
        limits.max_vertex_attributes = 32;
    }
    let features = helio::required_wgpu_features_with(usable, rays);
    println!(
        "{}, ray queries: {}",
        adapter.get_info().name,
        features.contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
    );
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        required_limits: helio::required_wgpu_limits(limits),
        experimental_features: helio::required_experimental_features(features),
        ..Default::default()
    }))
    .ok()
}

/// What the frames are drawn into.
pub fn target(device: &wgpu::Device) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("side by side"),
        size: wgpu::Extent3d {
            width: SIZE[0],
            height: SIZE[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

/// The frames the graphics card has not finished.
#[derive(Default)]
pub struct InFlight(VecDeque<wgpu::SubmissionIndex>);

impl InFlight {
    /// Wait until the card is no more frames behind than a window's would be.
    pub fn submitted(&mut self, device: &wgpu::Device, frame: Option<wgpu::SubmissionIndex>) {
        self.0.extend(frame);
        while self.0.len() > IN_FLIGHT {
            device
                .poll(wgpu::PollType::Wait {
                    submission_index: self.0.pop_front(),
                    timeout: Some(Duration::from_secs(20)),
                })
                .expect("the GPU finishes the frame");
        }
    }
}

pub fn quantile(values: &mut [f32], q: f32) -> f32 {
    values.sort_by(f32::total_cmp);
    values[((values.len() - 1) as f32 * q) as usize]
}

pub fn ms(since: Instant) -> f32 {
    since.elapsed().as_secs_f32() * 1e3
}

/// Stop the profiler, and print the longest `count` spans it took in `frames`
/// frames and how often each ran in a frame.
pub fn print_spans(count: usize, frames: usize) {
    let mut spans = std::collections::HashMap::<String, (u64, u64)>::new();
    for event in profiling::collect_events() {
        let (took, times) = spans.entry(event.name).or_default();
        *took += event.duration_ns;
        *times += 1;
    }
    profiling::disable_profiling();
    let mut spans: Vec<_> = spans.into_iter().collect();
    spans.sort_by_key(|(_, (took, _))| std::cmp::Reverse(*took));
    for (name, (took, times)) in spans.iter().take(count) {
        println!(
            "    {:9.3} ms {:8.1} times {name}",
            *took as f64 / 1e6 / frames as f64,
            *times as f64 / frames as f64
        );
    }
}

/// `tick` on a thread of its own, 60 times a second at most, while `draw`
/// draws `measured` frames to settle and as many more. Prints how long a frame
/// and a tick took, where in the code the two waited for the scene, and who
/// held it for writing.
pub fn side_by_side(measured: usize, tick: impl FnMut() + Send, mut draw: impl FnMut()) {
    let done = AtomicBool::new(false);
    let mut tick = tick;
    let (mut frames, mut ticks) = (Vec::new(), Vec::new());
    let mut earlier = Vec::new();
    std::thread::scope(|threads| {
        let ticking = threads.spawn(|| {
            let mut ticks = Vec::new();
            while !done.load(Ordering::Relaxed) {
                let at = Instant::now();
                tick();
                std::thread::sleep(STEP.saturating_sub(at.elapsed()));
                ticks.push(ms(at));
            }
            ticks
        });
        for frame in 0..2 * measured {
            if frame == measured {
                earlier = lock::sites();
            }
            let at = Instant::now();
            draw();
            if frame >= measured {
                frames.push(ms(at));
            }
        }
        done.store(true, Ordering::Relaxed);
        ticks = ticking.join().expect("the game ticks");
    });
    println!(
        "    side by side: a frame every {:.2} ms (95% {:.2}, 99% {:.2}), a tick every {:.2} ms (95% {:.2})",
        quantile(&mut frames, 0.5),
        quantile(&mut frames, 0.95),
        quantile(&mut frames, 0.99),
        quantile(&mut ticks, 0.5),
        quantile(&mut ticks, 0.95),
    );
    let before = |site: &lock::SceneLockSite| {
        let same = |s: &&lock::SceneLockSite| {
            (s.file, s.line, s.write) == (site.file, site.line, site.write)
        };
        earlier.iter().find(same).cloned().unwrap_or_default()
    };
    let mut sites: Vec<_> = (lock::sites().iter())
        .map(|site| site.since(&before(site)))
        .collect();
    let a_frame = |time: Duration| time.as_secs_f64() * 1e3 / measured as f64;
    let often = |times: u64| times as f64 / measured as f64;
    let kind = |site: &lock::SceneLockSite| if site.write { "write" } else { "read" };
    sites.sort_by_key(|site| std::cmp::Reverse(site.wait));
    for site in sites.iter().take(10).filter(|site| site.waits > 0) {
        println!(
            "    {:9.3} ms {:6.2} times a frame waited to {} at {}:{} (for {})",
            a_frame(site.wait),
            often(site.waits),
            kind(site),
            site.file,
            site.line,
            site.blocked_by.as_deref().unwrap_or("a turn"),
        );
    }
    sites.sort_by_key(|site| std::cmp::Reverse(site.hold));
    for site in sites.iter().take(8).filter(|site| site.holds > 0) {
        // It is kept since the program began: loading the level counts too.
        let is_new = site.longest_hold > before(site).longest_hold;
        println!(
            "    {:9.3} ms {:6.2} times a frame held for writing at {}:{} (longest {:.2} ms{})",
            a_frame(site.hold),
            often(site.holds),
            site.file,
            site.line,
            site.longest_hold.as_secs_f64() * 1e3,
            if is_new { "" } else { ", before these frames" },
        );
    }
}

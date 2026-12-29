//! The headset's rendering cost, measured on a real project level without a
//! headset: both eyes drawn through the renderer calls the VR session makes
//! (`pulsar_vr_runtime`'s eyes), at the headset's resolution, along a fixed
//! head-motion path, on a Vulkan device with ray queries as VR uses.
//!
//! Settings are compared in alternating blocks, so drift in the GPU's clocks
//! or temperature falls on all of them alike, and an unchanged baseline run
//! twice gives the noise a difference must exceed. GPU time is the time the
//! eyes' passes cover (not the gaps spent waiting for the CPU), from
//! calibrated timestamps. A still picture of each setting shows what it costs
//! to look at.
//!
//! Not measured: the headset compositor, stream encoding and the editor's own
//! drawing.
//!
//! Ignored: it needs a GPU, a project, and gigabytes of video memory (close
//! the editor first). Settings are changed in memory only; the project's
//! settings files are checked to be unchanged.
//!
//! ```text
//! PULSAR_BENCH_PROJECT=<project dir> \
//! PULSAR_BENCH_CONFIGS="base|reflections_half:gi.reflections=half|base_again" \
//! cargo test --release -p installed_plugins --test gpu_local vr_stereo_bench:: -- --ignored --nocapture
//! ```
//!
//! `PULSAR_BENCH_LEVEL` (default `scene/zeroday.level`), `PULSAR_BENCH_OUT`
//! (default `target/vr_bench/<unix time>`), `PULSAR_BENCH_ROUNDS` (3),
//! `PULSAR_BENCH_FRAMES` (240 measured frames a block),
//! `PULSAR_BENCH_WARMUP` (180 frames after each change),
//! `PULSAR_BENCH_SETTLE_S` (60 seconds while the level's content arrives).
//! A run whose frames lack the scene's passes fails: a loading or status
//! screen is cheap, and its numbers would look like a great speed-up.

// A host of every plugin, as the editor is.
use crate::common::session::session;

use installed_plugins as _;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_backend::scene::{RuntimeLevel, SharedScene};
use engine_backend::services::gpu_renderer::{GpuRenderer, GpuRendererBuilder};
use engine_backend::services::render_runtimes;
use engine_backend::subsystems::render::{EyeView, PipelineBuildMode};
use engine_state::settings::{global_config, NS_PROJECT};
use glam::{DVec3, Quat, Vec3};
use profiling_store::{Progress, Recording, Writer};

/// A Quest 3S eye as Meta's runtime sizes it.
const SIZE: [u32; 2] = [1616, 1648];
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const NEAR: f32 = 0.03;
/// Half the distance between the eyes, metres.
const HALF_IPD: f32 = 0.032;
/// Frames submitted but unfinished at most, as the headset's pipeline allows.
const IN_FLIGHT: usize = 2;
/// Frames drawn at the still pose before its picture.
const STILL_FRAMES: usize = 120;
/// Passes every measured frame of a drawn level has.
const REQUIRED_PASSES: [&str; 2] = ["GBuffer", "DeferredLight"];
/// Past this much private memory the run stops rather than exhaust the machine.
const MEMORY_LIMIT: u64 = 32 << 30;
const EYES: [&str; 2] = ["Left eye", "Right eye"];

struct Config {
    name: String,
    /// (settings owner, key, value)
    overrides: Vec<(String, String, String)>,
}

fn parse_configs(text: &str) -> Vec<Config> {
    text.split('|')
        .filter(|part| !part.trim().is_empty())
        .map(|part| {
            let (name, list) = part.split_once(':').unwrap_or((part, ""));
            let overrides = list
                .split(',')
                .filter(|o| !o.trim().is_empty())
                .map(|o| {
                    let (path, value) = o.split_once('=').expect("override is group.key=value");
                    let (owner, key) = path.split_once('.').expect("override is group.key=value");
                    (owner.trim().into(), key.trim().into(), value.trim().into())
                })
                .collect();
            Config {
                name: name.trim().into(),
                overrides,
            }
        })
        .collect()
}

fn number(name: &str, default: usize) -> usize {
    std::env::var(name).map_or(default, |v| v.parse().expect("a number"))
}

/// Every file under the project's settings folder, to prove none changed.
fn settings_files(project: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let dir = project.join(".pulsar/project");
    std::fs::read_dir(&dir)
        .expect("the project has settings")
        .filter_map(|e| {
            let path = e.ok()?.path();
            Some((path.clone(), std::fs::read(path).ok()?))
        })
        .collect()
}

/// A device made as VR's is: Vulkan, with what the engine asks of every
/// device (ray queries, calibrated timestamps).
fn device() -> (wgpu::Device, wgpu::Queue) {
    let mut descriptor = helio::wgpu_instance_descriptor();
    descriptor.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(descriptor);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("a Vulkan adapter");
    println!("adapter: {:?}", adapter.get_info());
    render_runtimes::request_engine_device(
        &adapter,
        &wgpu::DeviceDescriptor {
            label: Some("vr bench device"),
            required_limits: wgpu::Limits {
                max_binding_array_elements_per_shader_stage: 512,
                ..adapter.limits()
            },
            ..Default::default()
        },
        // A bench renders content, so it is created the way a build's device
        // is.
        &engine_state::settings::DevicePolicy::project(),
    )
    .expect("the engine's device")
}

/// Where the head is at frame `t` of a block: slow looking around with a
/// little sway, the same in every block. Not a recorded human motion.
fn head(origin: DVec3, yaw: f32, t: usize) -> (DVec3, Quat) {
    let s = t as f32 / 90.0; // seconds at 90 frames a second
    let turn = 0.6 * (s * 0.9).sin() + 0.15 * (s * 2.3).sin();
    let nod = 0.18 * (s * 1.3).sin();
    let sway = Vec3::new(
        0.12 * (s * 0.7).sin(),
        0.03 * (s * 2.9).sin(),
        0.10 * (s * 0.5).cos(),
    );
    // The saved camera's convention: yaw 0 looks along -Z, positive to +X.
    let look = Quat::from_rotation_y(-(yaw + turn)) * Quat::from_rotation_x(nod);
    (origin + sway.as_dvec3(), look)
}

fn eye_view(head: (DVec3, Quat), eye: usize) -> EyeView {
    let side = if eye == 0 { -1.0 } else { 1.0 };
    let (position, look) = head;
    // About a Quest 3S eye: wider outward than inward.
    let (inward, outward) = (0.76_f32, 0.93_f32);
    let (angle_left, angle_right) = if eye == 0 {
        (-outward, inward)
    } else {
        (-inward, outward)
    };
    EyeView {
        eye: position + (look * Vec3::X * side * HALF_IPD).as_dvec3(),
        forward: look * -Vec3::Z,
        up: look * Vec3::Y,
        projection: helio_xr::camera::projection_from_fov(
            openxr::Fovf {
                angle_left,
                angle_right,
                angle_up: 0.77,
                angle_down: -0.95,
            },
            NEAR,
        ),
        near: NEAR,
    }
}

struct Bench {
    device: wgpu::Device,
    queue: wgpu::Queue,
    eyes: [GpuRenderer; 2],
    targets: [wgpu::Texture; 2],
    views: [wgpu::TextureView; 2],
    origin: DVec3,
    yaw: f32,
    in_flight: VecDeque<wgpu::SubmissionIndex>,
    events: Vec<profiling::ProfileEvent>,
    records: Vec<profiling::Record>,
}

impl Bench {
    /// Draw one stereo frame at path position `t`, as a frame of `stream`.
    fn frame(&mut self, t: usize, stream: &str) {
        let head = head(self.origin, self.yaw, t);
        let began = Instant::now();
        let mut last = None;
        for (index, eye) in self.eyes.iter_mut().enumerate() {
            eye.set_eye_view(Some(eye_view(head, index)));
            last = eye.render_frame_to_surface(
                &self.device,
                &self.queue,
                &self.views[index],
                SIZE[0],
                SIZE[1],
                FORMAT,
            );
        }
        profiling::record_frame(stream, began.elapsed().as_secs_f32() * 1_000.0);
        self.in_flight.extend(last);
        while self.in_flight.len() > IN_FLIGHT {
            let oldest = self.in_flight.pop_front().expect("a submission");
            self.wait(Some(oldest));
        }
    }

    fn wait(&self, submission: Option<wgpu::SubmissionIndex>) {
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: submission,
                timeout: Some(Duration::from_secs(20)),
            })
            .expect("the GPU finishes the frame");
    }

    /// Move what the profiler holds into `writer`, or drop it.
    fn drain(&mut self, writer: Option<&mut Writer>) {
        profiling::init_profiler().drain_pending(&mut self.events);
        profiling::drain_records(&mut self.records);
        if let Some(writer) = writer {
            for event in &self.events {
                writer.event(event);
            }
            for record in &self.records {
                writer.record(record);
            }
        }
        self.events.clear();
        self.records.clear();
    }

    /// Both eyes' latest measured passes include the scene's.
    fn draws_the_scene(&self) -> bool {
        self.eyes.iter().all(|eye| {
            eye.gpu_timings().is_some_and(|(_, passes)| {
                REQUIRED_PASSES
                    .iter()
                    .all(|wanted| passes.iter().any(|(name, _)| name.starts_with(wanted)))
            })
        })
    }

    /// Draw at about a headset's pace while the level's content arrives,
    /// saying how the frame's cost develops.
    fn settle(&mut self, seconds: u64) {
        let began = Instant::now();
        let mut told = 0;
        let mut t = 0;
        while began.elapsed() < Duration::from_secs(seconds) {
            self.frame(t, "settle");
            t += 1;
            std::thread::sleep(Duration::from_millis(8));
            let at = began.elapsed().as_secs();
            if at >= told + 5 {
                told = at;
                watch_memory();
                let eyes: Vec<String> = self
                    .eyes
                    .iter()
                    .map(|eye| match eye.gpu_timings() {
                        Some((total, passes)) => {
                            format!("{total:.2} ms over {} passes", passes.len())
                        }
                        None => "nothing measured".to_owned(),
                    })
                    .collect();
                println!("  {at} s, {t} frames: {}", eyes.join(" | "));
            }
        }
        assert!(
            self.draws_the_scene(),
            "after {seconds} s the eyes still do not draw the level's passes"
        );
    }

    fn name_streams(&mut self, stream: &str) {
        for (eye, view) in self.eyes.iter_mut().zip(EYES) {
            eye.set_profiler_part(view, stream);
        }
    }

    fn picture(&self, eye: usize) -> Vec<u8> {
        let row = SIZE[0] * 4;
        let padded =
            row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bench readback"),
            size: u64::from(padded * SIZE[1]),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            self.targets[eye].as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(SIZE[1]),
                },
            },
            wgpu::Extent3d {
                width: SIZE[0],
                height: SIZE[1],
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([encoder.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        self.wait(None);
        let data = buffer
            .slice(..)
            .get_mapped_range()
            .expect("mapped")
            .chunks_exact(padded as usize)
            .flat_map(|line| line[..row as usize].to_vec())
            .collect();
        buffer.unmap();
        data
    }
}

fn watch_memory() {
    if let Some(bytes) = profiling::process_private_bytes() {
        assert!(
            bytes < MEMORY_LIMIT,
            "stopped: {:.1} GiB of private memory",
            bytes as f64 / (1u64 << 30) as f64
        );
    }
}

/// Mean absolute difference (0-255) and the share of pixels differing by more
/// than 8 levels in some channel.
fn difference(a: &[u8], b: &[u8]) -> (f64, f64) {
    let (mut sum, mut changed) = (0u64, 0u64);
    for (a, b) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
        let d: [u8; 3] = std::array::from_fn(|i| a[i].abs_diff(b[i]));
        sum += d.iter().map(|&v| u64::from(v)).sum::<u64>();
        changed += u64::from(d.iter().any(|&v| v > 8));
    }
    let pixels = (a.len() / 4) as f64;
    (sum as f64 / pixels / 3.0, changed as f64 / pixels * 100.0)
}

// ---- statistics ---------------------------------------------------------------

#[derive(Default)]
struct Stats {
    /// Per frame, milliseconds.
    gpu: Vec<f64>,
    cpu: Vec<f64>,
    /// Each block's mean GPU time, to show the spread between rounds.
    blocks: Vec<f64>,
    /// Exclusive GPU milliseconds by pass, summed over all frames.
    passes: HashMap<String, f64>,
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len().max(1) as f64
}

fn quantile(v: &[f64], q: f64) -> f64 {
    let mut v = v.to_vec();
    v.sort_by(f64::total_cmp);
    v.get(((v.len().max(1) - 1) as f64 * q).round() as usize)
        .copied()
        .unwrap_or(f64::NAN)
}

/// The time the spans cover, milliseconds.
fn covered(spans: &mut [(u64, u64)]) -> f64 {
    spans.sort_unstable();
    let (mut total, mut end) = (0u64, 0u64);
    for &(a, b) in spans.iter() {
        total += b.saturating_sub(a.max(end));
        end = end.max(b);
    }
    total as f64 / 1.0e6
}

/// Statistics of the frames of `stream`, added to `stats` as one block.
fn analyse(recording: &Recording, stream: &str, stats: &mut Stats) {
    let found = recording
        .streams
        .iter()
        .find(|s| recording.string(s.name) == stream)
        .unwrap_or_else(|| panic!("no frames recorded for {stream}"));
    let eye_lane = |lane: u32| {
        let track = recording.string(recording.lanes[lane as usize].track_name);
        EYES.iter().any(|eye| track == format!("GPU \u{b7} {eye}"))
    };
    let first = found.frames.first().expect("frames").start_ns;
    let last = found.frames.last().expect("frames").bounds_end_ns();
    // Each eye frame's passes, by the frame scope they belong to.
    let mut roots = Vec::new();
    let mut passes: HashMap<u64, Vec<(u64, u64, u32)>> = HashMap::new();
    recording
        .for_each_span(
            first,
            last + 1,
            &Progress::default(),
            eye_lane,
            |track, _, row| {
                if recording.tracks[track as usize].depth == 0 {
                    roots.push((row.start_ns, row.end_ns(), row.scope_id));
                } else {
                    passes.entry(row.parent_scope_id).or_default().push((
                        row.start_ns,
                        row.end_ns(),
                        row.name,
                    ));
                }
            },
        )
        .expect("the recording reads");
    let mut by_frame: HashMap<usize, Vec<u64>> = HashMap::new();
    for &(a, b, scope) in &roots {
        if let Some(frame) = found.gpu_frame_at(a + (b - a) / 2) {
            by_frame.entry(frame).or_default().push(scope);
        }
    }
    let mut block = Vec::new();
    for (frame, scopes) in &by_frame {
        // Both eyes, or the frame is incomplete.
        if scopes.len() != 2 {
            continue;
        }
        let mut spans = Vec::new();
        for scope in scopes {
            let list = passes.get(scope).map(Vec::as_slice).unwrap_or(&[]);
            spans.extend(list.iter().map(|p| (p.0, p.1)));
            // Each moment goes to the innermost pass covering it.
            let mut cuts: Vec<u64> = list.iter().flat_map(|p| [p.0, p.1]).collect();
            cuts.sort_unstable();
            cuts.dedup();
            for window in cuts.windows(2) {
                let inner = list
                    .iter()
                    .filter(|p| p.0 <= window[0] && p.1 >= window[1])
                    .max_by_key(|p| (p.0, u64::MAX - p.1));
                if let Some(pass) = inner {
                    *stats
                        .passes
                        .entry(recording.string(pass.2).to_owned())
                        .or_default() += (window[1] - window[0]) as f64 / 1.0e6;
                }
            }
        }
        let ms = covered(&mut spans);
        block.push(ms);
        stats
            .cpu
            .push(found.frames[*frame].duration_ns as f64 / 1.0e6);
    }
    assert!(
        !block.is_empty(),
        "{stream}: no frame with both eyes' passes"
    );
    for wanted in REQUIRED_PASSES {
        assert!(
            stats.passes.keys().any(|name| name.starts_with(wanted)),
            "{stream}: no {wanted} pass, so the level was not drawn"
        );
    }
    stats.blocks.push(mean(&block));
    stats.gpu.extend(block);
}

fn report(configs: &[Config], stats: &[Stats], images: &[Option<(f64, f64)>]) -> String {
    let mut out = String::new();
    let base = mean(&stats[0].gpu);
    out.push_str("| Setting | Frames | GPU ms mean | p50 | p95 | p99 | vs base | Rounds (mean each) | CPU ms mean | Picture vs base: mean diff, pixels changed |\n");
    out.push_str("|---|---|---|---|---|---|---|---|---|---|\n");
    for ((config, s), image) in configs.iter().zip(stats).zip(images) {
        let m = mean(&s.gpu);
        let rounds: Vec<String> = s.blocks.iter().map(|b| format!("{b:.2}")).collect();
        let picture = image.map_or("(base)".to_owned(), |(d, p)| format!("{d:.2}, {p:.1}%"));
        let _ = writeln!(
            out,
            "| {} | {} | {m:.2} | {:.2} | {:.2} | {:.2} | {:+.2} ms ({:+.1}%) | {} | {:.2} | {picture} |",
            config.name,
            s.gpu.len(),
            quantile(&s.gpu, 0.5),
            quantile(&s.gpu, 0.95),
            quantile(&s.gpu, 0.99),
            m - base,
            (m - base) / base * 100.0,
            rounds.join(" / "),
            mean(&s.cpu),
        );
    }
    // The passes: the base's cost, and each setting's change.
    let per_frame = |s: &Stats, name: &str| {
        s.passes.get(name).copied().unwrap_or(0.0) / s.gpu.len().max(1) as f64
    };
    let mut names: Vec<&String> = stats.iter().flat_map(|s| s.passes.keys()).collect();
    names.sort_unstable();
    names.dedup();
    names.sort_by(|a, b| per_frame(&stats[0], b).total_cmp(&per_frame(&stats[0], a)));
    out.push_str("\n| Pass (ms a frame, both eyes) |");
    for config in configs {
        let _ = write!(out, " {} |", config.name);
    }
    out.push_str("\n|---|");
    out.push_str(&"---|".repeat(configs.len()));
    out.push('\n');
    for name in names.iter().take(30) {
        let _ = write!(out, "| {name} |");
        for s in stats {
            let _ = write!(out, " {:.3} |", per_frame(s, name));
        }
        out.push('\n');
    }
    out
}

#[test]
#[ignore = "needs a GPU, PULSAR_BENCH_PROJECT and a closed editor"]
fn stereo_cost_of_a_real_level() {
    let _session = session();
    let Some(project) = std::env::var_os("PULSAR_BENCH_PROJECT").map(PathBuf::from) else {
        panic!("set PULSAR_BENCH_PROJECT to a project folder");
    };
    let level_filter =
        std::env::var("RUST_LOG").map_or(tracing::Level::WARN, |v| v.parse().expect("a log level"));
    let _ = tracing_subscriber::fmt()
        .with_max_level(level_filter)
        .try_init();
    let level = project
        .join(std::env::var("PULSAR_BENCH_LEVEL").unwrap_or_else(|_| "scene/zeroday.level".into()));
    let configs = parse_configs(
        &std::env::var("PULSAR_BENCH_CONFIGS").unwrap_or_else(|_| "base|base_again".into()),
    );
    assert!(
        configs.first().is_some_and(|c| c.overrides.is_empty()),
        "the first setting is the unchanged base"
    );
    let rounds = number("PULSAR_BENCH_ROUNDS", 3);
    let frames = number("PULSAR_BENCH_FRAMES", 240);
    let warmup = number("PULSAR_BENCH_WARMUP", 180);
    let settle = number("PULSAR_BENCH_SETTLE_S", 60) as u64;
    let out = std::env::var_os("PULSAR_BENCH_OUT").map_or_else(
        || {
            let stamp = profiling::now_ns() / 1_000_000_000;
            Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/vr_bench/{stamp}"))
        },
        PathBuf::from,
    );
    std::fs::create_dir_all(&out).expect("the output folder");
    let before = settings_files(&project);

    // The game's way in: content, engine globals, the project's settings.
    let content = pulsar_content::ContentRoot::open(&project).expect("a project");
    content.install();
    pulsar_game::standalone::prepare_engine(&content).expect("the engine");
    let (device, queue) = device();
    render_runtimes::global().offer_device(device.clone(), queue.clone());
    let text = std::fs::read_to_string(&level).expect("the level");
    let pipeline = pulsar_game::level_pipeline::level_pipeline_for(&project, Some(&text));
    println!("level {} pipeline {pipeline:?}", level.display());

    let scene: SharedScene = Arc::new(parking_lot::RwLock::new(engine_backend::scene::new_scene()));
    let extras =
        RuntimeLevel::load_into(&level, &mut scene.write().world).expect("the level loads");
    let (origin, yaw) = extras
        .editor_camera
        .map_or((DVec3::new(8.0, 1.7, 12.0), -0.5), |c| {
            (DVec3::from_array(c.position), c.yaw)
        });
    println!("head at {origin:?}, yaw {yaw}");

    let targets: [wgpu::Texture; 2] = std::array::from_fn(|_| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("bench eye"),
            size: wgpu::Extent3d {
                width: SIZE[0],
                height: SIZE[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    });
    let views = std::array::from_fn(|i| targets[i].create_view(&Default::default()));
    // As the VR session makes its eyes.
    let eyes: [GpuRenderer; 2] = std::array::from_fn(|_| {
        let mut renderer = GpuRendererBuilder::new(1, 1)
            .scene_db(scene.clone())
            .build();
        // Every frame after a change draws the changed pipeline.
        renderer.set_pipeline_build(PipelineBuildMode::Blocking);
        renderer
            .editor_mailbox()
            .expect("the eye's mailbox")
            .set_render_pipeline(pipeline.clone());
        renderer
    });
    let mut bench = Bench {
        device,
        queue,
        eyes,
        targets,
        views,
        origin,
        yaw,
        in_flight: VecDeque::new(),
        events: Vec::new(),
        records: Vec::new(),
    };
    bench.name_streams("settle");
    for eye in &mut bench.eyes {
        eye.prepare_for_render(&bench.device, &bench.queue, SIZE[0], SIZE[1], FORMAT);
    }
    println!("settling for {settle} s while the level's content arrives");
    bench.settle(settle);

    // What each key held, so a block starts from the project's own settings.
    let originals: Vec<_> = configs
        .iter()
        .flat_map(|c| &c.overrides)
        .map(|(owner, key, _)| {
            let value = global_config()
                .get(NS_PROJECT, owner, key)
                .unwrap_or_else(|e| panic!("no project setting {owner}.{key}: {e}"));
            println!("project {owner}.{key} = {value:?}");
            (owner.clone(), key.clone(), value)
        })
        .collect();
    let apply = |config: &Config| {
        let handle = |owner: &str| {
            global_config()
                .owner_handle(NS_PROJECT, owner)
                .unwrap_or_else(|| panic!("no settings owner {owner}"))
        };
        for (owner, key, value) in &originals {
            handle(owner).set(key, value.clone()).expect("restored");
        }
        for (owner, key, value) in &config.overrides {
            let set = match (value.parse::<bool>(), value.parse::<f64>()) {
                (Ok(flag), _) => handle(owner).set(key, flag),
                (_, Ok(number)) => handle(owner).set(key, number),
                _ => handle(owner).set(key, value.clone()),
            };
            set.unwrap_or_else(|e| panic!("{owner}.{key}={value}: {e}"));
        }
    };

    let path = out.join("bench.pprec");
    let mut writer = Writer::create(&path).expect("the recording");
    let mut pictures: Vec<Option<Vec<u8>>> = configs.iter().map(|_| None).collect();
    for round in 0..rounds {
        for (index, config) in configs.iter().enumerate() {
            apply(config);
            bench.name_streams("warmup");
            for t in 0..warmup {
                bench.frame(t, "warmup");
            }
            assert!(
                bench.draws_the_scene(),
                "{}: the eyes do not draw the level's passes",
                config.name
            );
            if round == 0 {
                // The same pose for every setting, held until it converges.
                for _ in 0..STILL_FRAMES {
                    bench.frame(0, "still");
                }
                bench.wait(None);
                let picture = bench.picture(0);
                image::save_buffer(
                    out.join(format!("{}.png", config.name)),
                    &picture,
                    SIZE[0],
                    SIZE[1],
                    image::ColorType::Rgba8,
                )
                .expect("the picture");
                pictures[index] = Some(picture);
                for t in 0..warmup {
                    bench.frame(t, "warmup");
                }
            }
            let stream = format!("{round}:{}", config.name);
            profiling::clear_events();
            bench.name_streams(&stream);
            profiling::enable_profiling();
            profiling::submit_declarations();
            for t in 0..frames {
                bench.frame(t, &stream);
                bench.drain(Some(&mut writer));
            }
            // The last frames' GPU timings arrive with the next frames.
            for t in 0..8 {
                bench.frame(frames + t, "tail");
                bench.drain(Some(&mut writer));
            }
            profiling::disable_profiling();
            bench.drain(Some(&mut writer));
            watch_memory();
            println!("round {} of {rounds}: {} done", round + 1, config.name);
        }
    }
    bench.wait(None);
    writer.finish().expect("the recording is written");

    let recording = Recording::open(&path).expect("the recording opens");
    let stats: Vec<Stats> = configs
        .iter()
        .map(|config| {
            let mut stats = Stats::default();
            for round in 0..rounds {
                analyse(&recording, &format!("{round}:{}", config.name), &mut stats);
            }
            stats
        })
        .collect();
    let base_picture = pictures[0].clone().expect("the base picture");
    let images: Vec<Option<(f64, f64)>> = pictures
        .iter()
        .enumerate()
        .map(|(i, p)| (i > 0).then(|| difference(&base_picture, p.as_ref().expect("a picture"))))
        .collect();
    let report = report(&configs, &stats, &images);
    std::fs::write(out.join("report.md"), &report).expect("the report");
    println!("\n{report}\nwritten to {}", out.display());
    assert_eq!(
        before,
        settings_files(&project),
        "the project's settings files changed"
    );
    println!("project settings files unchanged");
}

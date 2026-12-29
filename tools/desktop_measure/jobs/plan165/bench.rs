//! The engine's own upscaler (TSR) and vendors' (DLSS, FSR), in the engine's renderer on a real level.
//!
//! Alone it measures TSR. A vendor's upscaler is a plugin outside this repository: `tools/upscaler_bench.sh`
//! runs this with the ones it is given.
//!
//! Each upscaler and percentage is compared with a reference: the same view at twice the width and height
//! (TSR at 100 %, settled), averaged down. For each:
//!   still    after UPSCALER_BENCH_SETTLE frames at a fixed camera: `error`, the mean difference from the
//!            reference (0..255 a channel), and `detail`, its share of the reference's local contrast
//!            (1 = as sharp, less = softer, more = noisier or oversharpened);
//!   flicker  how much a pixel changes from frame to frame at that camera (0..255);
//!   moving   the same `error` and `detail` on the last frame of a pan that ends at that camera;
//!   gpu ms   the median of the graph's GPU time. A vendor's own work is in command buffers of its own, which the
//!            graph's timer may not cover: `frame ms` is the time from submitting a frame to the card being done.
//! Every picture is written as a PNG.
//!
//! The reference is drawn once the level has loaded: its voxel worlds are built, no pipeline still compiles and
//! the picture has stopped changing.
//!
//! Ignored: it needs a graphics card with Vulkan and a project. Settings are changed in memory only.
//!
//! ```text
//! PULSAR_BENCH_PROJECT=assets/examples/voxel_building PULSAR_BENCH_OUT=<folder> \
//! cargo test --release -p installed_plugins --test upscaler_bench -- --ignored --nocapture
//! ```
//!
//! `PULSAR_BENCH_LEVEL` (scene/default.level), `UPSCALER_BENCH_VIEW` ("x,y,z,yaw,pitch", radians; default the
//! level's editor camera), `UPSCALER_BENCH_WIDTH` and `UPSCALER_BENCH_HEIGHT` (1920, 1080),
//! `UPSCALER_BENCH_SETTLE` (96), `UPSCALER_BENCH_VENDORS` (the linked plugins' settings, `dlss,fsr`),
//! `UPSCALER_BENCH_REQUIRED=1`: fail where a vendor's does not draw.

use installed_plugins::voxel_plugin::voxel_component::runtime::wait_for_voxel_worlds;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use engine_backend::subsystems::render::helio_renderer::{pipelines, renderer::CaptureView};
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use engine_state::settings::{global_config, renderer_settings, ConfigValue};

/// As the editor's viewport.
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// Frames of the pan, and how far it goes a frame.
const PAN: usize = 48;
const PAN_YAW: f32 = 0.004;
/// The engine's own, as the table calls it.
const TSR: &str = "tsr";
/// How long a level may take to load.
const LOAD_TIMEOUT: Duration = Duration::from_secs(600);
/// The most two views of a loaded level differ, `UPSCALER_BENCH_SETTLE` frames apart (0..255): temporal noise.
const LOADED_DIFFERENCE: f32 = 0.5;

fn now_loaded(started: Instant) -> bool {
    var("BASELINE_MOVES").is_some_and(|s| started.elapsed() > Duration::from_secs(s.parse().expect("seconds")))
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn number(name: &str, default: usize) -> usize {
    var(name).map_or(default, |v| {
        v.parse()
            .unwrap_or_else(|_| panic!("{name} is a number, not {v}"))
    })
}

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// Frames the card still has to draw. The next one waits for the oldest once there are `BASELINE_AHEAD` (2, as a
    /// game: the card never runs dry between frames and keeps its clock). 0 waits for each frame.
    flying: std::cell::RefCell<std::collections::VecDeque<wgpu::SubmissionIndex>>,
    ahead: usize,
}

/// A picture as display colours, three a pixel.
struct Picture {
    size: [usize; 2],
    rgb: Vec<f32>,
}

impl Gpu {
    fn target(&self, size: [u32; 2]) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Upscaler bench"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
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

    fn read(&self, texture: &wgpu::Texture) -> Picture {
        let (w, h) = (texture.width(), texture.height());
        let padded = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(padded) * u64::from(h),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(h),
                },
            },
            texture.size(),
        );
        self.queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |r| r.expect("map"));
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let mapped = slice.get_mapped_range().expect("range");
        Picture {
            size: [w as usize, h as usize],
            rgb: mapped
                .chunks_exact(padded as usize)
                .flat_map(|line| line[..w as usize * 4].chunks_exact(4))
                .flat_map(|p| [p[0], p[1], p[2]].map(f32::from))
                .collect(),
        }
    }

    /// Draws one frame. The time that took on the CPU, waiting for the card included, in ms.
    fn frame(
        &self,
        renderer: &mut HelioRenderer,
        target: &wgpu::Texture,
        camera: EditorCameraState,
        i: usize,
    ) -> f32 {
        // A hair of yaw on alternate frames: a frame that looks unchanged could be skipped.
        renderer.set_editor_camera_state(EditorCameraState {
            yaw: camera.yaw + if i % 2 == 0 { 2e-5 } else { 0.0 },
            ..camera
        });
        renderer.set_capture_view(CaptureView {
            hide_grid: true,
            hide_gizmos: true,
            hide_overlays: true,
        });
        let started = Instant::now();
        let view = target.create_view(&Default::default());
        let submitted = renderer.render_frame(
            &self.device,
            &self.queue,
            &view,
            target.width(),
            target.height(),
            FORMAT,
        );
        let mut flying = self.flying.borrow_mut();
        flying.extend(submitted);
        while flying.len() > self.ahead {
            let _ = self.device.poll(wgpu::PollType::Wait {
                submission_index: flying.pop_front(),
                timeout: None,
            });
        }
        started.elapsed().as_secs_f32() * 1000.0
    }

    /// Draws until the view holds all of the level: twice in a row, `every` frames apart, no pipeline was on
    /// its way or asked for, and the picture stayed as it was.
    fn load(
        &self,
        renderer: &mut HelioRenderer,
        target: &wgpu::Texture,
        camera: EditorCameraState,
        every: usize,
    ) {
        let started = Instant::now();
        let mut last: Option<Picture> = None;
        let mut unchanged = 0;
        while unchanged < 2 {
            assert!(
                started.elapsed() < LOAD_TIMEOUT,
                "the view still changes after {LOAD_TIMEOUT:?}"
            );
            let idle = helio_core::compile::in_flight() == 0;
            let asked = helio_core::compile::started();
            for i in 0..every {
                self.frame(renderer, target, camera, i);
            }
            let now = self.read(target);
            let still = idle
                && helio_core::compile::started() == asked
                && last
                    .as_ref()
                    .is_some_and(|last| last.difference(&now) < LOADED_DIFFERENCE);
            // A level that moves on its own never stays as it was: `BASELINE_MOVES=<seconds>` takes it after that long, once no pipeline is on its way.
            let moves = idle && now_loaded(started);
            unchanged = if still || moves { unchanged + 1 } else { 0 };
            last = Some(now);
        }
    }
}

impl Picture {
    /// Half as wide and high, each pixel the mean of four.
    fn halved(&self) -> Self {
        let size = self.size.map(|v| v / 2);
        let rgb = (0..size[1])
            .flat_map(|y| (0..size[0]).flat_map(move |x| (0..3).map(move |c| (x, y, c))))
            .map(|(x, y, c)| {
                let at = |dx, dy| self.rgb[((y * 2 + dy) * self.size[0] + x * 2 + dx) * 3 + c];
                (at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1)) / 4.0
            })
            .collect();
        Self { size, rgb }
    }

    fn difference(&self, other: &Self) -> f32 {
        assert_eq!(self.size, other.size);
        let sum: f64 = self
            .rgb
            .iter()
            .zip(&other.rgb)
            .map(|(a, b)| f64::from((a - b).abs()))
            .sum();
        (sum / self.rgb.len() as f64) as f32
    }

    /// The mean step between neighbours.
    fn contrast(&self) -> f32 {
        let row = self.size[0] * 3;
        let (mut sum, mut count) = (0.0f64, 0u64);
        for y in 0..self.size[1] - 1 {
            for at in y * row..(y + 1) * row - 3 {
                sum += f64::from(
                    (self.rgb[at] - self.rgb[at + 3]).abs()
                        + (self.rgb[at] - self.rgb[at + row]).abs(),
                );
                count += 2;
            }
        }
        (sum / count as f64) as f32
    }

    fn save(&self, path: PathBuf) {
        let bytes = self.rgb.iter().map(|v| v.round() as u8).collect();
        image::RgbImage::from_raw(self.size[0] as u32, self.size[1] as u32, bytes)
            .unwrap()
            .save(path)
            .unwrap();
    }
}

fn set(owner: &str, key: &str, value: ConfigValue) {
    renderer_settings::set(global_config(), owner, key, value)
        .unwrap_or_else(|e| panic!("{owner}.{key}: {e:?}"));
}

fn median(mut values: Vec<f32>) -> f32 {
    values.sort_by(f32::total_cmp);
    values.get(values.len() / 2).copied().unwrap_or(f32::NAN)
}

/// Where the level's editor camera stands.
fn camera(level: &std::path::Path) -> EditorCameraState {
    let [x, y, z, yaw, pitch] = match var("UPSCALER_BENCH_VIEW") {
        Some(view) => view
            .split(',')
            .map(|v| v.trim().parse().unwrap())
            .collect::<Vec<f64>>(),
        None => {
            let level: serde_json::Value =
                serde_json::from_slice(&engine_fs::virtual_fs::read_file(level).unwrap()).unwrap();
            let camera = &level["editor"]["camera"];
            let at = |i: usize| camera["position"][i].as_f64();
            [
                at(0),
                at(1),
                at(2),
                camera["yaw"].as_f64(),
                camera["pitch"].as_f64(),
            ]
            .map(|v| v.expect("the level has no editor camera: set UPSCALER_BENCH_VIEW"))
            .to_vec()
        }
    }
    .try_into()
    .expect("UPSCALER_BENCH_VIEW is x,y,z,yaw,pitch");
    EditorCameraState {
        position: [x, y, z],
        yaw: yaw as f32,
        pitch: pitch as f32,
    }
}

/// A camera's way, a key a row: seconds, x, y, z, yaw, pitch.
fn keys(file: &str) -> Vec<[f64; 6]> {
    let way: serde_json::Value = serde_json::from_slice(&engine_fs::virtual_fs::read_file(std::path::Path::new(file)).unwrap()).unwrap();
    way["keys"].as_array().expect("keys").iter().map(|k| ["seconds", "x", "y", "z", "yaw", "pitch"].map(|n| k[n].as_f64().unwrap())).collect()
}

/// Where that way is after `t` seconds.
fn along(way: &[[f64; 6]], t: f64) -> EditorCameraState {
    let a = way.iter().rev().find(|k| k[0] <= t).unwrap_or(&way[0]);
    let b = way.iter().find(|k| k[0] > t).unwrap_or(&way[way.len() - 1]);
    let q = if b[0] > a[0] { (t - a[0]) / (b[0] - a[0]) } else { 0.0 };
    let at = |i: usize| a[i] + (b[i] - a[i]) * q;
    EditorCameraState { position: [at(1), at(2), at(3)], yaw: at(4) as f32, pitch: at(5) as f32 }
}

#[test]
#[ignore = "needs a graphics card and a project"]
fn baseline_on_a_level() {
    let root = PathBuf::from(var("PULSAR_BENCH_PROJECT").expect("PULSAR_BENCH_PROJECT"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .with_test_writer()
        .try_init();
    let out = PathBuf::from(var("PULSAR_BENCH_OUT").expect("PULSAR_BENCH_OUT"));
    engine_fs::virtual_fs::create_dir_all(&out).unwrap();
    let size = [
        number("UPSCALER_BENCH_WIDTH", 1920) as u32,
        number("UPSCALER_BENCH_HEIGHT", 1080) as u32,
    ];
    let settle = number("UPSCALER_BENCH_SETTLE", 96);
    let level =
        root.join(var("PULSAR_BENCH_LEVEL").unwrap_or_else(|| "scene/default.level".into()));
    let camera = camera(&level);

    // The editor's order: the settings' schemas, the project, its saved values.
    engine_state::EngineContext::new().set_global();
    pulsar_settings::register_all_settings(global_config());
    engine_state::set_project_path(root.to_string_lossy().into_owned());
    // `BASELINE_DEFAULTS=1`: the engine's own settings, none of the project's.
    let defaults = var("BASELINE_DEFAULTS").is_some();
    if !defaults {
        engine_state::ProjectSettings::new(&root)
            .expect("the project's settings")
            .load_all();
    }

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: if var("WGPU_BACKEND").as_deref() == Some("dx12") { wgpu::Backends::DX12 } else { wgpu::Backends::VULKAN },
        flags: helio::recommended_instance_flags(),
        ..wgpu::InstanceDescriptor::new_without_display_handle_from_env()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("an adapter");
    println!(
        "adapter {} {}",
        adapter.get_info().name,
        adapter.get_info().driver_info
    );
    let mut features = adapter.features();
    if adapter.get_info().device_type == wgpu::DeviceType::Cpu {
        // Lavapipe crashes in the ray query pipelines; TSR alone can be tried there.
        features.remove(wgpu::Features::EXPERIMENTAL_RAY_QUERY);
    }
    let (device, queue) = engine_backend::services::device_extensions::request_device(
        &adapter,
        &wgpu::DeviceDescriptor {
            required_features: helio::required_wgpu_features(features)
                | (features & wgpu::Features::TEXTURE_COMPRESSION_BC),
            required_limits: helio::required_wgpu_limits(adapter.limits()),
            experimental_features: helio::required_experimental_features(features),
            ..Default::default()
        },
    )
    .expect("a device");
    let gpu = Gpu { device, queue, flying: Default::default(), ahead: number("BASELINE_AHEAD", 2) };
    println!("AHEAD {}", gpu.ahead);

    let state = ui_level_editor::LevelEditorState::new();
    ui_level_editor::scene_edit::level_io::load_from_file(&mut state.scene.world_mut(), level)
        .expect("the level");
    assert!(
        wait_for_voxel_worlds(&mut state.scene.world_mut(), LOAD_TIMEOUT),
        "the level's voxel worlds did not build"
    );
    let mut renderer = HelioRenderer::new(state.scene.shared_scene());
    // Time runs as in the editor; `BASELINE_PAUSED=1` stops it, as upscaler_bench does.
    renderer.editor_mailbox().set_viewport_realtime(var("BASELINE_PAUSED").is_none());
    renderer
        .editor_mailbox()
        .set_render_pipeline(Some(pipelines::migrate_pipeline_id(
            pipelines::LEGACY_DEFAULT_PIPELINE.to_string(),
        )));

    if !defaults {
        set("rendering", "tsr_quality", ConfigValue::String("native".into()));
    }
    // `BASELINE_SET=gi.quality=pixels_16;...`: settings over the project's own.
    for choice in var("BASELINE_SET").iter().flat_map(|v| v.split(';')) {
        let (key, value) = choice.split_once('=').expect("group.key=value");
        let (group, key) = key.split_once('.').expect("group.key=value");
        set(group, key, match value {
            "true" | "false" => ConfigValue::Bool(value == "true"),
            _ if value.parse::<i64>().is_ok() => ConfigValue::Int(value.parse().unwrap()),
            _ => ConfigValue::String(value.into()),
        });
        println!("SET {choice}");
    }
    let way = var("BASELINE_KEYS").map(|f| keys(&f));
    let target = gpu.target(size);
    gpu.load(&mut renderer, &target, camera, settle);
    for quality in var("BASELINE_QUALITY").unwrap_or_else(|| "native,balanced".into()).split(',') {
        set("rendering", "tsr_quality", ConfigValue::String(quality.into()));
        println!("DRAWN {quality} {:?}", renderer.drawn_resolution());
        for i in 0..settle * 3 {
            gpu.frame(&mut renderer, &target, camera, i);
        }
        for moving in [false, true] {
            let mut passes: std::collections::BTreeMap<String, Vec<f32>> = Default::default();
            let (mut gpu_ms, mut frame_ms) = (Vec::new(), Vec::new());
            let (mut cpu, mut cpu_ms): (std::collections::BTreeMap<String, Vec<f32>>, Vec<f32>) = Default::default();
            // `BASELINE_SECONDS=20`: so long still and moving, instead of 240 frames each; `BASELINE_KEYS=<file>`: the way it moves.
            let seconds = var("BASELINE_SECONDS").map(|s| s.parse::<f32>().expect("seconds"));
            println!("PHASE {quality} {}", if moving { "moving" } else { "still" });
            let mut micros: std::collections::BTreeMap<String, Vec<f32>> = Default::default();
            let started = Instant::now();
            let mut i = 0;
            while seconds.map_or(i < 240, |s| started.elapsed().as_secs_f32() < s) {
                let mut at = camera;
                if moving {
                    match &way {
                        Some(way) => at = along(way, started.elapsed().as_secs_f64()),
                        None => at.yaw -= PAN_YAW * 0.5 * i as f32,
                    }
                }
                frame_ms.push(gpu.frame(&mut renderer, &target, at, if moving { 1 } else { settle * 3 + i }));
                if let Some((total, all)) = renderer.gpu_timings() {
                    gpu_ms.push(total);
                    for (pass, ms) in all {
                        passes.entry(pass.to_string()).or_default().push(ms as f32);
                    }
                }
                if let Some(stats) = renderer.frame_stats() {
                    for (key, value) in stats.iter().filter(|(k, _)| k.starts_with("meshes.cpu.")) {
                        micros.entry(key.to_string()).or_default().push(value as f32);
                    }
                }
                if let Some((total, all)) = renderer.cpu_timings() {
                    cpu_ms.push(total);
                    for (pass, ms) in all {
                        cpu.entry(pass.to_string()).or_default().push(ms);
                    }
                }
                i += 1;
            }
            let every = started.elapsed().as_secs_f32() * 1000.0 / i as f32;
            let what = if moving { "moving" } else { "still" };
            println!("TOTAL {quality} {what} gpu {:.3} ms, frame {every:.3} ms, middle {:.3} ms, {} readings", median(gpu_ms.clone()), median(frame_ms), gpu_ms.len());
            let mut rows: Vec<_> = passes.into_iter().map(|(name, ms)| (name, median(ms))).collect();
            rows.sort_by(|a, b| b.1.total_cmp(&a.1));
            for (name, ms) in rows.iter().filter(|r| r.1 >= 0.005) {
                println!("PASS {quality} {what} {ms:.3} {name}");
            }
            println!("DRAWN {quality} {what} {:?}", renderer.drawn_resolution());
            if let Some(stats) = renderer.frame_stats() {
                let held: Vec<_> = stats.iter().filter(|(k, _)| k.starts_with("meshes.ray") || k.starts_with("meshes.set")).map(|(k, v)| format!("{k}={v}")).collect();
                println!("STATS {quality} {what} {}", held.join(" "));
            }
            for (key, all) in micros {
                let (most, mean) = (all.iter().copied().fold(0.0, f32::max), all.iter().sum::<f32>() / all.len() as f32);
                println!("MICROS {quality} {what} {key} median {:.0} mean {mean:.0} most {most:.0}", median(all));
            }
            println!("CPUTOTAL {quality} {what} {:.3} ms", median(cpu_ms));
            let mut rows: Vec<_> = cpu.into_iter().map(|(name, ms)| (name, median(ms))).collect();
            rows.sort_by(|a, b| b.1.total_cmp(&a.1));
            for (name, ms) in rows.iter().filter(|r| r.1 >= 0.005) {
                println!("CPU {quality} {what} {ms:.3} {name}");
            }
        }
        gpu.frame(&mut renderer, &target, camera, 0);
        for i in 0..settle {
            gpu.frame(&mut renderer, &target, camera, i);
        }
        let picture = gpu.read(&target);
        println!("BRIGHT {quality} {:.2}", picture.rgb.iter().map(|v| f64::from(*v)).sum::<f64>() / picture.rgb.len() as f64);
        picture.save(out.join(format!("{quality}.png")));
        // `BASELINE_VIEWS=23,63`: debug views of the still view, a picture each.
        for mode in var("BASELINE_VIEWS").iter().flat_map(|v| v.split(',')) {
            renderer.editor_mailbox().set_viewport_debug_mode(mode.parse().expect("a view's number"));
            // The camera keeps still to a hair: the path tracer starts again at every move.
            for _ in 0..number("BASELINE_VIEW_FRAMES", 600) {
                gpu.frame(&mut renderer, &target, camera, 1);
            }
            gpu.read(&target).save(out.join(format!("{quality}-view{mode}.png")));
            renderer.editor_mailbox().set_viewport_debug_mode(0);
        }
        if let Some(report) = gpu.device.generate_allocator_report() {
            println!("MEMORY {quality} allocated {:.1} MB, reserved {:.1} MB, {} allocations", report.total_allocated_bytes as f64 / 1048576.0, report.total_reserved_bytes as f64 / 1048576.0, report.allocations.len());
            let mut by: std::collections::BTreeMap<String, (u64, u32)> = Default::default();
            for a in &report.allocations {
                let e = by.entry(a.name.clone()).or_default();
                e.0 += a.size;
                e.1 += 1;
            }
            let mut by: Vec<_> = by.into_iter().collect();
            by.sort_by_key(|(_, (size, _))| std::cmp::Reverse(*size));
            for (name, (size, n)) in by.iter().filter(|(_, (size, _))| *size >= 262_144) {
                println!("ALLOC {quality} {:.2} {n} {name}", *size as f64 / 1048576.0);
            }
        }
    }
}

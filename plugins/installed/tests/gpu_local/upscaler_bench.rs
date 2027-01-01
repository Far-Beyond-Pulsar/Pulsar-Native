//! The engine's own upscaler (TSR) and vendors' (DLSS, FSR), in the engine's renderer on a real level.
//!
//! Alone it measures TSR. A vendor's upscaler is a plugin outside this repository: `tools/upscaler_bench.sh`
//! runs this with the ones it is given.
//!
//! Each upscaler and percentage is compared with a reference: the same view at twice the width and height
//! (TSR at 100 %, settled), averaged down. For each:
//!   still    at a fixed camera, once the picture stays the same UPSCALER_BENCH_SETTLE frames later: `error`, the
//!            mean difference from the reference (0..255 a channel), and `detail`, its share of the reference's
//!            local contrast (1 = as sharp, less = softer, more = noisier or oversharpened);
//!   flicker  how much a pixel changes from frame to frame at that camera (0..255);
//!   moving   the same `error` and `detail` on the last frame of a pan that ends at that camera;
//!   gpu ms   the median of the graph's GPU time, from its first command to its last, with the command buffers a
//!            vendor's upscaler records itself;
//!   frame ms the mean time a frame took.
//! Both times are of `TIMED` frames drawn one after another, as a game does. A card that waits for the next frame
//! lowers its clock.
//! Every picture is written as a PNG, each pass's median GPU time to `passes.csv`, and the card,
//! driver and settings of the run to `environment.txt`.
//!
//! The reference is drawn once the level has loaded: its voxel worlds are built, no pipeline still compiles and
//! the picture has stopped changing. A level that never does (its water moves) is measured all the same. Its rows
//! say by how much it moves, which is in their errors too.
//!
//! Ignored: it needs a graphics card with Vulkan and a project. Settings are changed in memory only.
//!
//! ```text
//! PULSAR_BENCH_PROJECT=assets/examples/voxel_building PULSAR_BENCH_OUT=<folder> \
//! cargo test --release -p installed_plugins --test gpu_local upscaler_bench:: -- --ignored --nocapture
//! ```
//!
//! `PULSAR_BENCH_LEVEL` (scene/default.level), `UPSCALER_BENCH_VIEW` ("x,y,z,yaw,pitch", radians; default the
//! level's editor camera), `UPSCALER_BENCH_WIDTH` and `UPSCALER_BENCH_HEIGHT` (1920, 1080),
//! `UPSCALER_BENCH_SETTLE` (96), `UPSCALER_BENCH_VENDORS` (the linked plugins' settings, `dlss,fsr`),
//! `UPSCALER_BENCH_REQUIRED=1`: fail where a vendor's does not draw.

use crate::common::session::session;

use installed_plugins::voxel_plugin::voxel_component::runtime::wait_for_voxel_worlds;

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use engine_backend::subsystems::render::helio_renderer::{pipelines, renderer::CaptureView};
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use engine_state::settings::{global_config, renderer_settings, ConfigValue};

/// As the editor's and a game's viewports: the pictures are compared as a display shows them.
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
/// Glittering water never holds so still. There a level has loaded once a round changes it no more than the round
/// before, and the two together no more than one, but for this margin: noise doesn't add up, loading does.
const NOISE_MARGIN: f32 = 1.25;
/// A level that moves by itself is measured anyway, and its rows say so: this long after its last pipeline.
const MOVING_TIMEOUT: Duration = Duration::from_secs(90);
/// Frames timed, those drawn before to bring the card up to speed, and how many are on their way at once.
const TIMED: usize = 192;
const WARM_UP: usize = 64;
const IN_FLIGHT: usize = 2;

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
}

/// A picture as display colours, three a pixel.
struct Picture {
    size: [usize; 2],
    rgb: Vec<f32>,
}

/// What `TIMED` frames took, in ms: each one's GPU time and its passes', and the mean from frame to frame.
#[derive(Default)]
struct Times {
    gpu: Vec<f32>,
    passes: BTreeMap<&'static str, Vec<f32>>,
    frame: f32,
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

    /// Draws one frame and waits for it.
    fn frame(
        &self,
        renderer: &mut HelioRenderer,
        target: &wgpu::Texture,
        camera: EditorCameraState,
        i: usize,
    ) {
        let submitted = self.submit(renderer, target, camera, i);
        self.wait(submitted);
    }

    fn wait(&self, submitted: Option<wgpu::SubmissionIndex>) {
        if submitted.is_some() {
            let _ = self.device.poll(wgpu::PollType::Wait {
                submission_index: submitted,
                timeout: None,
            });
        }
    }

    fn submit(
        &self,
        renderer: &mut HelioRenderer,
        target: &wgpu::Texture,
        camera: EditorCameraState,
        i: usize,
    ) -> Option<wgpu::SubmissionIndex> {
        // A hair of yaw on alternate frames: a frame that looks unchanged could be skipped.
        renderer.set_editor_camera_state(EditorCameraState {
            yaw: camera.yaw + if i.is_multiple_of(2) { 2e-5 } else { 0.0 },
            ..camera
        });
        renderer.set_capture_view(CaptureView {
            hide_grid: true,
            hide_gizmos: true,
            hide_overlays: true,
        });
        let view = target.create_view(&Default::default());
        renderer.render_frame(
            &self.device,
            &self.queue,
            &view,
            target.width(),
            target.height(),
            FORMAT,
        )
    }

    /// Draws frames one after another and times them.
    fn time(
        &self,
        renderer: &mut HelioRenderer,
        target: &wgpu::Texture,
        camera: EditorCameraState,
    ) -> Times {
        let mut times = Times::default();
        let mut on_their_way = VecDeque::new();
        let mut started = Instant::now();
        for i in 0..WARM_UP + TIMED {
            if i == WARM_UP {
                started = Instant::now();
            }
            on_their_way.push_back(self.submit(renderer, target, camera, i));
            if on_their_way.len() > IN_FLIGHT {
                self.wait(on_their_way.pop_front().unwrap());
            }
            if i < WARM_UP {
                continue;
            }
            if let Some((total, passes)) = renderer.gpu_timings() {
                times.gpu.push(total);
                for (pass, ms) in passes {
                    times.passes.entry(pass).or_default().push(ms);
                }
            }
        }
        times.frame = started.elapsed().as_secs_f32() * 1000.0 / TIMED as f32;
        for submitted in on_their_way {
            self.wait(submitted);
        }
        times
    }

    /// Draws until the view holds all of the level: twice in a row, `every` frames apart, no pipeline was on
    /// its way or asked for, and the picture stayed as it was. What still moves, of a level that never does.
    fn load(
        &self,
        renderer: &mut HelioRenderer,
        target: &wgpu::Texture,
        camera: EditorCameraState,
        every: usize,
    ) -> Option<String> {
        let started = Instant::now();
        let mut compiled = started;
        let mut before: [Option<Picture>; 2] = [None, None];
        let mut before_once = 0.0;
        let mut unchanged = 0;
        while unchanged < 2 {
            assert!(
                started.elapsed() < LOAD_TIMEOUT,
                "pipelines still compile after {LOAD_TIMEOUT:?}"
            );
            let idle = helio_core::compile::in_flight() == 0;
            let asked = helio_core::compile::started();
            for i in 0..every {
                self.frame(renderer, target, camera, i);
            }
            let now = self.read(target);
            let [once, twice] = before.each_ref().map(|then| {
                then.as_ref()
                    .map_or(f32::INFINITY, |then| then.difference(&now))
            });
            let noise = twice.max(once) < once.min(before_once) * NOISE_MARGIN;
            before_once = once;
            let [last, _] = before;
            before = [Some(now), last];
            if !idle || helio_core::compile::started() != asked {
                compiled = Instant::now();
                unchanged = 0;
                continue;
            }
            let still = once < LOADED_DIFFERENCE || noise;
            unchanged = if still { unchanged + 1 } else { 0 };
            if !still && compiled.elapsed() > MOVING_TIMEOUT {
                return Some(format!(
                    "   moves by {once:.2} in {every} frames, {twice:.2} in {}",
                    2 * every
                ));
            }
        }
        None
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

#[test]
#[ignore = "needs a graphics card and a project"]
fn upscalers_on_a_level() {
    let _session = session();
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
    engine_state::ProjectSettings::new(&root)
        .expect("the project's settings")
        .load_all();

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        flags: helio::recommended_instance_flags(),
        ..wgpu::InstanceDescriptor::new_without_display_handle_from_env()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("a Vulkan adapter");
    let info = adapter.get_info();
    let environment = format!(
        "adapter {}\nbackend {:?}\ndriver {} {}\nos {} {}\nbuild {}\nproject {}\nlevel {}\n\
         size {}x{}\nsettle {settle}\n",
        info.name,
        info.backend,
        info.driver,
        info.driver_info,
        std::env::consts::OS,
        std::env::consts::ARCH,
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        root.display(),
        level.display(),
        size[0],
        size[1],
    );
    print!("{environment}");
    std::fs::create_dir_all(&out).expect("the output folder");
    std::fs::write(out.join("environment.txt"), environment).expect("environment.txt");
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
    let gpu = Gpu { device, queue };

    let state = ui_level_editor::LevelEditorState::new();
    ui_level_editor::scene_edit::level_io::load_from_file(&mut state.scene.world_mut(), level)
        .expect("the level");
    assert!(
        wait_for_voxel_worlds(&mut state.scene.world_mut(), LOAD_TIMEOUT),
        "the level's voxel worlds did not build"
    );
    let mut renderer = HelioRenderer::new(state.scene.shared_scene());
    // Nothing moves on its own: every mode sees the same moment.
    renderer.editor_mailbox().set_viewport_realtime(false);
    renderer
        .editor_mailbox()
        .set_render_pipeline(Some(pipelines::migrate_pipeline_id(
            pipelines::LEGACY_DEFAULT_PIPELINE.to_string(),
        )));

    // Everything the view streams in, then the reference.
    let vendors = var("UPSCALER_BENCH_VENDORS").unwrap_or_default();
    let vendors: Vec<&str> = vendors.split(',').filter(|v| !v.is_empty()).collect();
    let choose = |chosen: &str| {
        for vendor in &vendors {
            set(vendor, "enabled", ConfigValue::Bool(*vendor == chosen));
        }
    };
    choose(TSR);
    set(
        "rendering",
        "tsr_quality",
        ConfigValue::String("native".into()),
    );
    let large = gpu.target(size.map(|v| v * 2));
    let moves = gpu.load(&mut renderer, &large, camera, settle);
    for i in 0..settle * 3 {
        gpu.frame(&mut renderer, &large, camera, i);
    }
    let reference = gpu.read(&large).halved();
    drop(large);
    reference.save(out.join("reference.png"));
    let sharp = reference.contrast();

    let target = gpu.target(size);
    let mut missing = Vec::new();
    let mut pass_table = String::from("mode,pass,gpu ms\n");
    if let Some(moves) = moves {
        println!(
            "The level never holds still, so an error also holds what moved. The reference:{moves}"
        );
    }
    println!(
        "{:<18} {:>12} {:>7} {:>8} {:>13} {:>7} {:>7} {:>9}",
        "mode", "still error", "detail", "flicker", "moving error", "detail", "gpu ms", "frame ms"
    );
    // One upscaler after the other, TSR first.
    let modes = std::iter::once(TSR)
        .chain(vendors.iter().copied())
        .flat_map(|upscaler| {
            ["off", "performance", "balanced", "quality", "native"]
                .into_iter()
                .filter(move |quality| upscaler == TSR || *quality != "off")
                .map(move |quality| (upscaler, quality))
        });
    for (upscaler, quality) in modes {
        let name = format!("{upscaler} {quality}");
        choose(upscaler);
        set(
            "rendering",
            "tsr_quality",
            ConfigValue::String(quality.into()),
        );
        let mut flicker = 0.0;
        let mut last: Option<Picture> = None;
        // Another render size asks for other detail, whose making the next row must not pay for.
        let moves = gpu.load(&mut renderer, &target, camera, settle);
        let times = gpu.time(&mut renderer, &target, camera);
        for i in 0..16 {
            gpu.frame(&mut renderer, &target, camera, i);
            let now = gpu.read(&target);
            flicker += last.as_ref().map_or(0.0, |last| last.difference(&now)) / 15.0;
            last = Some(now);
        }
        let still = last.unwrap();
        still.save(out.join(format!("{}_still.png", name.replace(' ', "_"))));
        // Which upscaler drew, from the graph itself.
        let drew = |upscaler: &&&str| {
            times
                .passes
                .keys()
                .any(|pass| pass.to_lowercase().contains(**upscaler))
        };
        let drawing = vendors.iter().find(drew).copied().unwrap_or(TSR);
        if drawing != upscaler {
            missing.push(name.clone());
        }

        for (pass, ms) in times.passes {
            pass_table += &format!("{name},{pass},{:.3}\n", median(ms));
        }

        let ahead = |frames: usize| EditorCameraState {
            yaw: camera.yaw - PAN_YAW * frames as f32,
            ..camera
        };
        for i in 0..settle / 2 {
            gpu.frame(&mut renderer, &target, ahead(PAN), i);
        }
        for i in (0..PAN).rev() {
            gpu.frame(&mut renderer, &target, ahead(i), 1);
        }
        let moving = gpu.read(&target);
        moving.save(out.join(format!("{}_moving.png", name.replace(' ', "_"))));
        println!(
            "{name:<18} {:>12.3} {:>7.2} {flicker:>8.3} {:>13.3} {:>7.2} {:>7.2} {:>9.2}{}{}",
            still.difference(&reference),
            still.contrast() / sharp,
            moving.difference(&reference),
            moving.contrast() / sharp,
            median(times.gpu),
            times.frame,
            match drawing == upscaler {
                true => String::new(),
                false => format!("   {drawing} drew"),
            },
            moves.unwrap_or_default(),
        );
    }
    std::fs::write(out.join("passes.csv"), pass_table).unwrap();
    if var("UPSCALER_BENCH_REQUIRED").is_some() {
        assert!(missing.is_empty(), "another upscaler drew in {missing:?}");
    }
}

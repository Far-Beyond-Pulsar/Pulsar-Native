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
//! Every picture is written as a PNG, and each pass's median GPU time to `passes.csv`.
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
    let gpu = Gpu { device, queue };

    let mut state = ui_level_editor::LevelEditorState::new();
    ui_level_editor::scene_edit::level_io::load_from_file(&mut state.scene.world_mut(), level)
        .expect("the level");
    assert!(
        wait_for_voxel_worlds(&mut state.scene.world_mut(), LOAD_TIMEOUT),
        "the level's voxel worlds did not build"
    );
    let mut renderer = HelioRenderer::new(state.scene.shared_scene());
    // Nothing moves on its own: every mode sees the same moment.
    renderer.editor_mailbox().set_viewport_realtime(false);
    if var("UPSCALER_BENCH_BURSTS").is_some() {
        renderer.set_frame_delta_override(Some(1.0 / 60.0));
    }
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
                .filter(|q| {
                    var("UPSCALER_BENCH_MODES").is_none_or(|m| m.split(',').any(|m| m == *q))
                })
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
        if let Some(kinds) = var("UPSCALER_BENCH_BURSTS") {
            for kind in kinds.split(',') {
                let out = out.join(quality).join(kind);
                burst(&gpu, &mut renderer, &mut state, &target, camera, kind, &out);
            }
        }
    }
    std::fs::write(out.join("passes.csv"), pass_table).unwrap();
    if var("UPSCALER_BENCH_REQUIRED").is_some() {
        assert!(missing.is_empty(), "another upscaler drew in {missing:?}");
    }
}

const BURST: usize = 16;
const LEAD: usize = 64;

fn numbers<const N: usize>(name: &str, default: [f64; N]) -> [f64; N] {
    var(name).map_or(default, |v| {
        let v: Vec<f64> = v.split(',').map(|v| v.trim().parse().unwrap()).collect();
        v.try_into().unwrap()
    })
}

/// `LEAD` frames, the last `BURST` of them saved, then the same view at rest (settled.png).
/// still: camera fixed; strafe: it goes sideways; both with leaves and water moving.
/// follow: object and camera move together; pass: the object alone. All movement ends at the same place.
fn burst(
    gpu: &Gpu,
    renderer: &mut HelioRenderer,
    state: &mut ui_level_editor::LevelEditorState,
    target: &wgpu::Texture,
    base: EditorCameraState,
    kind: &str,
    out: &std::path::Path,
) {
    use ui_level_editor::commands::{execute_command, SceneCommand};
    std::fs::create_dir_all(out).unwrap();
    let object = var("UPSCALER_BENCH_OBJECT");
    let object_end = numbers("UPSCALER_BENCH_OBJECT_END", [0.0; 3]);
    let object_step = numbers("UPSCALER_BENCH_OBJECT_STEP", [0.0, 0.0, -0.25]);
    let [fx, fy, fz, fyaw, fpitch] = numbers("UPSCALER_BENCH_FOLLOW", [0.0, 2.6, 6.5, 0.0, -0.2]);
    let strafe = numbers("UPSCALER_BENCH_STRAFE", [0.05])[0];
    let (sin, cos) = f64::from(base.yaw).sin_cos();
    let moves_object = matches!(kind, "follow" | "pass");
    let mut place = |back: f64| {
        let at = |i: usize| object_end[i] - object_step[i] * back;
        if moves_object {
            let id = object.clone().expect("UPSCALER_BENCH_OBJECT");
            let _ = execute_command(
                state,
                SceneCommand::SetTransform {
                    id,
                    position: Some([at(0), at(1), at(2)]),
                    rotation: None,
                    scale: None,
                },
            );
        }
        match kind {
            "still" | "pass" => base,
            "strafe" => EditorCameraState {
                position: [
                    base.position[0] - cos * strafe * back,
                    base.position[1],
                    base.position[2] - sin * strafe * back,
                ],
                ..base
            },
            "follow" => EditorCameraState {
                position: [at(0) + fx, at(1) + fy, at(2) + fz],
                yaw: fyaw as f32,
                pitch: fpitch as f32,
            },
            _ => panic!("no burst {kind}"),
        }
    };
    let camera = place(LEAD as f64);
    for i in 0..LEAD {
        gpu.frame(renderer, target, camera, i);
    }
    renderer.editor_mailbox().set_viewport_realtime(true);
    let mut saved = Vec::new();
    for i in 0..LEAD {
        let camera = place((LEAD - 1 - i) as f64);
        gpu.frame(
            renderer,
            target,
            camera,
            if kind == "still" { i } else { 1 },
        );
        if i >= LEAD - BURST {
            saved.push(gpu.read(target));
        }
    }
    renderer.editor_mailbox().set_viewport_realtime(false);
    let camera = place(0.0);
    for i in 0..LEAD * 2 {
        gpu.frame(renderer, target, camera, i);
    }
    gpu.read(target).save(out.join("settled.png"));
    std::thread::scope(|scope| {
        for (i, picture) in saved.iter().enumerate() {
            scope.spawn(move || picture.save(out.join(format!("{i:02}.png"))));
        }
    });
}

fn load(path: PathBuf) -> Picture {
    let image = image::open(&path)
        .unwrap_or_else(|e| panic!("{path:?}: {e}"))
        .to_rgb8();
    Picture {
        size: [image.width() as usize, image.height() as usize],
        rgb: image.into_raw().into_iter().map(f32::from).collect(),
    }
}

/// How much more the steps between neighbours are at their worst place of 8 than on average, across and down
/// (1 = no pattern).
fn grid(picture: &Picture) -> [f64; 2] {
    let [w, h] = picture.size;
    let (mut x8, mut y8) = ([0.0f64; 8], [0.0f64; 8]);
    let at = |x: usize, y: usize| f64::from(picture.rgb[(y * w + x) * 3 + 1]);
    for y in 0..h / 8 * 8 - 8 {
        for x in 0..w / 8 * 8 - 8 {
            x8[x % 8] += (at(x, y) - at(x + 1, y)).abs();
            y8[y % 8] += (at(x, y) - at(x, y + 1)).abs();
        }
    }
    [x8, y8].map(|v| v.iter().copied().fold(0.0, f64::max) * 8.0 / v.iter().sum::<f64>().max(1e-9))
}

/// The tile where two pictures differ most, of both and at rest, side by side: before, after, settled after.
fn sheet(before: &Picture, after: &Picture, settled: &Picture) -> Picture {
    const TILE: [usize; 2] = [480, 360];
    let [w, h] = before.size;
    let apart = |x0: usize, y0: usize| -> f64 {
        (y0..y0 + TILE[1])
            .step_by(2)
            .map(|y| {
                let (from, to) = ((y * w + x0) * 3, (y * w + x0 + TILE[0]) * 3);
                before.rgb[from..to]
                    .iter()
                    .zip(&after.rgb[from..to])
                    .map(|(a, b)| f64::from((a - b).abs()))
                    .sum::<f64>()
            })
            .sum()
    };
    let (_, x0, y0) = (0..=(h - TILE[1]) / 120)
        .flat_map(|y| (0..=(w - TILE[0]) / 120).map(move |x| (x * 120, y * 120)))
        .map(|(x, y)| (apart(x, y), x, y))
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .unwrap();
    let rgb = (y0..y0 + TILE[1])
        .flat_map(|y| {
            [before, after, settled].into_iter().flat_map(move |p| {
                p.rgb[(y * w + x0) * 3..(y * w + x0 + TILE[0]) * 3]
                    .iter()
                    .copied()
            })
        })
        .collect();
    Picture {
        size: [TILE[0] * 3, TILE[1]],
        rgb,
    }
}

/// TSR_LEVELS: folder with before, after and before2, each <level>/<quality>/<burst>/NN.png. No graphics card.
#[test]
#[ignore = "compares pictures that were drawn"]
fn compare_bursts() {
    let root = PathBuf::from(var("TSR_LEVELS").expect("TSR_LEVELS"));
    let sheets = PathBuf::from(var("TSR_SHEETS").expect("TSR_SHEETS"));
    std::fs::create_dir_all(&sheets).unwrap();
    println!("level quality burst | change a frame: before after again | before to after, before to again | from settled: before after again | detail: before after | grid across: before after | grid down: before after");
    let folders = |p: &std::path::Path| {
        let mut v: Vec<PathBuf> = std::fs::read_dir(p)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.is_dir())
            .collect();
        v.sort();
        v
    };
    let mut bursts = Vec::new();
    for level in folders(&root.join("after")) {
        for quality in folders(&level) {
            bursts.extend(folders(&quality));
        }
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let rows = std::sync::Mutex::new(BTreeMap::new());
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(burst) = bursts.get(i) else { break };
                let name = burst.strip_prefix(root.join("after")).unwrap();
                let name = name.to_string_lossy().replace('\\', "/");
                let sides = ["before", "after", "before2"].map(|side| {
                    let dir = root.join(side).join(&name);
                    dir.join("settled.png").is_file().then(|| {
                        let frames: Vec<Picture> = (0..BURST)
                            .map(|i| load(dir.join(format!("{i:02}.png"))))
                            .collect();
                        (frames, load(dir.join("settled.png")))
                    })
                });
                let of = |f: &dyn Fn(&Vec<Picture>, &Picture) -> f32| {
                    sides.each_ref().map(|s| s.as_ref().map_or(f32::NAN, |(a, b)| f(a, b)))
                };
                let change = of(&|f, _| {
                    f.windows(2).map(|p| p[0].difference(&p[1])).sum::<f32>() / (BURST - 1) as f32
                });
                let settled = of(&|f, s| f[BURST - 1].difference(s));
                let detail = of(&|f, _| f[BURST - 1].contrast());
                let apart = |a: usize, b: usize| match (&sides[a], &sides[b]) {
                    (Some(a), Some(b)) => {
                        a.0.iter().zip(&b.0).map(|(a, b)| a.difference(b)).sum::<f32>()
                            / BURST as f32
                    }
                    _ => f32::NAN,
                };
                let grids = sides
                    .each_ref()
                    .map(|s| s.as_ref().map_or([f64::NAN; 2], |(f, _)| grid(&f[BURST - 1])));
                if let (Some(a), Some(b)) = (&sides[0], &sides[1]) {
                    let file = name.replace('/', "-");
                    sheet(&a.0[BURST - 1], &b.0[BURST - 1], &b.1)
                        .save(sheets.join(format!("{file}.png")));
                    if name.contains("performance") {
                        let whole = b.0[BURST - 1].halved();
                        whole.save(sheets.join(format!("whole-{file}.jpg")));
                    }
                }
                rows.lock().unwrap().insert(name.clone(), format!(
                    "{name} | {:.3} {:.3} {:.3} | {:.3}, {:.3} | {:.3} {:.3} {:.3} | {:.3} {:.3} | {:.3} {:.3} | {:.3} {:.3}",
                    change[0], change[1], change[2], apart(0, 1), apart(0, 2), settled[0], settled[1], settled[2],
                    detail[0], detail[1], grids[0][0], grids[1][0], grids[0][1], grids[1][1],
                ));
            });
        }
    });
    for row in rows.into_inner().unwrap().values() {
        println!("{row}");
    }
}

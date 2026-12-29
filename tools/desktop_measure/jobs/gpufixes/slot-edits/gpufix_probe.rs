//! LOCAL CHECK ONLY (never committed): real frames for Helio 519 and Fog 61.
//! MODE = fog | fogtime | jitter | motion | hue, see `main`.
mod common;

use common::*;
use glam::{Mat4, Vec3};
use helio::{Camera, Renderer, RendererBuilder, RendererConfig};
use helio_mesh_host::StaticObjectComponent;
use helio_pass_postprocess::PostProcessSettings;
use helio_pass_volumetric_fog::host_rows::GlobalFogComponent;
use pulsar_scenedb::{Entity, SceneDb};
use std::sync::Arc;

fn num(name: &str, default: f32) -> f32 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}
fn text(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.into())
}

struct Host {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    db: SceneDb,
    renderer: Renderer,
    target: wgpu::Texture,
    rays: Option<helio_mesh_host::ray_tracing::SceneDbRayTracing>,
    size: (u32, u32),
}

impl Host {
    fn new(gi: bool) -> Self {
        let (device, queue) = headless_gpu();
        let info = device.adapter_info();
        println!("[gpu] {} / {:?} / {} {}", info.name, info.backend, info.driver, info.driver_info);
        let size = (num("W", 1280.0) as u32, num("H", 720.0) as u32);
        let mut config = RendererConfig::new(size.0, size.1, wgpu::TextureFormat::Rgba8UnormSrgb);
        config = match text("TSR", "off").as_str() {
            "native" => config.with_tsr_quality(helio::TsrQuality::Native),
            "quality" => config.with_tsr_quality(helio::TsrQuality::Quality),
            "performance" => config.with_tsr_quality(helio::TsrQuality::Performance),
            _ => config.with_render_scale(1.0),
        };
        config.debug_mode = num("DEBUG", 0.0) as u32;
        let db = new_scene_db_with_gpu_mirror(&device, &queue);
        let mut features = helio_feature_api::FeatureSet::new()
            .with(helio_pass_volumetric_fog::FogFeature)
            .with(helio_pass_post_volumes::PostVolumesFeature)
            .with(helio_pass_sky::SkyFeature);
        if gi {
            features = features.with(helio_pass_gi::GiFeature);
        }
        let graph = helio_mesh_host::presets::with(helio_presets::Preset::Deferred, &features);
        let mut renderer = RendererBuilder::new(config.clone(), scene_db_handle(&db))
            .with_external_device()
            .with_graph(graph)
            .build(device.clone(), queue.clone(), size.0, size.1, config.surface_format);
        renderer.set_frame_delta_override(Some(1.0 / 60.0));
        renderer.set_editor_overlay_visibility(false, false);
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("gpufix target"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let rays = device
            .features()
            .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
            .then(|| helio_mesh_host::ray_tracing::SceneDbRayTracing::partial(device.clone(), queue.clone()));
        Self { device, queue, db, renderer, target, rays, size }
    }

    fn render(&mut self, camera: &Camera) {
        flush_scene_db(&self.db, &self.queue);
        if let Some(rays) = &mut self.rays {
            match rays.prepare(&self.db.world) {
                Ok(_) => rays.publish(&mut self.renderer),
                Err(error) => log::warn!("scene rays: {error}"),
            }
        }
        let view = self.target.create_view(&Default::default());
        self.renderer.render(camera, &view).expect("frame");
    }

    /// One frame, everything it needs compiled before it, finished after it.
    fn render_settled(&mut self, camera: &Camera) {
        while helio_core::compile::in_flight() > 0 {
            std::thread::yield_now();
        }
        self.render(camera);
        self.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        while helio_core::compile::in_flight() > 0 {
            std::thread::yield_now();
        }
    }

    fn pixels(&self) -> Vec<u8> {
        let (w, h) = self.size;
        let row = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let back = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpufix readback"),
            size: u64::from(row * h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            self.target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &back,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.queue.submit([encoder.finish()]);
        back.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        self.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let padded = back.slice(..).get_mapped_range().unwrap().to_vec();
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h as usize {
            out.extend_from_slice(&padded[y * row as usize..][..(w * 4) as usize]);
        }
        out
    }

    fn save(&self, pixels: &[u8], name: &str) {
        let path = format!("{}/{name}.png", text("OUT", "."));
        image::save_buffer(&path, pixels, self.size.0, self.size.1, image::ColorType::Rgba8).unwrap();
    }

    fn camera(&self, eye: Vec3, forward: Vec3) -> Camera {
        Camera::perspective_look_at(
            eye, eye + forward, Vec3::Y, std::f32::consts::FRAC_PI_4,
            self.size.0 as f32 / self.size.1 as f32, 0.1, 500.0,
        )
    }

    fn material(&mut self, color: [f32; 3]) -> Entity {
        spawn_material(&mut self.db.world, make_material([color[0], color[1], color[2], 1.0], 0.85, 0.0, [0.0; 3], 0.0))
    }

    fn object(&mut self, mesh: Entity, material: Entity, at: Vec3, radius: f32) -> Entity {
        spawn_object(&mut self.db.world, mesh, material, Mat4::from_translation(at), radius).expect("object")
    }
}

/// Mean and largest 16x16-tile mean of |a - b| (0..255), and the share of pixels that changed by over 8.
fn difference(a: &[u8], b: &[u8], w: usize, h: usize) -> (f64, f64, f64) {
    let (tw, th) = (w.div_ceil(16), h.div_ceil(16));
    let mut tiles = vec![(0f64, 0u32); tw * th];
    let (mut sum, mut over) = (0f64, 0u64);
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 4;
            let d: u32 = (0..3).map(|c| a[i + c].abs_diff(b[i + c]) as u32).sum();
            let d = f64::from(d) / 3.0;
            sum += d;
            over += u64::from(d > 8.0);
            let t = &mut tiles[y / 16 * tw + x / 16];
            t.0 += d;
            t.1 += 1;
        }
    }
    let n = (w * h) as f64;
    (sum / n, tiles.iter().map(|t| t.0 / f64::from(t.1)).fold(0.0, f64::max), over as f64 / n)
}

const TO_SUN: [f32; 3] = [0.8, 0.45, 0.3];
fn sun(host: &mut Host, color: [f32; 3], intensity: f32, fog: bool) {
    let d = -Vec3::from_array(TO_SUN).normalize();
    let mut light = volumetric_light(directional_light(d.to_array(), color, intensity), SHADOW_BASES[0]);
    if !fog {
        light.god_rays_enabled = 0;
    }
    spawn_light(&mut host.db.world, light);
}

/// The volumetric fog demo's colonnade.
fn hall(host: &mut Host) {
    let stone = host.material([0.62, 0.60, 0.58]);
    let floor = spawn_mesh(&mut host.db.world, plane_mesh([0.0; 3], 40.0));
    host.object(floor, stone, Vec3::ZERO, 57.0);
    let roof = spawn_mesh(&mut host.db.world, box_mesh([0.0; 3], [8.0, 0.3, 22.0]));
    host.object(roof, stone, Vec3::new(0.0, 9.0, 0.0), 24.0);
    let pillar = spawn_mesh(&mut host.db.world, box_mesh([0.0; 3], [0.7, 4.5, 0.7]));
    for i in 0..=11 {
        for side in [-7.0, 7.0] {
            host.object(pillar, stone, Vec3::new(side, 4.5, -22.0 + 4.0 * i as f32), 4.7);
        }
    }
}

fn haze(host: &mut Host) {
    let medium = GlobalFogComponent { extinction: 0.04, albedo: [0.62, 0.70, 0.85], anisotropy: 0.35, height_falloff: 0.25, ..Default::default() };
    spawn_local_fog(&mut host.db.world, [-9.0, 0.0, -24.0], [9.0, 10.0, 24.0], medium, 1.5);
    let dense = GlobalFogComponent { extinction: 0.08, albedo: [0.75, 0.80, 0.95], anisotropy: 0.7, ..Default::default() };
    spawn_local_fog(&mut host.db.world, [-7.0, 0.0, -6.0], [7.0, 9.0, 6.0], dense, 4.0);
    set_volumetric_quality(&mut host.db.world, num("QUALITY", 1.0) as u32, 120.0);
}

/// `n` coloured lamps through the hall, all scattering in the fog.
fn lamps(host: &mut Host, n: usize) {
    // R3 sequence: evenly spread, the same every run.
    let golden = [0.819_172_5_f64, 0.671_043_6, 0.549_700_5];
    let range = num("RANGE", 3.0);
    for i in 0..n {
        let u: Vec<f32> = golden.iter().map(|g| (0.5 + g * (i as f64 + 1.0)).fract() as f32).collect();
        let hue = i as f32 * 0.618_034 * std::f32::consts::TAU;
        let color = [0.0, 2.094, 4.189].map(|o: f32| 0.55 + 0.45 * (hue + o).cos());
        let position = [(u[0] - 0.5) * 13.0, 0.4 + u[1] * 8.0, (u[2] - 0.5) * 42.0];
        let mut light = helio_light_api::GpuLight {
            position_range: [position[0], position[1], position[2], range],
            direction_outer: [0.0, 0.0, -1.0, 0.0],
            color_intensity: [color[0], color[1], color[2], num("LAMP", 24.0) / (n as f32).sqrt()],
            shadow_index: u32::MAX,
            light_type: helio_light_api::LightType::Point as u32,
            ..Default::default()
        };
        light.god_rays_enabled = 1;
        light.god_rays_density = 1.0;
        light.god_rays_weight = 1.0;
        light.god_rays_exposure = 1.0;
        light.god_rays_decay = 1.0;
        spawn_light(&mut host.db.world, light);
    }
}

fn wanted(frame: u32) -> bool {
    text("SAVE", "").split(',').any(|r| match r.split_once('-') {
        Some((a, b)) => (a.parse().unwrap_or(1)..=b.parse().unwrap_or(0)).contains(&frame),
        None => r.parse() == Ok(frame),
    })
}

/// Renders frames 0..FRAMES, prints each frame's change and saves those in SAVE.
fn sequence(host: &mut Host, mut step: impl FnMut(&mut Host, u32) -> Camera) {
    let (w, h) = (host.size.0 as usize, host.size.1 as usize);
    let mut last: Option<Vec<u8>> = None;
    for frame in 0..num("FRAMES", 60.0) as u32 {
        let camera = step(host, frame);
        host.render_settled(&camera);
        let now = host.pixels();
        if let Some(last) = &last {
            let (mean, tile, over) = difference(last, &now, w, h);
            println!("[change] {frame} {mean:.5} {tile:.4} {over:.6}");
        }
        if wanted(frame) {
            host.save(&now, &format!("f{frame:04}"));
        }
        last = Some(now);
    }
}

fn fog(time: bool) {
    let mut host = Host::new(false);
    hall(&mut host);
    haze(&mut host);
    sun(&mut host, [1.0, 0.9, 0.75], 4.0, true);
    lamps(&mut host, num("LIGHTS", 256.0) as usize);
    let camera = host.camera(Vec3::new(0.0, 2.0, 16.0), Vec3::new(0.0, -0.05, -1.0));
    if !time {
        return sequence(&mut host, |_, _| camera.clone());
    }
    for _ in 0..40 {
        host.render_settled(&camera);
    }
    // Pipelined: at most two frames ahead of the GPU, as a game with a swap chain runs.
    let mut inflight = std::collections::VecDeque::new();
    let mut times: Vec<(&'static str, Vec<f32>)> = Vec::new();
    let mut seen = None;
    let (warm, frames) = (num("WARM", 300.0) as u32, num("FRAMES", 1500.0) as u32);
    let start = std::time::Instant::now();
    for frame in 0..warm + frames {
        host.render(&camera);
        inflight.push_back(host.queue.submit([]));
        if inflight.len() > 2 {
            let index = inflight.pop_front().unwrap();
            host.device.poll(wgpu::PollType::Wait { submission_index: index, timeout: None }).unwrap();
        }
        let snapshot = host.renderer.timing_snapshot();
        if frame < warm || snapshot.gpu_frame_index.is_none() || snapshot.gpu_frame_index == seen {
            continue;
        }
        seen = snapshot.gpu_frame_index;
        for pass in &snapshot.passes {
            let Some(ms) = pass.gpu_ms else { continue };
            match times.iter_mut().find(|t| t.0 == pass.name) {
                Some(t) => t.1.push(ms),
                None => times.push((pass.name, vec![ms])),
            }
        }
    }
    println!("[run] {} frames in {:.2} s", warm + frames, start.elapsed().as_secs_f32());
    for (name, t) in &mut times {
        t.sort_by(f32::total_cmp);
        let at = |q: f32| t[((t.len() - 1) as f32 * q) as usize];
        let mean = t.iter().sum::<f32>() / t.len() as f32;
        println!("[time] {name}|{:.5}|{mean:.5}|{:.5}|{:.5}|{}", at(0.5), at(0.1), at(0.9), t.len());
    }
}

/// The hall without fog, thin bars before it, TSR on; the camera still (SPEED 0) or gliding sideways.
fn jitter() {
    let mut host = Host::new(false);
    hall(&mut host);
    let bar = spawn_mesh(&mut host.db.world, box_mesh([0.0; 3], [0.012, 1.6, 0.012]));
    let rail = spawn_mesh(&mut host.db.world, box_mesh([0.0; 3], [6.0, 0.012, 0.012]));
    let [dark, light] = [[0.04; 3], [0.85, 0.8, 0.7]].map(|c| host.material(c));
    for i in 0..60 {
        host.object(bar, if i % 2 == 0 { dark } else { light }, Vec3::new(-6.0 + 0.2 * i as f32, 1.6, 4.0), 1.7);
    }
    for i in 0..8 {
        host.object(rail, dark, Vec3::new(0.0, 0.2 + 0.4 * i as f32, 3.9), 6.1);
    }
    sun(&mut host, [1.0, 0.9, 0.75], 4.0, false);
    let speed = num("SPEED", 0.0) / 60.0;
    sequence(&mut host, |host, frame| {
        host.camera(Vec3::new(-1.0 + speed * frame as f32, 2.0, 14.0), Vec3::new(0.05, -0.05, -1.0))
    });
}

/// Backwards along two rows of coloured blocks SIDE metres to the left (still) and right (each moves by itself).
fn motion() {
    let mut host = Host::new(false);
    hall(&mut host);
    let side = num("SIDE", 0.3);
    let block = spawn_mesh(&mut host.db.world, box_mesh([0.0; 3], [0.05, 0.24, 0.24]));
    let paints: Vec<Entity> = [[0.8, 0.1, 0.08], [0.1, 0.6, 0.15], [0.1, 0.2, 0.8], [0.8, 0.7, 0.1], [0.7, 0.7, 0.7]]
        .into_iter().map(|c| host.material(c)).collect();
    let mut moving = Vec::new();
    for k in 0..160 {
        for j in 0..6 {
            let at = Vec3::new(side + 0.05, 0.75 + 0.5 * j as f32, -20.0 + 0.5 * k as f32);
            let paint = paints[(k * 2 + j * 3) % 5];
            moving.push((host.object(block, paint, at, 0.36), at));
            host.object(block, paint, Vec3::new(-at.x, at.y, at.z), 0.36);
        }
    }
    sun(&mut host, [1.0, 0.95, 0.9], 4.0, false);
    if num("BLUR", 0.0) > 0.0 {
        let mut post = PostProcessSettings::default();
        post.motion_blur_enabled = true;
        post.motion_blur_amount = num("BLUR", 0.0);
        host.renderer.set_scene_payload(&helio_pass_postprocess::POST_BASELINE, Arc::new(post));
    }
    let speed = num("SPEED", 5.0) / 60.0;
    sequence(&mut host, |host, frame| {
        // Each moving block bobs by 2 mm a frame at most, so its rows carry last frame's place.
        for (entity, at) in &moving {
            let bob = |f: f32| *at + Vec3::Y * 0.02 * (f * 0.1 + at.z).sin();
            let (now, before) = (bob(frame as f32), bob(frame as f32 - 1.0));
            if let Some(mut row) = host.db.world.get_mut::<StaticObjectComponent>(*entity) {
                row.transform = Mat4::from_translation(now).to_cols_array_2d();
                row.prev_transform = Mat4::from_translation(before).to_cols_array_2d();
                row.bounds = [now.x, now.y, now.z, 0.36];
            }
        }
        host.camera(Vec3::new(0.0, 1.7, -18.0 + speed * frame as f32), -Vec3::Z)
    });
}

/// Six colours over six greys under white light. HUE degrees; LUT = off | none (a LUT asked for, none given) | built.
fn hue() {
    let mut host = Host::new(false);
    let block = spawn_mesh(&mut host.db.world, box_mesh([0.0; 3], [0.45, 0.45, 0.1]));
    let colors = [[0.7, 0.06, 0.05], [0.7, 0.35, 0.05], [0.6, 0.6, 0.06], [0.06, 0.5, 0.1], [0.05, 0.15, 0.7], [0.45, 0.06, 0.5]];
    for (i, c) in colors.into_iter().enumerate() {
        let paint = host.material(c);
        host.object(block, paint, Vec3::new(i as f32 - 2.5, 0.5, 0.0), 0.7);
        let paint = host.material([[0.02, 0.06, 0.15, 0.3, 0.55, 0.9][i]; 3]);
        host.object(block, paint, Vec3::new(i as f32 - 2.5, -0.5, 0.0), 0.7);
    }
    let light = directional_light([0.0, -0.3, -0.95], [1.0; 3], num("SUN", 3.0));
    spawn_light(&mut host.db.world, light);
    let mut post = PostProcessSettings::default();
    post.hue_shift = num("HUE", 0.0);
    let lut = text("LUT", "off");
    if lut != "off" {
        post.lut_platform = 1;
        post.lut_intensity = 1.0;
    }
    if lut == "built" {
        let settings = host.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpufix lut settings"),
            size: std::mem::size_of::<helio_pass_postprocess::GpuPostProcessUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        host.queue.write_buffer(&settings, 0, bytemuck::bytes_of(&post.to_gpu()));
        let mut builder = helio_pass_postprocess::LutBuilder::new(&host.device, 16);
        assert!(builder.build_if_needed(&host.device, &host.queue, &settings, 1));
        host.renderer.set_feature(helio_pass_postprocess::ColorGradingLut(builder.lut_view().clone()));
    }
    host.renderer.set_scene_payload(&helio_pass_postprocess::POST_BASELINE, Arc::new(post));
    sequence(&mut host, |host, _| host.camera(Vec3::new(0.0, 0.0, 5.0), -Vec3::Z));
}

/// `compare <dir a> <dir b>`: every PNG below both, by relative path: mean |a-b|, worst 16x16 tile,
/// worst pixel (all 0..255) and share of changed pixels. Read at 16 bits.
fn compare(a: &std::path::Path, b: &std::path::Path) {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "png")
                && !path.file_name().unwrap().to_string_lossy().starts_with("difference_")
            {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(a, &mut files);
    files.sort();
    for file in files {
        let name = file.strip_prefix(a).unwrap();
        let other = b.join(name);
        if !other.exists() {
            println!("{}|missing", name.display());
            continue;
        }
        let (x, y) = (image::open(&file).unwrap().to_rgb16(), image::open(&other).unwrap().to_rgb16());
        if x.dimensions() != y.dimensions() {
            println!("{}|size differs", name.display());
            continue;
        }
        let (w, h) = (x.width() as usize, x.height() as usize);
        let tw = w.div_ceil(16);
        let mut tiles = vec![(0f64, 0u32); tw * h.div_ceil(16)];
        let (mut sum, mut worst, mut changed) = (0f64, 0f64, 0u64);
        for (i, (p, q)) in x.pixels().zip(y.pixels()).enumerate() {
            let d = (0..3).map(|c| f64::from(p[c].abs_diff(q[c]))).sum::<f64>() / 3.0 / 257.0;
            sum += d;
            worst = worst.max(d);
            changed += u64::from(d > 0.0);
            let t = &mut tiles[i / w / 16 * tw + i % w / 16];
            t.0 += d;
            t.1 += 1;
        }
        let n = (w * h) as f64;
        let tile = tiles.iter().map(|t| t.0 / f64::from(t.1)).fold(0.0, f64::max);
        println!("{}|{:.5}|{tile:.4}|{worst:.3}|{:.5}", name.display(), sum / n, changed as f64 / n);
    }
}

fn main() {
    env_logger::init();
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == "compare") {
        return compare(args[2].as_ref(), args[3].as_ref());
    }
    std::fs::create_dir_all(text("OUT", ".")).unwrap();
    match text("MODE", "fog").as_str() {
        "fog" => fog(false),
        "fogtime" => fog(true),
        "jitter" => jitter(),
        "motion" => motion(),
        "hue" => hue(),
        other => panic!("MODE={other}"),
    }
}

//! Where the resident texture bytes of a level go, and when streaming settles.
//!
//! The same headless run as `texture_feedback_end_to_end` (a project's level is
//! loaded as the editor loads it, the editor's renderer draws it, the feedback
//! passes name what the views read, the residency trims to it), with the
//! measurement the plan's issue R-1 asks for:
//!
//! - **Time series**, once a second: native and resident bytes, uploads in
//!   flight, textures with a demand, whether any asset work is pending. From it
//!   the run reports the time to the first frame, to the level's assets being
//!   whole, and to *settled* (resident bytes within 5 percent of their final
//!   value for the rest of the run).
//! - **Attribution**, every `RES_INTERVAL` seconds and at the end: every
//!   texture's resident bytes split by why they are held (the floor tier,
//!   demanded levels, the margin level, held finer than the demand, a texture no
//!   view ever named), in the bytes of the device's real format and in BC7
//!   terms, plus what each policy knob would change (a what-if computed from the
//!   same rows, nothing is re-run).
//!
//! Settings (environment): `RES_PROJECT` / `RES_LEVEL` (else the voxel
//! reference project's Coin Town), `RES_SECONDS` (default 120), `RES_INTERVAL`
//! (default 20), `RES_BC` (1: ask for BC7 like the editor's device does, the
//! default; 0: the feedback test's RGBA8 device), `RES_SET`
//! (`streaming.key=value;texture_feedback.key=s:text`, a `s:` prefix sets a text value, project settings applied
//! before the level loads), `RES_CSV` (one row per texture at the end),
//! `RES_PIPELINE` (a pipeline id such as `helio.forward_only`, default the deferred one), `RES_SIZE` (frame size, default 960, the feedback test's).

use crate::common::session::session;

use installed_plugins as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_backend::scene::RuntimeLevel;
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use helio_textures::texture_report::{TextureRow, TextureSnapshot};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

fn project() -> Option<(PathBuf, PathBuf)> {
    if let (Ok(project), Ok(level)) = (std::env::var("RES_PROJECT"), std::env::var("RES_LEVEL")) {
        return Some((project.into(), level.into()));
    }
    let project = PathBuf::from(r"C:\Users\redst\Downloads\voxel-reference-project");
    let level = project.join("scene").join("coin_town.level");
    level.exists().then_some((project, level))
}

fn env_u64(key: &str, default: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

/// Bytes of level `level` of a `width` x `height` chain, in BC7 (16 bytes a 4x4 block) or RGBA8.
fn level_bytes(width: u32, height: u32, level: u32, bc7: bool) -> u64 {
    let w = (width >> level).max(1) as u64;
    let h = (height >> level).max(1) as u64;
    if bc7 {
        w.div_ceil(4) * h.div_ceil(4) * 16
    } else {
        w * h * 4
    }
}

/// Bytes of levels `from..to` of the chain.
fn range_bytes(row: &TextureRow, from: u32, to: u32, bc7: bool) -> u64 {
    (from..to.max(from))
        .map(|l| level_bytes(row.native_size.0, row.native_size.1, l, bc7))
        .sum()
}

/// The level whose longest side is the floor size (the same rule as the policy's floor).
fn floor_level(row: &TextureRow, coarse: u32) -> u32 {
    let longest = row.native_size.0.max(row.native_size.1);
    let mut level = 0;
    while (longest >> (level + 1)) >= coarse {
        level += 1;
    }
    level.min(row.total_levels.saturating_sub(1))
}

#[derive(Default, Clone, Copy)]
struct Buckets {
    /// Levels at and under the floor (always held when a texture is resident).
    tail: u64,
    /// A texture no view has ever named, levels finer than the floor.
    unnamed: u64,
    /// A named texture: levels the measurement needs (no margin).
    needed: u64,
    /// A named texture: the margin level on top of what is needed.
    margin: u64,
    /// A named texture: finer than the demand's level (a hold, an upload in flight, a stale demand).
    above_demand: u64,
    /// The part of `above_demand` where the texture was last named more than twice the
    /// shrink delay ago and holds more than the floor: a texture that was never trimmed.
    stale: u64,
    /// What the floor would save at a smaller size (the 128 level removed from every tail).
    tail_128: u64,
}

struct Attribution {
    actual: Buckets,
    bc7: Buckets,
    named: usize,
    unnamed: usize,
    stale: usize,
    at_floor: usize,
    sizes: std::collections::BTreeMap<(u32, u32), (usize, u64, u64)>,
}

fn attribute(snapshot: &TextureSnapshot, coarse: u32, margin: u32, delay_ms: u64) -> Attribution {
    let mut out = Attribution {
        actual: Buckets::default(),
        bc7: Buckets::default(),
        named: 0,
        unnamed: 0,
        stale: 0,
        at_floor: 0,
        sizes: Default::default(),
    };
    for row in &snapshot.rows {
        let Some(first) = row.first_level else {
            continue;
        };
        if row.resident_bytes == 0 {
            continue;
        }
        let total = row.total_levels;
        let floor = floor_level(row, coarse);
        let real_bc7 = row.bc7
            || matches!(
                row.format,
                Some(wgpu::TextureFormat::Bc7RgbaUnorm | wgpu::TextureFormat::Bc7RgbaUnormSrgb)
            );
        for (buckets, bc7) in [(&mut out.actual, real_bc7), (&mut out.bc7, true)] {
            let b = |from: u32, to: u32| range_bytes(row, from, to, bc7);
            buckets.tail += b(first.max(floor), total);
            buckets.tail_128 += b(first.max(floor), floor + 1);
            match row.demand {
                None => buckets.unnamed += b(first, floor),
                Some(demand) => {
                    let d = demand.level;
                    let needed_from = if d < floor { d + margin } else { floor }.min(floor);
                    buckets.needed += b(first.max(needed_from), floor);
                    buckets.margin += b(first.max(d), first.max(needed_from));
                    if first < d {
                        let held = b(first, d.min(floor));
                        buckets.above_demand += held;
                        if row.pending.is_none() && demand.age_ms >= 2 * delay_ms {
                            buckets.stale += held;
                        }
                    }
                }
            }
        }
        match row.demand {
            None => out.unnamed += 1,
            Some(demand) => {
                out.named += 1;
                if first < demand.level.min(floor)
                    && row.pending.is_none()
                    && demand.age_ms >= 2 * delay_ms
                {
                    out.stale += 1;
                }
            }
        }
        if first >= floor {
            out.at_floor += 1;
        }
        let entry = out.sizes.entry(row.native_size).or_insert((0, 0, 0));
        entry.0 += 1;
        entry.1 += row.resident_bytes;
        entry.2 += range_bytes(row, first, total, true);
    }
    out
}

fn print_buckets(label: &str, b: &Buckets) {
    let sum = b.tail + b.unnamed + b.needed + b.margin + b.above_demand;
    eprintln!(
        "RES_BREAKDOWN {label:<8} total={:8.1} MiB | floor-tail={:7.1} unnamed={:7.1} needed={:7.1} margin={:7.1} above-demand={:7.1} (of which stale={:7.1}) | tail-without-its-128-level={:6.1}",
        mib(sum),
        mib(b.tail),
        mib(b.unnamed),
        mib(b.needed),
        mib(b.margin),
        mib(b.above_demand),
        mib(b.stale),
        mib(b.tail - b.tail_128),
    );
}

#[test]
fn residency_attribution_and_settle_time() {
    let _session = session();
    let Some((project, level)) = project() else {
        eprintln!("RES_PROJECT/RES_LEVEL unset and no reference project; skipping");
        return;
    };
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        assert!(
            std::env::var("PULSAR_REQUIRE_GPU").as_deref() != Ok("1"),
            "no adapter"
        );
        eprintln!("no adapter; skipping");
        return;
    };
    let mut features = helio::required_wgpu_features(adapter.features());
    if env_u64("RES_BC", 1) == 1 {
        // The editor's device asks for BC (`render_runtimes/device.rs`); the feedback test's does not.
        features |= adapter.features() & wgpu::Features::TEXTURE_COMPRESSION_BC;
    }
    eprintln!(
        "RES_DEVICE bc={}",
        features.contains(wgpu::Features::TEXTURE_COMPRESSION_BC)
    );
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("residency attribution"),
        required_features: features,
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        experimental_features: helio::required_experimental_features(features),
        ..Default::default()
    }))
    .unwrap();
    let errors = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    {
        let errors = Arc::clone(&errors);
        device.on_uncaptured_error(Arc::new(move |error| {
            errors.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            eprintln!("RES WGPU ERROR: {error}");
        }));
    }
    let (device, queue) = (Arc::new(device), Arc::new(queue));

    engine_state::EngineContext::new().set_global();
    {
        let config = engine_state::settings::global_config();
        pulsar_settings::project::rendering::register(config);
        pulsar_settings::project::streaming::register(config);
        if let Ok(spec) = std::env::var("RES_SET") {
            for item in spec.split(';').filter(|s| !s.trim().is_empty()) {
                let (key, value) = item
                    .split_once('=')
                    .expect("RES_SET item is owner.key=value");
                let (owner, key) = key.trim().split_once('.').expect("owner.key");
                let handle = config
                    .owner_handle(engine_state::settings::NS_PROJECT, owner)
                    .unwrap_or_else(|| panic!("no settings owner {owner}"));
                let value = value.trim();
                let result = if let Some(text) = value.strip_prefix("s:") {
                    handle.set(key, text.to_string())
                } else if let Ok(b) = value.parse::<bool>() {
                    handle.set(key, b)
                } else if let Ok(i) = value.parse::<i64>() {
                    handle.set(key, i)
                } else {
                    handle.set(key, value.to_string())
                };
                result.unwrap_or_else(|e| panic!("set {owner}.{key}: {e:?}"));
                eprintln!("RES_SET {owner}.{key}={value}");
            }
        }
    }
    engine_state::set_project_path(project.display().to_string());
    let size = env_u64("RES_SIZE", 960) as u32;

    let t0 = Instant::now();
    let prepared = RuntimeLevel::prepare_for_project(Path::new(&level)).expect("level prepares");
    let t_prepare = t0.elapsed();
    let camera = prepared.editor_camera();
    let scene: engine_backend::scene::SharedScene =
        Arc::new(parking_lot::RwLock::new(engine_backend::scene::new_scene()));
    let t1 = Instant::now();
    RuntimeLevel::apply_prepared(prepared, &mut scene.write().world).expect("level applies");
    let t_apply = t1.elapsed();
    eprintln!(
        "RES_LOAD prepare={:.2}s apply={:.2}s",
        t_prepare.as_secs_f32(),
        t_apply.as_secs_f32()
    );

    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("residency target"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&Default::default());
    let mut renderer = HelioRenderer::new(Arc::clone(&scene));
    {
        use engine_backend::subsystems::render::helio_renderer::pipelines;
        renderer
            .editor_mailbox()
            .set_render_pipeline(Some(pipelines::migrate_pipeline_id(
                std::env::var("RES_PIPELINE")
                    .unwrap_or_else(|_| pipelines::LEGACY_DEFAULT_PIPELINE.to_string()),
            )));
    }
    if let Some(camera) = camera {
        renderer.set_editor_camera_state(EditorCameraState {
            position: camera.position,
            yaw: camera.yaw,
            pitch: camera.pitch,
        });
    }

    let policy = helio_textures::texture_policy::current();
    let coarse = 128u32;
    let (margin, delay) = (policy.demand_margin_levels, policy.demand_shrink_delay_ms);
    eprintln!(
        "RES_POLICY margin={margin} shrink_delay_ms={delay} budget_mb={} evict_unseen={} unseen_s={} evict_pct={} prediction={:?} coarse={coarse}",
        policy.texture_vram_budget_mb,
        policy.evict_unseen,
        policy.evict_unseen_seconds,
        policy.evict_budget_percent,
        policy.demand_prediction,
    );

    // `RES_PROFILE=1`: the engine's profile scopes, summed by name in two windows (the load, then the steady state).
    let profile = env_u64("RES_PROFILE", 0) == 1;
    let mut events: Vec<profiling::ProfileEvent> = Vec::new();
    let mut sums: [std::collections::HashMap<String, (u64, u64, u64)>; 2] = Default::default();
    let load_window = env_u64("RES_LOAD_WINDOW", 40);
    if profile {
        profiling::clear_events();
        profiling::enable_profiling();
        profiling::submit_declarations();
    }
    let seconds = env_u64("RES_SECONDS", 120);
    let every = env_u64("RES_INTERVAL", 20);
    let start = Instant::now();
    let mut next_second = 1u64;
    let mut next_attr = every;
    // (t, native, resident, pending textures, asset work pending, with_demand)
    let mut series: Vec<(f32, u64, u64, usize, bool)> = Vec::new();
    let mut t_first_frame: Option<f32> = None;
    let mut frames = 0u64;
    let mut prev_levels: std::collections::HashMap<(u128, u64), u32> = Default::default();
    // (second, grows, trims, bytes grown) per second, from 1 s samples of every texture's first level.
    let mut churn: Vec<(u64, usize, usize, u64)> = Vec::new();
    while start.elapsed() < Duration::from_secs(seconds) {
        renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
        renderer.render_frame(&device, &queue, &view, size, size, FORMAT);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        frames += 1;
        t_first_frame.get_or_insert(start.elapsed().as_secs_f32());
        let t = start.elapsed().as_secs();
        if profile && t >= next_second {
            profiling::init_profiler().drain_pending(&mut events);
            let window = usize::from(t >= load_window);
            for event in events.drain(..) {
                let entry = sums[window].entry(event.name).or_insert((0, 0, 0));
                entry.0 += event.duration_ns;
                entry.1 += 1;
                entry.2 = entry.2.max(event.duration_ns);
            }
        }
        if t >= next_second {
            next_second = t + 1;
            let totals = pulsar_scenedb::gpu::shared_textures::totals();
            let pending_work = scene.read().world.asset_work_pending();
            let full = helio_textures::texture_report::snapshot();
            let (mut grows, mut trims, mut grown) = (0usize, 0usize, 0u64);
            for row in &full.rows {
                let Some(l) = row.first_level.filter(|_| row.resident_bytes > 0) else {
                    continue;
                };
                if let Some(old) = prev_levels.insert((row.asset.0, row.variant), l) {
                    if l < old {
                        grows += 1;
                        grown += row.resident_bytes;
                    } else if l > old {
                        trims += 1;
                    }
                }
            }
            churn.push((t, grows, trims, grown));
            let snap_pending = full.totals;
            series.push((
                start.elapsed().as_secs_f32(),
                totals.native_bytes,
                totals.resident_bytes,
                snap_pending.pending,
                pending_work,
            ));
            eprintln!(
                "RES_T t={:4.0}s native={:7.0} MiB resident={:7.0} MiB uploads_in_flight={} asset_work_pending={} demanded={} bias={} frames={frames}",
                start.elapsed().as_secs_f32(),
                mib(totals.native_bytes),
                mib(totals.resident_bytes),
                snap_pending.pending,
                pending_work,
                snap_pending.with_demand,
                helio_textures::texture_detail::detail_bias(),
            );
        }
        if t >= next_attr {
            next_attr = t + every;
            let snapshot = helio_textures::texture_report::snapshot();
            let a = attribute(&snapshot, coarse, margin, delay);
            eprintln!(
                "RES_AT t={t}s textures={} named={} unnamed={} stale={}",
                snapshot.rows.len(),
                a.named,
                a.unnamed,
                a.stale
            );
            print_buckets("actual", &a.actual);
            print_buckets("in-BC7", &a.bc7);
        }
    }

    if profile {
        profiling::disable_profiling();
        for (window, sums) in sums.iter().enumerate() {
            let mut list: Vec<_> = sums.iter().collect();
            list.sort_by_key(|(_, v)| std::cmp::Reverse(v.0));
            eprintln!(
                "RES_PROFILE window={} (scopes by total time; ms total, calls, max ms)",
                if window == 0 { "load" } else { "steady" }
            );
            for (name, (total, calls, max)) in list.iter().take(40) {
                eprintln!(
                    "RES_PROFILE   {:>10.1} {:>8} {:>8.2}  {name}",
                    *total as f64 / 1e6,
                    calls,
                    *max as f64 / 1e6
                );
            }
            for (name, (total, calls, max)) in list.iter().skip(40).filter(|(n, _)| {
                let n = n.to_lowercase();
                [
                    "texture",
                    "demand",
                    "feedback",
                    "reconcile",
                    "journal",
                    "entry",
                    "upload",
                    "pump_assets",
                    "stage",
                ]
                .iter()
                .any(|k| n.contains(k))
            }) {
                eprintln!(
                    "RES_PROFILE   {:>10.1} {:>8} {:>8.2}  {name}",
                    *total as f64 / 1e6,
                    calls,
                    *max as f64 / 1e6
                );
            }
        }
    }
    // ---- the end state ----
    let snapshot = helio_textures::texture_report::snapshot();
    let a = attribute(&snapshot, coarse, margin, delay);
    let totals = snapshot.totals.clone();
    eprintln!(
        "RES_FINAL textures={} native={:.0} MiB resident={:.0} MiB bias={} budget={:.0} MiB named={} unnamed={} stale={} at_floor={}",
        totals.textures,
        mib(totals.native_bytes),
        mib(totals.resident_bytes),
        totals.bias,
        mib(totals.budget_bytes),
        a.named,
        a.unnamed,
        a.stale,
        a.at_floor,
    );
    print_buckets("actual", &a.actual);
    print_buckets("in-BC7", &a.bc7);
    // Calibration: the attribution's total against the report's resident bytes.
    eprintln!(
        "RES_CHECK attributed_actual={:.1} MiB report_resident={:.1} MiB",
        mib(a.actual.tail
            + a.actual.unnamed
            + a.actual.needed
            + a.actual.margin
            + a.actual.above_demand),
        mib(totals.resident_bytes),
    );
    // The model's quantity: what the same demand would hold with no margin, no unnamed
    // textures above the floor, and a floor of 64.
    let named_levels = a.bc7.needed + a.bc7.tail;
    eprintln!(
        "RES_WHATIF in-BC7: now={:.1} | margin=0 -> {:.1} | unnamed at floor -> {:.1} | both -> {:.1} | + floor 64 -> {:.1} | model-like (needed + tail only) {:.1} MiB",
        mib(a.bc7.tail + a.bc7.unnamed + a.bc7.needed + a.bc7.margin + a.bc7.above_demand),
        mib(a.bc7.tail + a.bc7.unnamed + a.bc7.needed + a.bc7.above_demand),
        mib(a.bc7.tail + a.bc7.needed + a.bc7.margin + a.bc7.above_demand),
        mib(a.bc7.tail + a.bc7.needed + a.bc7.above_demand),
        mib(a.bc7.tail - a.bc7.tail_128 + a.bc7.needed + a.bc7.above_demand),
        mib(named_levels),
    );
    eprintln!("RES_SIZES (native size: textures, resident actual MiB, resident in-BC7 MiB)");
    for (size, (count, actual, bc7)) in a.sizes.iter().rev() {
        eprintln!(
            "RES_SIZE {}x{}: {count} textures, {:.1} MiB, {:.1} MiB",
            size.0,
            size.1,
            mib(*actual),
            mib(*bc7)
        );
    }
    // Histogram of the resident level.
    let mut levels: std::collections::BTreeMap<u32, (usize, u64)> = Default::default();
    for row in &snapshot.rows {
        if let Some(l) = row.first_level.filter(|_| row.resident_bytes > 0) {
            let e = levels.entry(l).or_default();
            e.0 += 1;
            e.1 += row.resident_bytes;
        }
    }
    for (l, (n, bytes)) in &levels {
        eprintln!(
            "RES_LEVEL first_level={l}: {n} textures, {:.1} MiB",
            mib(*bytes)
        );
    }
    // The demand's own age: how long ago the last request named each named texture.
    let mut ages: Vec<u64> = snapshot
        .rows
        .iter()
        .filter_map(|r| r.demand.map(|d| d.age_ms))
        .collect();
    ages.sort_unstable();
    if !ages.is_empty() {
        eprintln!(
            "RES_AGE named textures={} age_ms p50={} p90={} max={} older_than_delay={}",
            ages.len(),
            ages[ages.len() / 2],
            ages[ages.len() * 9 / 10],
            ages[ages.len() - 1],
            ages.iter().filter(|a| **a >= delay).count(),
        );
    }
    // Largest holders.
    let mut rows: Vec<&TextureRow> = snapshot
        .rows
        .iter()
        .filter(|r| r.resident_bytes > 0)
        .collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.resident_bytes));
    for row in rows.iter().take(12) {
        eprintln!(
            "RES_TOP {:>6.1} MiB {}x{} first_level={:?}/{} demand={:?} pending={} {}",
            mib(row.resident_bytes),
            row.native_size.0,
            row.native_size.1,
            row.first_level,
            row.total_levels,
            row.demand.map(|d| (d.level, d.age_ms)),
            row.pending.is_some(),
            row.display_name(),
        );
    }
    if let Ok(path) = std::env::var("RES_CSV") {
        let mut csv = String::from(
            "path,w,h,levels,first_level,resident_bytes,native_bytes,demand_level,demand_age_ms,pending,usage,format\n",
        );
        for row in &snapshot.rows {
            csv.push_str(&format!(
                "{},{},{},{},{},{},{},{},{},{},{:?},{}\n",
                row.display_name().replace(',', ";"),
                row.native_size.0,
                row.native_size.1,
                row.total_levels,
                row.first_level.map_or(-1, |l| l as i64),
                row.resident_bytes,
                row.native_bytes,
                row.demand.map_or(-1, |d| d.level as i64),
                row.demand.map_or(-1, |d| d.age_ms as i64),
                row.pending.is_some(),
                row.usage,
                row.format_name(),
            ));
        }
        std::fs::write(&path, csv).expect("csv written");
    }

    // Churn: level changes per second after the first 40 s (a static camera: nothing should change).
    let late: Vec<_> = churn.iter().filter(|c| c.0 >= 40).collect();
    if !late.is_empty() {
        let grows: usize = late.iter().map(|c| c.1).sum();
        let trims: usize = late.iter().map(|c| c.2).sum();
        let bytes: u64 = late.iter().map(|c| c.3).sum();
        let busy = late.iter().filter(|c| c.1 + c.2 > 0).count();
        eprintln!(
            "RES_CHURN seconds={} with_changes={busy} grows={grows} trims={trims} resident_mib_of_grown_textures={:.0} (lower bound: 1 s samples)",
            late.len(),
            mib(bytes),
        );
    }
    // ---- settle analysis ----
    let final_resident = series.last().map_or(0, |s| s.2) as f64;
    let within = |r: u64| ((r as f64) - final_resident).abs() <= 0.05 * final_resident;
    let t_settled = series
        .iter()
        .enumerate()
        .find(|(i, _)| series[*i..].iter().all(|s| within(s.2)))
        .map(|(_, s)| s.0);
    let t_assets_whole = series
        .iter()
        .enumerate()
        .find(|(i, _)| series[*i..].iter().all(|s| !s.4 && s.3 == 0))
        .map(|(_, s)| s.0);
    let t_native_full = series
        .iter()
        .enumerate()
        .find(|(i, _)| {
            let last = series.last().map_or(0, |s| s.1) as f64;
            series[*i..]
                .iter()
                .all(|s| (s.1 as f64 - last).abs() <= 0.02 * last)
        })
        .map(|(_, s)| s.0);
    let peak = series.iter().map(|s| s.2).max().unwrap_or(0);
    eprintln!(
        "RES_SETTLE prepare={:.2}s apply={:.2}s first_frame={:.2}s native_complete={:?}s assets_whole={:?}s settled_within_5pct={:?}s peak_resident={:.0} MiB final_resident={:.0} MiB",
        t_prepare.as_secs_f32(),
        t_apply.as_secs_f32(),
        t_first_frame.unwrap_or(0.0),
        t_native_full,
        t_assets_whole,
        t_settled,
        mib(peak),
        mib(final_resident as u64),
    );
    assert_eq!(
        errors.load(std::sync::atomic::Ordering::Relaxed),
        0,
        "wgpu errors while rendering"
    );
}

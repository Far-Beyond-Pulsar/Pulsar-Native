//! TEST ONLY, NEVER COMMIT TO MAIN: the streaming check.
//!
//! `PULSAR_STREAMING_CHECK=<script.json>` flies the first window's camera along
//! the script's legs without any input, records every frame and every tick,
//! saves pictures of the drawn frame, and quits. Off, it does nothing.
#![allow(clippy::disallowed_methods)]

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use glam::{DVec3, Vec3};

use crate::window::RenderCamera;

#[derive(serde::Deserialize)]
struct Script {
    out: PathBuf,
    legs: Vec<Leg>,
    /// The path starts this many seconds after the level loaded even if something still waits.
    settle_limit: f64,
}

/// Go to `to` at `speed` m/s (0: at once), looking along `yaw`/`pitch`, then
/// stay `hold` seconds; `shot` takes a picture at the end of the stay,
/// `shots_at` at exactly these distances on the way.
#[derive(Clone, serde::Deserialize)]
#[serde(default)]
#[derive(Default)]
struct Leg {
    name: String,
    to: [f64; 3],
    speed: f64,
    hold: f64,
    yaw: f32,
    pitch: f32,
    shot: bool,
    shots_at: Vec<f64>,
}

struct Check {
    script: Script,
    began: Instant,
    loaded: Option<Instant>,
    /// Since when no asset waits.
    quiet_since: Option<Instant>,
    started: bool,
    leg: usize,
    from: DVec3,
    at: DVec3,
    travelled: f64,
    arrived: Option<Instant>,
    last_camera: Instant,
    last_frame: Option<Instant>,
    /// Frames still disturbed by this module's own work.
    disturbed: u32,
    shot: Option<String>,
    count_objects: bool,
    frames: String,
    ticks: String,
    done: bool,
}

/// How long nothing may wait for assets before the path starts.
const QUIET: Duration = Duration::from_secs(5);

fn check() -> Option<MutexGuard<'static, Check>> {
    static CHECK: OnceLock<Option<Mutex<Check>>> = OnceLock::new();
    CHECK
        .get_or_init(|| {
            let path = std::env::var_os("PULSAR_STREAMING_CHECK")?;
            let text = std::fs::read_to_string(&path).expect("the check's script is readable");
            let script: Script = serde_json::from_str(&text).expect("the check's script parses");
            let at = DVec3::from_array(script.legs[0].to);
            let now = Instant::now();
            Some(Mutex::new(Check {
                script,
                began: now,
                loaded: None,
                quiet_since: None,
                started: false,
                leg: 0,
                from: at,
                at,
                travelled: 0.0,
                arrived: None,
                last_camera: now,
                last_frame: None,
                disturbed: 0,
                shot: None,
                count_objects: false,
                frames: String::from(
                    "t,leg,moving,x,y,z,period_ms,scene_lock,step_scene,camera,prepare,record_submit,acquire,copy_present,between,gpu_frame,gpu_ms,disturbed\n",
                ),
                ticks: String::from(
                    "t,leg,stream_ms,cells_in,cells,missing_m,assets_wait,objects\n",
                ),
                done: false,
            }))
        })
        .as_ref()
        .map(|check| check.lock().unwrap_or_else(PoisonError::into_inner))
}

pub(crate) fn active() -> bool {
    static ACTIVE: OnceLock<bool> = OnceLock::new();
    *ACTIVE.get_or_init(|| check().is_some())
}

/// The level is in the world.
pub(crate) fn loaded() {
    if let Some(mut check) = check() {
        let now = Instant::now();
        check.loaded.get_or_insert(now);
        let seconds = (now - check.began).as_secs_f64();
        tracing::info!(seconds, "CHECK level loaded");
    }
}

/// This frame's camera, moved on by the time since the last one.
pub(crate) fn camera() -> Option<RenderCamera> {
    let mut check = check()?;
    let now = Instant::now();
    let dt = (now - check.last_camera).as_secs_f64().min(0.25);
    check.last_camera = now;
    check.advance(now, dt);
    let leg = &check.script.legs[check.leg.min(check.script.legs.len() - 1)];
    let (yaw, pitch) = (leg.yaw, leg.pitch);
    Some(RenderCamera {
        position: check.at,
        coordinate_space: None,
        forward: Vec3::new(
            yaw.sin() * pitch.cos(),
            pitch.sin(),
            -yaw.cos() * pitch.cos(),
        ),
        up: Vec3::Y,
        fov_y: std::f32::consts::FRAC_PI_4,
        near: 0.05,
        far: 2000.0,
        orthographic_half_height: None,
    })
}

impl Check {
    fn advance(&mut self, now: Instant, dt: f64) {
        if self.done || self.shot.is_some() {
            return;
        }
        if !self.started {
            let Some(loaded) = self.loaded else { return };
            let quiet = self.quiet_since.is_some_and(|since| now - since > QUIET);
            if !quiet && (now - loaded).as_secs_f64() < self.script.settle_limit {
                return;
            }
            self.started = true;
            self.count_objects = true;
            self.disturbed = 6;
            tracing::info!(
                seconds = (now - self.began).as_secs_f64(),
                after_load = (now - loaded).as_secs_f64(),
                quiet,
                "CHECK everything settled, the path starts"
            );
        }
        let leg = self.script.legs[self.leg].clone();
        let to = DVec3::from_array(leg.to);
        let length = (to - self.from).length();
        let Some(arrived) = self.arrived else {
            let before = self.travelled;
            let mut travelled = if leg.speed > 0.0 {
                before + leg.speed * dt
            } else {
                length
            };
            let mut on_the_way = leg.shots_at.iter().copied();
            if let Some(at) = on_the_way.find(|at| *at > before && *at <= travelled) {
                travelled = at;
                self.shot = Some(format!("{}_{at:.0}m", leg.name));
                self.count_objects = true;
            }
            self.travelled = travelled.min(length);
            self.at = if length > 0.0 {
                self.from + (to - self.from) * (self.travelled / length)
            } else {
                to
            };
            if self.travelled >= length {
                self.arrived = Some(now);
            }
            return;
        };
        if (now - arrived).as_secs_f64() < leg.hold {
            return;
        }
        if leg.shot && self.travelled >= 0.0 {
            // Once: the next look at this leg moves on.
            self.travelled = -1.0;
            self.shot = Some(leg.name);
            self.count_objects = true;
            return;
        }
        self.from = to;
        self.at = to;
        self.travelled = 0.0;
        self.arrived = None;
        self.leg += 1;
        if self.leg == self.script.legs.len() {
            self.finish();
        } else {
            tracing::info!(leg = %self.script.legs[self.leg].name, "CHECK leg");
        }
    }

    fn finish(&mut self) {
        self.done = true;
        let out = &self.script.out;
        for (name, text) in [("frames.csv", &self.frames), ("ticks.csv", &self.ticks)] {
            if let Err(error) = std::fs::write(out.join(name), text) {
                tracing::error!("CHECK {name} not written: {error}");
            }
        }
        tracing::info!("CHECK finished");
    }

    fn leg_name(&self) -> &str {
        if !self.started {
            return "settle";
        }
        let leg = self.script.legs.get(self.leg);
        leg.map_or("end", |leg| leg.name.as_str())
    }
}

/// The picture to take of the frame just drawn.
pub(crate) fn take_shot() -> Option<PathBuf> {
    let mut check = check()?;
    let name = check.shot.take()?;
    check.disturbed = 6;
    Some(check.script.out.join(name))
}

/// A frame ended. `report`: the frame statistics are logged in it.
pub(crate) fn frame(stages: [Duration; 8], gpu: (Option<u64>, Option<f32>), report: bool) {
    let Some(mut check) = check() else { return };
    let now = Instant::now();
    let last = check.last_frame.replace(now);
    if check.done {
        return;
    }
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let mut row = String::with_capacity(160);
    let _ = write!(
        row,
        "{:.4},{},{},{:.2},{:.2},{:.2},{:.3}",
        (now - check.began).as_secs_f64(),
        check.leg_name(),
        u8::from(check.started && check.arrived.is_none()),
        check.at.x,
        check.at.y,
        check.at.z,
        last.map_or(0.0, |last| ms(now - last)),
    );
    for stage in stages {
        let _ = write!(row, ",{:.3}", ms(stage));
    }
    let _ = writeln!(
        row,
        ",{},{:.3},{}",
        gpu.0.unwrap_or(0),
        gpu.1.unwrap_or(0.0),
        u8::from(check.disturbed > 0)
    );
    check.frames.push_str(&row);
    check.disturbed = check.disturbed.saturating_sub(1);
    if report {
        // The report's own cost is in the next frame's period.
        check.disturbed = check.disturbed.max(2);
    }
}

/// Whether the tick should count the world's objects (once per question).
pub(crate) fn wants_count() -> bool {
    check().is_some_and(|mut check| std::mem::take(&mut check.count_objects))
}

/// A tick's streaming: its time, `(in, all)` cells, how near the nearest cell
/// that is not in is (in metres of a smallest cell's range), whether assets
/// wait, and the objects when counted.
pub(crate) fn tick(
    stream: Duration,
    cells: Option<((usize, usize), f64)>,
    assets_wait: bool,
    objects: Option<usize>,
) {
    let Some(mut check) = check() else { return };
    let now = Instant::now();
    if check.loaded.is_some() {
        if assets_wait {
            check.quiet_since = None;
        } else {
            check.quiet_since.get_or_insert(now);
        }
    }
    if check.done {
        return;
    }
    let ((cells_in, all), missing) = cells.unwrap_or(((0, 0), -1.0));
    let mut row = String::with_capacity(80);
    let _ = writeln!(
        row,
        "{:.4},{},{:.4},{cells_in},{all},{missing:.1},{},{}",
        (now - check.began).as_secs_f64(),
        check.leg_name(),
        stream.as_secs_f64() * 1000.0,
        u8::from(assets_wait),
        objects.map_or(-1, |count| count as i64),
    );
    check.ticks.push_str(&row);
    if let Some(objects) = objects {
        tracing::info!(leg = %check.leg_name(), objects, cells_in, cells = all, "CHECK objects in the world");
    }
}

/// The path is over: the game may quit.
pub(crate) fn done() -> bool {
    active() && check().is_some_and(|check| check.done)
}

/// Write `texture` as it is to `<path>_<width>x<height>_<format>.raw`. Waits for the GPU.
pub(crate) fn save(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    path: &std::path::Path,
) {
    let size = texture.size();
    let row = (size.width * 4).next_multiple_of(256);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("streaming check picture"),
        size: u64::from(row) * u64::from(size.height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
        },
        size,
    );
    queue.submit([encoder.finish()]);
    buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let mut pixels = Vec::with_capacity(size.width as usize * 4 * size.height as usize);
    match buffer.slice(..).get_mapped_range() {
        Ok(mapped) => {
            for line in mapped.chunks(row as usize) {
                pixels.extend_from_slice(&line[..size.width as usize * 4]);
            }
        }
        Err(error) => tracing::error!("CHECK picture not read: {error:?}"),
    }
    let (width, height, format) = (size.width, size.height, texture.format());
    let file = format!("{}_{width}x{height}_{format:?}.raw", path.display());
    match std::fs::write(&file, pixels) {
        Ok(()) => tracing::info!(file = %file, "CHECK picture"),
        Err(error) => tracing::error!("CHECK {file} not written: {error}"),
    }
}

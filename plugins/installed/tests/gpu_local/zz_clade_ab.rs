//! The Clade A/B suite: Clade against the classic mesh for every gate species, at every angle and distance,
//! still and moving, image and GPU cost. Headless, the real `HelioRenderer`, one process. It needs the bench
//! project (CLADE_AB_PROJECT) and gate.json, which are not in the repository, so its test is ignored.
//!
//! The level (scene/clade_gate.level) holds one plant of each species, 300 m apart, nothing else
//! (tools: make_gate.js, gate.json). Three modes of its tree layer:
//!   A  virtual_geometry off: the classic mesh near, the impostor far.
//!   B  virtual_geometry on: Clade near, the impostor far.
//!   C  the layer off: the background, whose difference to A or B is the plant's mask.
//! Per species and distance (a chunk: C, then A, then B, then A again at four poses; the frames of C and A
//! are held for the chunk only):
//!   orbit   16 azimuths x 3 elevations (up from eye height at the crown, level with it, down from 45
//!           degrees) + straight down from above at 4 yaws; and once per species straight up from under the
//!           crown. Each pose settles CLADE_AB_SETTLE frames, then: coverage IoU, B's coverage over A's,
//!           colour (mean |A-B| over the union, 0..255), edge (pixels covered by one only, over A's outline
//!           length: silhouette error in pixels), GPU ms of the frame (median of the settle's last 8).
//!   still   at azimuth 0, level and up: CLADE_AB_STILL frames at a fixed camera; per-pixel temporal
//!           deviation; flicker = plant pixels whose deviation in B is over 4 and over twice A's plus 1, as
//!           a share of the plant (and the same of A against B: its floor).
//! Moving (per species; A's sequence then B's, frame by frame identical cameras, no settle: what a player sees):
//!   dolly   1 m to 3 x hand-over, 1.5% a frame, level with the crown.
//!   turn    1 degree a frame around the plant, 360 frames, at 5 m, 20 m, hand-over - 5 m and + 5 m.
//!   A pop:  pixels changing by over 24 between frames in B and not in A (and the reverse: A's floor), as a
//!           share of the plant's pixels.
//! Thresholds from the A/A noise floor (A again after B, same poses): a value fails past
//! max(3 x the floor's 95th percentile, the minimum below). The minimums are settings (environment) with
//! quality-first defaults: CLADE_AB_MIN_IOU_LOSS 0.02, CLADE_AB_MIN_COLOUR 3, CLADE_AB_MIN_EDGE 0.5,
//! CLADE_AB_MIN_COVER 0.03, CLADE_AB_MIN_FLICKER 0.002, CLADE_AB_MIN_POP 0.01, CLADE_AB_MIN_COST_MS 0.05.
//! A pose fails when B is visibly different or costs more than A.
//!
//! Environment (clade_ab.sh sets them): CLADE_AB_PROJECT, CLADE_AB_LEVEL (scene/clade_gate.level),
//! CLADE_AB_GATE (gate.json), CLADE_AB_OUT, CLADE_AB_SPECIES (a,b; default all), CLADE_AB_SIZE (1440: a
//! square frame; the hand-over depends on the height only), CLADE_AB_SETTLE (12), CLADE_AB_STILL (32),
//! CLADE_AB_QUICK=1 (8 azimuths, 7 distances, no turn: an iteration run), CLADE_AB_SWITCH_PIXELS (the
//! project's impostors.switch_size at CLADE_AB_VIEW_SCALE),
//! CLADE_AB_FOV (60), CLADE_AB_VIEW_SCALE (0.75: the graph's view height over the frame's), CLADE_AB_DISSOLVE.
//!
//! CLADE_AB_CASE=band: the lighting step at the hand-over (Plugin_Meshes#48). At the middle of the dissolve
//! band, hand-over / (1 + CLADE_AB_DISSOLVE / 2), level, up and down at every azimuth: Clade against the
//! impostor must differ no more (mean colour over the plant, plus CLADE_AB_BAND_SLACK, default 0) than the
//! impostor differs from the full geometry. The settings differ per picture and are set before the renderer
//! is made, so each is a process of its own with one CLADE_AB_OUT: CLADE_AB_BAND=background, full (classic
//! mesh, impostors off), impostor (everything narrower than 4096 px), clade (impostors off), then score.
//! The distance comes from the project's switch size as it is before the case's own settings (the impostor
//! picture raises it), so every picture stands at the same place; CLADE_AB_SWITCH_PIXELS, in render
//! pixels, overrides it. CLADE_AB_VIEW=<deferred debug view> draws the band's pictures in that view (8: the surfaces'
//! material and crown occlusion), into a CLADE_AB_OUT of its own: the score then compares what each form
//! holds there, and its pass or fail says nothing.

use installed_plugins as _;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use installed_plugins::foliage_plugin::foliage_component::FoliageVolume;
use installed_plugins::meshes_plugin::meshes_component::host_part::impostor_runtime;
use serde_json::{json, Value};
use ui_level_editor::LevelEditorState;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const MASK: i32 = 24;
const MOVE: i32 = 24;

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}
fn numf(name: &str, default: f64) -> f64 {
    var(name).and_then(|v| v.parse().ok()).unwrap_or(default)
}
fn must(name: &str) -> String {
    var(name).unwrap_or_else(|| panic!("{name} is not set"))
}

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    texture: wgpu::Texture,
    /// The frame's width (CLADE_AB_WIDTH, the vbuffer case only; every other path is square) and height.
    width: u32,
    size: u32,
}

impl Gpu {
    fn read(&self) -> Vec<u8> {
        let (w, h) = (self.width, self.size);
        let row = w * 4;
        let padded =
            row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (padded * h) as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            self.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(h),
                },
            },
            self.texture.size(),
        );
        self.queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |r| r.expect("map"));
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let mapped = slice.get_mapped_range().expect("range");
        mapped
            .chunks_exact(padded as usize)
            .flat_map(|line| {
                line[..row as usize]
                    .chunks_exact(4)
                    .flat_map(|p| [p[0], p[1], p[2]])
            })
            .collect()
    }
}

/// One rendered frame's GPU total, if the timestamp read-back had one.
fn frame(gpu: &Gpu, rd: &mut HelioRenderer, cam: EditorCameraState, i: usize) -> Option<f32> {
    let view = gpu.texture.create_view(&Default::default());
    // A hair of yaw on alternate frames: the renderer must not skip a frame it thinks unchanged.
    rd.set_editor_camera_state(EditorCameraState {
        yaw: cam.yaw + if i.is_multiple_of(2) { 2e-5 } else { 0.0 },
        ..cam
    });
    rd.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
    rd.set_capture_view(
        engine_backend::subsystems::render::helio_renderer::renderer::CaptureView {
            hide_grid: true,
            hide_gizmos: true,
            hide_overlays: true,
        },
    );
    if let Some(idx) = rd.render_frame(&gpu.device, &gpu.queue, &view, gpu.width, gpu.size, FORMAT)
    {
        let _ = gpu.device.poll(wgpu::PollType::Wait {
            submission_index: Some(idx),
            timeout: None,
        });
    }
    rd.gpu_timings().map(|(total, _)| total)
}

fn stat(rd: &HelioRenderer, key: &str) -> f32 {
    rd.frame_stats()
        .and_then(|s| s.iter().find(|(n, _)| *n == key).map(|(_, v)| v as f32))
        .unwrap_or(0.0)
}

/// Settles at a camera: `n` frames, the median GPU ms of the last 8.
fn settle(gpu: &Gpu, rd: &mut HelioRenderer, cam: EditorCameraState, n: usize) -> f32 {
    let mut ms: Vec<f32> = (0..n).filter_map(|i| frame(gpu, rd, cam, i)).collect();
    let keep = ms.len().saturating_sub(8);
    let mut tail = ms.split_off(keep);
    tail.sort_by(f32::total_cmp);
    tail.get(tail.len() / 2).copied().unwrap_or(f32::NAN)
}

thread_local! {
    /// The current species' near camera (10 m, level with the crown): where B's landing is waited for.
    static NEAR: std::cell::Cell<Option<EditorCameraState>> = const { std::cell::Cell::new(None) };
    /// Frames each landing after a switch to B took.
    static LANDING: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    A,
    B,
    C,
}

/// Sets the gate's tree layer to a mode, then renders until the layer's counters stop changing (the
/// representations landed), at most `limit` frames. The frames it took.
fn set_mode(
    gpu: &Gpu,
    state: &LevelEditorState,
    rd: &mut HelioRenderer,
    mode: Mode,
    cam: EditorCameraState,
) -> usize {
    // Through the class's own write path (the editor's): the property, then the class's property_written
    // hook (which derives the layer's GPU flags from virtual_geometry), under one write guard. C is the
    // editor's component toggle: the layer leaves the cull's list with its file still bound.
    {
        let mut world = state.scene.world_mut();
        let layers: Vec<_> = world
            .query::<&FoliageVolume>()
            .filter(|(_, c)| c.file.contains("clade_gate_trees"))
            .map(|(e, _)| e)
            .collect();
        assert_eq!(layers.len(), 1, "the gate level's tree layer");
        let e = layers[0];
        if mode != Mode::C {
            let wrote = pulsar_world_registry::values::set_world_component_property(
                "FoliageVolume",
                &mut world,
                e,
                "virtual_geometry",
                Box::new(mode == Mode::B),
            );
            assert!(wrote.is_ok(), "set virtual_geometry");
        }
        assert!(
            pulsar_world_registry::pulsar_scene_model::attachments::set_enabled(
                &mut world,
                e,
                mode != Mode::C
            ),
            "the layer is an attached instance"
        );
        let flags = world
            .get::<FoliageVolume>(e)
            .map(|c| (c.virtual_geometry, c.layer_flags.clone()));
        if mode != Mode::C {
            assert_eq!(
                flags.as_ref().map(|f| f.0),
                Some(mode == Mode::B),
                "virtual_geometry written"
            );
        }
    }
    // Leaving B lets the layer's geometry go; back in B it lands again (cooked plants from the cache,
    // uploaded), which takes tens of frames: wait for Clade instances at the species' near camera first.
    if mode == Mode::B {
        let near = NEAR.with(|n| n.get()).unwrap_or(cam);
        let mut landed = false;
        for i in 0..1200 {
            frame(gpu, rd, near, i);
            if stat(rd, "foliage.stored.vg_instances") > 0.0 {
                landed = true;
                LANDING.with(|l| l.borrow_mut().push(i));
                if var("CLADE_AB_LOG_LANDING").as_deref() != Some("0") {
                    let smi = std::process::Command::new("nvidia-smi")
                        .args([
                            "--query-gpu=memory.used,memory.total",
                            "--format=csv,noheader",
                        ])
                        .output()
                        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                        .unwrap_or_default();
                    println!("LANDED in {i} frames; GPU memory {smi}");
                }
                break;
            }
        }
        if var("CLADE_AB_PROBE_TOGGLE").as_deref() == Some("1") {
            println!(
                "PROBE landing after switch to B: {}",
                if landed {
                    format!(
                        "landed in {} frames",
                        LANDING.with(|l| *l.borrow().last().unwrap())
                    )
                } else {
                    "NEVER (1200 frames)".into()
                }
            );
            return 0;
        }
        if !landed {
            let smi = std::process::Command::new("nvidia-smi")
                .args([
                    "--query-gpu=memory.used,memory.total",
                    "--format=csv,noheader",
                ])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .unwrap_or_default();
            let apps = std::process::Command::new("nvidia-smi")
                .args([
                    "--query-compute-apps=pid,used_memory",
                    "--format=csv,noheader",
                ])
                .output()
                .map(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .trim()
                        .replace('\n', "; ")
                })
                .unwrap_or_default();
            println!("NO_LANDING GPU memory {smi}; compute apps: {apps}");
        }
        assert!(
            landed,
            "Clade never landed after switching to B (1200 frames)"
        );
    }
    let keys = [
        "foliage.stored.near",
        "foliage.stored.vg_instances",
        "foliage.stored.listed",
    ];
    let mut last = Vec::new();
    let mut same = 0;
    for i in 0..1200 {
        frame(gpu, rd, cam, i);
        let now: Vec<f32> = keys.iter().map(|k| stat(rd, k)).collect();
        same = if now == last { same + 1 } else { 0 };
        last = now;
        if i > 30 && same > 30 {
            check_mode(rd, mode);
            return i;
        }
    }
    1200
}

/// The renderer's own counters agree with the mode: A draws no Clade, C lists no plant.
fn check_mode(rd: &HelioRenderer, mode: Mode) {
    let (listed, vg) = (
        stat(rd, "foliage.stored.listed"),
        stat(rd, "foliage.stored.vg_instances"),
    );
    match mode {
        Mode::A => assert_eq!(vg, 0.0, "mode A drew Clade instances"),
        Mode::C => assert_eq!(listed, 0.0, "mode C still lists plants"),
        Mode::B => {}
    }
}

#[derive(Clone, Copy)]
struct Plant {
    name: &'static str,
    at: [f64; 3],
    height: f64,
    radius: f64,
}

fn look(from: [f64; 3], to: [f64; 3]) -> EditorCameraState {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    EditorCameraState {
        position: from,
        yaw: d[0].atan2(-d[2]) as f32,
        pitch: d[1].atan2(d[0].hypot(d[2])) as f32,
    }
}

struct Pose {
    el: &'static str,
    a: u32,
    cam: EditorCameraState,
}

const STRAIGHT: f32 = 1.553; // 89 degrees: the fly camera's pitch limit

fn poses(p: &Plant, d: f64, azimuths: u32) -> Vec<Pose> {
    let c = [p.at[0], p.at[1] + p.height * 0.55, p.at[2]];
    let mut out = Vec::new();
    for a in 0..azimuths {
        let az = a as f64 / azimuths as f64 * std::f64::consts::TAU;
        let (ux, uz) = (az.sin(), az.cos());
        out.push(Pose {
            el: "up",
            a,
            cam: look([p.at[0] + ux * d, p.at[1] + 1.7, p.at[2] + uz * d], c),
        });
        out.push(Pose {
            el: "level",
            a,
            cam: look(
                [p.at[0] + ux * d, c[1], p.at[2] + uz * d],
                [c[0], c[1] - 1e-3, c[2]],
            ),
        });
        let h = d * std::f64::consts::FRAC_1_SQRT_2;
        out.push(Pose {
            el: "down",
            a,
            cam: look([p.at[0] + ux * h, c[1] + h, p.at[2] + uz * h], c),
        });
    }
    for a in 0..4 {
        let top = p.at[1] + p.height + d;
        out.push(Pose {
            el: "top",
            a,
            cam: EditorCameraState {
                position: [p.at[0], top, p.at[2]],
                yaw: a as f32 * std::f32::consts::FRAC_PI_2,
                pitch: -STRAIGHT,
            },
        });
    }
    out
}

fn under(p: &Plant) -> Vec<Pose> {
    let mut out = Vec::new();
    for (k, off) in [0.5, p.radius * 0.35, p.radius * 0.7]
        .into_iter()
        .enumerate()
    {
        for a in 0..4u32 {
            let az = a as f64 * std::f64::consts::FRAC_PI_2;
            out.push(Pose {
                el: ["under0", "under1", "under2"][k],
                a,
                cam: EditorCameraState {
                    position: [
                        p.at[0] + az.sin() * off,
                        p.at[1] + 1.7,
                        p.at[2] + az.cos() * off,
                    ],
                    yaw: az as f32,
                    pitch: STRAIGHT,
                },
            });
        }
    }
    out
}

fn handover(p: &Plant, size: u32) -> f64 {
    let reach = p.radius.max(p.height / 2.0);
    let fov = numf("CLADE_AB_FOV", 60.0).to_radians();
    reach.max(4.0) / (fov / 2.0).tan() * size as f64 * numf("CLADE_AB_VIEW_SCALE", 0.75)
        / switch_pixels()
}

/// The impostor switch size in the harness's render pixels, set once: from the project's settings by a
/// rendering process, from what that process wrote by a scoring one.
static SWITCH_PIXELS: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
const SWITCH_PIXELS_FILE: &str = "switch_pixels.txt";

/// Not a number (a report of frames that did not record it) unless set.
fn switch_pixels() -> f64 {
    *SWITCH_PIXELS.get_or_init(|| numf("CLADE_AB_SWITCH_PIXELS", f64::NAN))
}

/// `given` (CLADE_AB_SWITCH_PIXELS), else the project's switch size, which is in display pixels, at the
/// graph's view height over the frame's.
fn switch_render_pixels(given: Option<f64>, display: f64, view_scale: f64) -> f64 {
    given.unwrap_or(display * view_scale)
}

#[test]
fn the_hand_over_distance_follows_the_projects_switch_size() {
    let _session = crate::session::session();
    assert_eq!(switch_render_pixels(None, 680.0, 0.75), 510.0);
    assert_eq!(switch_render_pixels(None, 478.0, 0.75), 358.5);
    assert_eq!(switch_render_pixels(Some(320.0), 680.0, 0.75), 320.0);
}

fn d3(x: &[u8], y: &[u8], i: usize) -> i32 {
    let k = i * 3;
    (x[k] as i32 - y[k] as i32).abs()
        + (x[k + 1] as i32 - y[k + 1] as i32).abs()
        + (x[k + 2] as i32 - y[k + 2] as i32).abs()
}

#[derive(Clone, Copy, Default, Debug)]
struct Image {
    cov_a: f64,
    iou: f64,
    cover: f64,
    colour: f64,
    edge: f64,
}

fn compare(a: &[u8], b: &[u8], c: &[u8], w: usize) -> Image {
    let n = a.len() / 3;
    let ma: Vec<bool> = (0..n).map(|i| d3(a, c, i) > MASK).collect();
    let mb: Vec<bool> = (0..n).map(|i| d3(b, c, i) > MASK).collect();
    let (mut ia, mut ib, mut inter, mut uni, mut col, mut xor, mut outline) =
        (0u64, 0u64, 0u64, 0u64, 0f64, 0u64, 0u64);
    for i in 0..n {
        ia += ma[i] as u64;
        ib += mb[i] as u64;
        inter += (ma[i] && mb[i]) as u64;
        if ma[i] || mb[i] {
            uni += 1;
            col += d3(a, b, i) as f64 / 3.0;
        }
        xor += (ma[i] != mb[i]) as u64;
    }
    let h = n / w;
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let i = y * w + x;
            if ma[i] && (!ma[i - 1] || !ma[i + 1] || !ma[i - w] || !ma[i + w]) {
                outline += 1;
            }
        }
    }
    Image {
        cov_a: ia as f64 / n as f64,
        iou: if uni > 0 {
            inter as f64 / uni as f64
        } else {
            1.0
        },
        cover: if ia > 0 {
            ib as f64 / ia as f64
        } else if ib > 0 {
            99.0
        } else {
            1.0
        },
        colour: if uni > 0 { col / uni as f64 } else { 0.0 },
        edge: if outline > 0 {
            xor as f64 / outline as f64
        } else {
            0.0
        },
    }
}

/// Per-pixel temporal deviation (luminance-ish: the RGB mean) of `frames` frames at a fixed camera.
fn still(gpu: &Gpu, rd: &mut HelioRenderer, cam: EditorCameraState, frames: usize) -> Vec<f32> {
    let n = (gpu.size * gpu.size) as usize;
    let (mut s, mut s2) = (vec![0f32; n], vec![0f32; n]);
    for i in 0..frames {
        frame(gpu, rd, cam, i);
        let rgb = gpu.read();
        for j in 0..n {
            let v = (rgb[j * 3] as f32 + rgb[j * 3 + 1] as f32 + rgb[j * 3 + 2] as f32) / 3.0;
            s[j] += v;
            s2[j] += v * v;
        }
    }
    let f = frames as f32;
    (0..n)
        .map(|j| (s2[j] / f - (s[j] / f).powi(2)).max(0.0).sqrt())
        .collect()
}

fn flicker(x: &[f32], y: &[f32], mask: &[bool]) -> f64 {
    let plant = mask.iter().filter(|m| **m).count().max(1);
    (0..x.len())
        .filter(|&j| mask[j] && x[j] > 4.0 && x[j] > 2.0 * y[j] + 1.0)
        .count() as f64
        / plant as f64
}

/// A moving sequence: A's frames' motion masks, then B's frames compared to them. Per frame: the share of
/// the plant's pixels that moved in B only (pop) and in A only (A's floor), and the plant's pixels.
fn moving(
    gpu: &Gpu,
    state: &LevelEditorState,
    rd: &mut HelioRenderer,
    cams: &[EditorCameraState],
) -> (Vec<(f64, f64)>, Option<(Vec<u8>, Vec<u8>, usize)>) {
    let n = (gpu.size * gpu.size) as usize;
    let mut motion_a: Vec<Vec<u64>> = Vec::new();
    let mut covered: Vec<Vec<u64>> = Vec::new();
    // C: the background of every frame at quarter size (enough to count the plant's pixels).
    set_mode(gpu, state, rd, Mode::C, cams[0]);
    let mut backgrounds: Vec<Vec<u8>> = Vec::new();
    for (i, cam) in cams.iter().enumerate() {
        frame(gpu, rd, *cam, i);
        backgrounds.push(quarter(&gpu.read(), gpu.size as usize));
    }
    set_mode(gpu, state, rd, Mode::A, cams[0]);
    let mut prev: Option<Vec<u8>> = None;
    for (i, cam) in cams.iter().enumerate() {
        frame(gpu, rd, *cam, i);
        let rgb = gpu.read();
        let q = quarter(&rgb, gpu.size as usize);
        covered.push(bits(
            (0..q.len() / 3).map(|j| d3(&q, &backgrounds[i], j) > MASK),
        ));
        motion_a.push(match &prev {
            Some(p) => bits((0..n).map(|j| d3(&rgb, p, j) > MOVE)),
            None => vec![0; n.div_ceil(64)],
        });
        prev = Some(rgb);
    }
    set_mode(gpu, state, rd, Mode::B, cams[0]);
    let mut prev: Option<Vec<u8>> = None;
    let mut out = Vec::new();
    let mut worst: Option<(Vec<u8>, Vec<u8>, usize)> = None;
    let mut worst_v = 0.0;
    for (i, cam) in cams.iter().enumerate() {
        frame(gpu, rd, *cam, i);
        let rgb = gpu.read();
        if let Some(p) = &prev {
            let plant = (covered[i]
                .iter()
                .map(|w| w.count_ones() as u64)
                .sum::<u64>()
                * 16)
                .max(n as u64 / 100);
            let (mut only_b, mut only_a) = (0u64, 0u64);
            for j in 0..n {
                let mb = d3(&rgb, p, j) > MOVE;
                let ma = motion_a[i][j / 64] >> (j % 64) & 1 == 1;
                only_b += (mb && !ma) as u64;
                only_a += (ma && !mb) as u64;
            }
            let v = (only_b as f64 / plant as f64, only_a as f64 / plant as f64);
            if v.0 > worst_v {
                worst_v = v.0;
                worst = Some((p.clone(), rgb.clone(), i));
            }
            out.push(v);
        } else {
            out.push((0.0, 0.0));
        }
        prev = Some(rgb);
    }
    (out, worst)
}

fn quarter(rgb: &[u8], size: usize) -> Vec<u8> {
    let s = size / 4;
    let mut out = vec![0u8; s * s * 3];
    for y in 0..s {
        for x in 0..s {
            for ch in 0..3 {
                let mut t = 0u32;
                for dy in 0..4 {
                    for dx in 0..4 {
                        t += rgb[((y * 4 + dy) * size + x * 4 + dx) * 3 + ch] as u32;
                    }
                }
                out[(y * s + x) * 3 + ch] = (t / 16) as u8;
            }
        }
    }
    out
}

fn bits(it: impl Iterator<Item = bool>) -> Vec<u64> {
    let mut out = Vec::new();
    for (j, b) in it.enumerate() {
        if j % 64 == 0 {
            out.push(0);
        }
        if b {
            *out.last_mut().unwrap() |= 1 << (j % 64);
        }
    }
    out
}

/// A | B | |A - B| x 4, each at half size, as one PNG.
fn sheet(path: &Path, a: &[u8], b: &[u8], size: u32) {
    sheet_wh(path, a, b, size, size);
}

fn sheet_wh(path: &Path, a: &[u8], b: &[u8], width: u32, size: u32) {
    let (hw, half) = (width / 2, size / 2);
    let mut canvas = image::RgbImage::new(hw * 3, half);
    let diff: Vec<u8> = a
        .iter()
        .zip(b)
        .map(|(x, y)| ((*x as i32 - *y as i32).abs() * 4).min(255) as u8)
        .collect();
    for (k, img) in [a, b, &diff[..]].into_iter().enumerate() {
        let full = image::RgbImage::from_raw(width, size, img.to_vec()).unwrap();
        let small = image::imageops::resize(&full, hw, half, image::imageops::FilterType::Triangle);
        image::imageops::overlay(&mut canvas, &small, (k as u32 * hw) as i64, 0);
    }
    canvas.save(path).unwrap();
}

fn p95(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(((v.len() as f64 * 0.95) as usize).min(v.len().saturating_sub(1)))
        .copied()
        .unwrap_or(0.0)
}

/// A species' pose chunks: under the crown, then each distance (the base set, the hand-over +-5 m).
fn chunks_for(p: &Plant, ho: f64, quick: bool, azimuths: u32) -> Vec<(String, Vec<Pose>)> {
    let base: &[f64] = if quick {
        &[2.0, 5.0, 10.0, 20.0, 40.0]
    } else {
        &[
            1.0, 2.0, 3.5, 5.0, 7.5, 10.0, 15.0, 20.0, 30.0, 40.0, 60.0, 80.0,
        ]
    };
    let mut ds: Vec<f64> = base
        .iter()
        .copied()
        .chain([ho - 5.0, ho + 5.0])
        .chain(if quick {
            vec![]
        } else {
            vec![ho, ho * 1.5, ho * 2.0]
        })
        .filter(|d| *d >= 1.0 && *d <= ho * 3.0)
        .collect();
    ds.sort_by(f64::total_cmp);
    ds.dedup_by(|a, b| (*a - *b).abs() < 0.08 * *b);
    let mut chunks: Vec<(String, Vec<Pose>)> = ds
        .iter()
        .map(|d| (format!("{d:.1}"), poses(p, *d, azimuths)))
        .collect();
    chunks.insert(0, ("under".into(), under(p)));
    chunks
}

/// A species' moving sequences: the dolly (1 m to 3 x hand-over, 1.5% a frame) and, unless quick, the turns.
fn seqs_for(p: &Plant, ho: f64, quick: bool) -> Vec<(String, Vec<EditorCameraState>, Vec<f64>)> {
    let c = [p.at[0], p.at[1] + p.height * 0.55, p.at[2]];
    let mut dolly = Vec::new();
    let mut d = 1.0;
    while d <= ho * 3.0 {
        dolly.push(look(
            [p.at[0], c[1], p.at[2] + d],
            [c[0], c[1] - 1e-3, c[2]],
        ));
        d *= 1.015;
    }
    let n = dolly.len();
    let mut seqs = vec![(
        "dolly".to_string(),
        dolly,
        (0..n).map(|i| 1.015f64.powi(i as i32)).collect(),
    )];
    if !quick {
        for r in [5.0, 20.0, ho - 5.0, ho + 5.0] {
            let turn: Vec<EditorCameraState> = (0..360)
                .map(|k| {
                    let az = (k as f64).to_radians();
                    look(
                        [p.at[0] + az.sin() * r, c[1], p.at[2] + az.cos() * r],
                        [c[0], c[1] - 1e-3, c[2]],
                    )
                })
                .collect();
            seqs.push((format!("turn{r:.0}"), turn, vec![r; 360]));
        }
    }
    seqs
}

fn near_cam(p: &Plant) -> EditorCameraState {
    look(
        [p.at[0], p.at[1] + p.height * 0.55, p.at[2] + 10.0],
        [p.at[0], p.at[1] + p.height * 0.55 - 1e-3, p.at[2]],
    )
}

fn write_f32(path: &Path, v: &[f32]) {
    std::fs::write(
        path,
        v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>(),
    )
    .unwrap();
}
fn read_f32(path: &Path) -> Vec<f32> {
    std::fs::read(path)
        .unwrap()
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}
fn read_rgb(path: &Path) -> Vec<u8> {
    image::open(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .to_rgb8()
        .into_raw()
}

/// The middle of the dissolve band: where the hand-over's two sides are compared.
fn band_distance(p: &Plant, size: u32) -> f64 {
    handover(p, size) / (1.0 + numf("CLADE_AB_DISSOLVE", 0.25) / 2.0)
}

fn band_poses(p: &Plant, d: f64, azimuths: u32) -> Vec<Pose> {
    let mut list = poses(p, d, azimuths);
    list.retain(|q| q.el != "top");
    list
}

fn band_file(out: &Path, picture: &str, species: &str, el: &str, a: u32) -> PathBuf {
    out.join("band")
        .join(picture)
        .join(format!("{species}_{el}_a{a}.png"))
}

/// Mean brightness of the pixels `img` has over the background `bg`.
fn plant_brightness(img: &[u8], bg: &[u8]) -> f64 {
    let (mut sum, mut n) = (0u64, 0u64);
    for i in 0..img.len() / 3 {
        if d3(img, bg, i) > MASK {
            sum += img[i * 3..i * 3 + 3]
                .iter()
                .map(|&v| u64::from(v))
                .sum::<u64>();
            n += 1;
        }
    }
    sum as f64 / (3 * n.max(1)) as f64
}

/// Scores the four pictures of the band (`band.json`): the species that fail the gate.
fn score_band(out: &Path, plants: &[Plant], size: u32, azimuths: u32, slack: f64) -> Vec<String> {
    let mut failed = Vec::new();
    let mut report = Vec::new();
    for p in plants {
        let (mut clade_step, mut impostor_step, mut bright, mut n) = (0.0, 0.0, [0.0f64; 3], 0u32);
        // The distance does not change which poses there are, only where their cameras stand.
        for q in band_poses(p, 1.0, azimuths) {
            let [bg, full, imp, clade] = ["background", "full", "impostor", "clade"]
                .map(|picture| read_rgb(&band_file(out, picture, p.name, q.el, q.a)));
            let near = compare(&imp, &clade, &bg, size as usize);
            let far = compare(&full, &imp, &bg, size as usize);
            if near.cov_a <= 1e-4 || far.cov_a <= 1e-4 {
                continue;
            }
            clade_step += near.colour;
            impostor_step += far.colour;
            for (sum, img) in bright.iter_mut().zip([&full, &imp, &clade]) {
                *sum += plant_brightness(img, &bg);
            }
            n += 1;
        }
        assert!(
            n > 0,
            "{}: no band pose shows the plant in both the full and the impostor picture",
            p.name
        );
        let k = f64::from(n);
        let (clade_step, impostor_step) = (clade_step / k, impostor_step / k);
        let [full, imp, clade] = bright.map(|b| b / k);
        // Identical pictures mean the settings did not apply: not a measurement.
        let ok = impostor_step > 0.0 && clade_step <= impostor_step + slack;
        println!(
            "BAND {}: Clade vs impostor {clade_step:.2}, impostor vs full {impostor_step:.2}; brightness full {full:.1} impostor {imp:.1} Clade {clade:.1}; {n} poses: {}",
            p.name,
            if ok { "PASS" } else { "FAIL" }
        );
        report.push(json!({"species": p.name, "clade_vs_impostor": clade_step, "impostor_vs_full": impostor_step,
            "brightness": {"full": full, "impostor": imp, "clade": clade}, "poses": n, "pass": ok}));
        if !ok {
            failed.push(p.name.to_owned());
        }
    }
    std::fs::write(
        out.join("band").join("band.json"),
        serde_json::to_vec_pretty(&Value::Array(report)).unwrap(),
    )
    .unwrap();
    failed
}

/// The gate passes a Clade step no larger than the impostor's own, and fails a larger one.
#[test]
fn the_band_gate_compares_clade_to_the_impostors_own_step() {
    let _session = crate::session::session();
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("band_gate");
    let plant = Plant {
        name: "square",
        at: [0.0; 3],
        height: 8.0,
        radius: 3.0,
    };
    let write = |picture: &str, grey: u8| {
        for q in band_poses(&plant, 1.0, 1) {
            let path = band_file(&out, picture, plant.name, q.el, q.a);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            image::save_buffer(&path, &[grey; 8 * 8 * 3], 8, 8, image::ColorType::Rgb8).unwrap();
        }
    };
    write("background", 0);
    write("full", 100);
    write("impostor", 120);
    write("clade", 130);
    assert!(score_band(&out, &[plant], 8, 1, 0.0).is_empty());
    write("clade", 160);
    assert_eq!(score_band(&out, &[plant], 8, 1, 0.0), ["square"]);
}

/// Split mode, one process per mode (CLADE_AB_SPLIT=C, A, B or A2): the layer is put in its mode once, before
/// the first frame, and never switched, so no toggle can block a measurement. Every pose's frame goes to
/// frames/<mode>/ (PNG), the still poses' per-pixel deviation (f32), and per moving sequence the motion bits
/// (full size) and the quarter-size frames; meta.json lists them with GPU ms and the Clade counters.
#[expect(clippy::too_many_arguments)]
fn render_split(
    m: &str,
    gpu: &Gpu,
    state: &LevelEditorState,
    rd: &mut HelioRenderer,
    plants: &[Plant],
    out: &Path,
    size: u32,
    settle_n: usize,
    still_n: usize,
    quick: bool,
    azimuths: u32,
    want_atlas: usize,
    header: Value,
) {
    let mode = match m {
        "A" | "A2" => Mode::A,
        "B" => Mode::B,
        "C" => Mode::C,
        _ => panic!("CLADE_AB_SPLIT is C, A, B, A2 or score"),
    };
    let dir = out.join("frames").join(m);
    std::fs::create_dir_all(&dir).unwrap();
    {
        let mut world = state.scene.world_mut();
        let layers: Vec<_> = world
            .query::<&FoliageVolume>()
            .filter(|(_, c)| c.file.contains("clade_gate_trees"))
            .map(|(e, _)| e)
            .collect();
        assert_eq!(layers.len(), 1, "the gate level's tree layer");
        let e = layers[0];
        assert!(
            pulsar_world_registry::values::set_world_component_property(
                "FoliageVolume",
                &mut world,
                e,
                "virtual_geometry",
                Box::new(mode == Mode::B)
            )
            .is_ok(),
            "set virtual_geometry"
        );
        if mode == Mode::C {
            assert!(
                pulsar_world_registry::pulsar_scene_model::attachments::set_enabled(
                    &mut world, e, false
                ),
                "the layer is an attached instance"
            );
        }
    }
    // Warm at each species' near camera: B until Clade has landed (its first landing, not a re-landing).
    let t_warm = Instant::now();
    let mut landing = BTreeMap::new();
    for p in plants {
        let cam = near_cam(p);
        let mut landed = None;
        for i in 0..2400 {
            frame(gpu, rd, cam, i);
            if mode != Mode::B || stat(rd, "foliage.stored.vg_instances") > 0.0 {
                landed = Some(i);
                break;
            }
        }
        assert!(
            landed.is_some(),
            "{m}: Clade never landed for {} (2400 frames)",
            p.name
        );
        settle(gpu, rd, cam, 60);
        check_mode(rd, mode);
        println!(
            "warm {m} {}: landed after {} frames, vg_instances {}, listed {}",
            p.name,
            landed.unwrap(),
            stat(rd, "foliage.stored.vg_instances"),
            stat(rd, "foliage.stored.listed")
        );
        landing.insert(p.name, landed.unwrap());
    }
    let mut ready = 0;
    if mode != Mode::C {
        let far = |p: &Plant| {
            look(
                [
                    p.at[0],
                    p.at[1] + p.height * 0.55,
                    p.at[2] + handover(p, size) * 1.5,
                ],
                [p.at[0], p.at[1] + p.height * 0.55 - 1e-3, p.at[2]],
            )
        };
        for round in 0..numf("CLADE_AB_ATLAS_ROUNDS", 200.0) as usize {
            for p in plants {
                frame(gpu, rd, far(p), round);
            }
            ready = impostor_runtime(rd).map_or(0, |r| r.ready().len());
            if ready >= want_atlas {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        println!("atlases ready {ready} of {want_atlas}");
        assert!(
            ready >= want_atlas || var("CLADE_AB_REQUIRE_ATLAS").as_deref() != Some("1"),
            "the impostor atlases did not load"
        );
    }
    println!("warm {m} {:.1} s", t_warm.elapsed().as_secs_f32());
    let mut pose_rows = Vec::new();
    let mut seq_rows = Vec::new();
    for p in plants {
        let t_species = Instant::now();
        let ho = handover(p, size);
        let chunks = chunks_for(p, ho, quick, azimuths);
        for (dlabel, list) in &chunks {
            for (i, q) in list.iter().enumerate() {
                let ms = settle(gpu, rd, q.cam, settle_n);
                let rgb = gpu.read();
                let stem = format!("{}_{dlabel}_{i}", p.name);
                image::save_buffer(
                    dir.join(format!("{stem}.png")),
                    &rgb,
                    size,
                    size,
                    image::ColorType::Rgb8,
                )
                .unwrap();
                let still_pose = q.a == 0 && (q.el == "level" || q.el == "up");
                if still_pose {
                    write_f32(
                        &dir.join(format!("{stem}.still")),
                        &still(gpu, rd, q.cam, still_n),
                    );
                }
                pose_rows.push(json!({"species": p.name, "ho": ho, "d": dlabel, "el": q.el, "a": q.a, "i": i, "stem": stem, "ms": ms, "still": still_pose,
                    "vg_instances": stat(rd, "foliage.stored.vg_instances"), "listed": stat(rd, "foliage.stored.listed")}));
            }
            println!(
                "CHUNK {m} {} d {dlabel}: {} poses, {:.0} s so far",
                p.name,
                list.len(),
                t_species.elapsed().as_secs_f32()
            );
        }
        if mode == Mode::B {
            for (dl, list) in &chunks {
                for q in list
                    .iter()
                    .filter(|q| q.a == 0 && (q.el == "level" || q.el == "under1"))
                {
                    for view in [116u32, 33] {
                        rd.editor_mailbox().set_viewport_debug_mode(view);
                        settle(gpu, rd, q.cam, settle_n.max(16));
                        image::save_buffer(
                            out.join(format!("view{view}_{}_{}_d{dl}.png", p.name, q.el)),
                            &gpu.read(),
                            size,
                            size,
                            image::ColorType::Rgb8,
                        )
                        .unwrap();
                    }
                    rd.editor_mailbox().set_viewport_debug_mode(0);
                }
            }
            // The debug view must be gone before the moving sequences: settle long at the near camera.
            settle(gpu, rd, near_cam(p), 120);
        }
        for (name, cams, dist) in seqs_for(p, ho, quick) {
            settle(gpu, rd, cams[0], settle_n);
            let n = (size * size) as usize;
            let (mut motion, mut quarters) = (Vec::<u8>::new(), Vec::<u8>::new());
            let mut prev: Option<Vec<u8>> = None;
            for (i, cam) in cams.iter().enumerate() {
                frame(gpu, rd, *cam, i);
                let rgb = gpu.read();
                quarters.extend(quarter(&rgb, size as usize));
                let bits_v = match &prev {
                    Some(pr) => bits((0..n).map(|j| d3(&rgb, pr, j) > MOVE)),
                    None => vec![0; n.div_ceil(64)],
                };
                motion.extend(bits_v.iter().flat_map(|w| w.to_le_bytes()));
                prev = Some(rgb);
            }
            let stem = format!("{}_{name}", p.name);
            if mode != Mode::C {
                std::fs::write(dir.join(format!("{stem}.motion")), &motion).unwrap();
            }
            std::fs::write(dir.join(format!("{stem}.q")), &quarters).unwrap();
            seq_rows.push(json!({"species": p.name, "seq": name, "stem": stem, "frames": cams.len(), "d": dist}));
            println!("MOVING {m} {} {name}: {} frames", p.name, cams.len());
        }
        println!(
            "SPECIES {m} {} done in {:.0} s",
            p.name,
            t_species.elapsed().as_secs_f32()
        );
    }
    std::fs::write(dir.join("meta.json"), serde_json::to_vec(&json!({"mode": m, "header": header, "atlases": ready, "landing": landing, "poses": pose_rows, "seqs": seq_rows})).unwrap()).unwrap();
    println!("CLADE_AB_DONE split {m}");
}

/// Split mode's scoring (CLADE_AB_SPLIT=score, no GPU): B against A with C's mask per pose, A2 against A as the
/// floor at every pose (process to process: the same noise B's comparison carries), still flicker, pops.
fn score_split(out: &Path, plants: &[Plant], size: u32) {
    let fr = out.join("frames");
    let meta = |m: &str| -> Value {
        serde_json::from_slice(
            &std::fs::read(fr.join(m).join("meta.json"))
                .unwrap_or_else(|e| panic!("frames/{m}/meta.json: {e}")),
        )
        .unwrap()
    };
    let (ma, ma2, mb, mc) = (meta("A"), meta("A2"), meta("B"), meta("C"));
    let poses_of = |v: &Value| v["poses"].as_array().unwrap().clone();
    let (pa, pa2, pb, pc) = (poses_of(&ma), poses_of(&ma2), poses_of(&mb), poses_of(&mc));
    assert!(
        pa.len() == pb.len() && pa.len() == pc.len() && pa.len() == pa2.len(),
        "the four modes rendered different pose lists"
    );
    let mut rows = Vec::new();
    let mut floor_rows = Vec::new();
    let mut still_rows = Vec::new();
    let mut moving_rows = Vec::new();
    let mut worst: BTreeMap<&str, Vec<(f64, String, Vec<u8>, Vec<u8>)>> = BTreeMap::new();
    for k in 0..pa.len() {
        let (ra, rb) = (&pa[k], &pb[k]);
        assert_eq!(ra["stem"], rb["stem"]);
        let stem = ra["stem"].as_str().unwrap();
        let sp: &str = plants
            .iter()
            .find(|p| p.name == ra["species"].as_str().unwrap())
            .map(|p| p.name)
            .unwrap();
        let (a, b, c, a2) = (
            read_rgb(&fr.join("A").join(format!("{stem}.png"))),
            read_rgb(&fr.join("B").join(format!("{stem}.png"))),
            read_rgb(&fr.join("C").join(format!("{stem}.png"))),
            read_rgb(&fr.join("A2").join(format!("{stem}.png"))),
        );
        let m = compare(&a, &b, &c, size as usize);
        let f = compare(&a, &a2, &c, size as usize);
        let (dlabel, el, az) = (
            ra["d"].as_str().unwrap(),
            ra["el"].as_str().unwrap(),
            ra["a"].as_u64().unwrap(),
        );
        let label = format!("{sp} {el} d{dlabel} a{az}");
        let score = (1.0 - m.iou) / 0.02 + m.colour / 3.0 + m.edge / 0.5;
        let list_w = worst.entry(sp).or_default();
        if m.cov_a > 1e-4 && (list_w.len() < 6 || score > list_w.last().unwrap().0) {
            list_w.push((score, label.clone(), a.clone(), b.clone()));
            list_w.sort_by(|x, y| y.0.total_cmp(&x.0));
            list_w.truncate(6);
        }
        if az == 0 && (el == "level" || el == "down" || el == "under1") {
            sheet(
                &out.join(format!("pose_{sp}_{el}_d{dlabel}.png")),
                &a,
                &b,
                size,
            );
        }
        let ho = ra["ho"].as_f64().unwrap();
        let near = dlabel.parse::<f64>().map_or(true, |d| d < ho / 1.3);
        rows.push(json!({"species": sp, "ho": ho, "d": dlabel, "el": el, "a": az, "cov_a": m.cov_a, "iou": m.iou, "cover": m.cover, "colour": m.colour, "edge": m.edge,
            "ms_a": ra["ms"], "ms_b": rb["ms"], "vg_b": rb["vg_instances"], "no_clade": near && rb["vg_instances"].as_f64().unwrap_or(0.0) == 0.0}));
        floor_rows.push(json!({"species": sp, "d": dlabel, "el": el, "a": az, "iou": f.iou, "cover": f.cover, "colour": f.colour, "edge": f.edge, "ms_a": ra["ms"], "ms_a2": pa2[k]["ms"]}));
        if ra["still"].as_bool() == Some(true) {
            let (sa, sb) = (
                read_f32(&fr.join("A").join(format!("{stem}.still"))),
                read_f32(&fr.join("B").join(format!("{stem}.still"))),
            );
            let mask: Vec<bool> = (0..c.len() / 3)
                .map(|j| d3(&a, &c, j) > MASK || d3(&b, &c, j) > MASK)
                .collect();
            still_rows.push(json!({"species": sp, "d": dlabel, "el": el, "flicker_b": flicker(&sb, &sa, &mask), "flicker_a": flicker(&sa, &sb, &mask)}));
        }
    }
    let n = (size * size) as usize;
    let words = n.div_ceil(64);
    let qn = (size as usize / 4) * (size as usize / 4) * 3;
    for s in mb["seqs"].as_array().unwrap() {
        let stem = s["stem"].as_str().unwrap();
        let frames = s["frames"].as_u64().unwrap() as usize;
        let sp: &str = plants
            .iter()
            .find(|p| p.name == s["species"].as_str().unwrap())
            .map(|p| p.name)
            .unwrap();
        let name = s["seq"].as_str().unwrap();
        let load =
            |m: &str, ext: &str| std::fs::read(fr.join(m).join(format!("{stem}.{ext}"))).unwrap();
        let (qc, qa, qb) = (load("C", "q"), load("A", "q"), load("B", "q"));
        let to_words = |v: Vec<u8>| -> Vec<u64> {
            v.chunks_exact(8)
                .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
                .collect()
        };
        let (mot_a, mot_b) = (to_words(load("A", "motion")), to_words(load("B", "motion")));
        let mut worst_pop: (f64, usize) = (0.0, 0);
        let mut vmax = 0.0f64;
        for i in 0..frames {
            if i == 0 {
                moving_rows.push(json!({"species": sp, "seq": name, "frame": 0, "d": s["d"][0], "pop_b": 0.0, "pop_a": 0.0}));
                continue;
            }
            let (fa, fc) = (&qa[i * qn..(i + 1) * qn], &qc[i * qn..(i + 1) * qn]);
            let plant = ((0..qn / 3).filter(|&j| d3(fa, fc, j) > MASK).count() as u64 * 16)
                .max(n as u64 / 100);
            let (wa, wb) = (
                &mot_a[i * words..(i + 1) * words],
                &mot_b[i * words..(i + 1) * words],
            );
            let only_b: u64 = wa
                .iter()
                .zip(wb)
                .map(|(x, y)| (y & !x).count_ones() as u64)
                .sum();
            let only_a: u64 = wa
                .iter()
                .zip(wb)
                .map(|(x, y)| (x & !y).count_ones() as u64)
                .sum();
            let v = (only_b as f64 / plant as f64, only_a as f64 / plant as f64);
            if v.0 > worst_pop.0 {
                worst_pop = (v.0, i);
            }
            vmax = vmax.max(v.0);
            moving_rows.push(json!({"species": sp, "seq": name, "frame": i, "d": s["d"][i], "pop_b": v.0, "pop_a": v.1}));
        }
        if worst_pop.1 > 0 {
            let i = worst_pop.1;
            sheet(
                &out.join(format!("pop_{sp}_{name}_{i}.png")),
                &qb[(i - 1) * qn..i * qn],
                &qb[i * qn..(i + 1) * qn],
                size / 4,
            );
        }
        println!("MOVING {sp} {name}: {frames} frames, worst pop {vmax:.4}");
    }
    let header = mb["header"].clone();
    let landing: Vec<usize> = mb["landing"]
        .as_object()
        .map(|o| {
            o.values()
                .filter_map(|v| v.as_u64())
                .map(|v| v as usize)
                .collect()
        })
        .unwrap_or_default();
    finish(
        out,
        plants,
        size,
        header,
        rows,
        floor_rows,
        still_rows,
        moving_rows,
        worst,
        landing,
        Vec::new(),
    );
}

#[test]
#[ignore = "needs the bench project; run through bench/clade_ab.sh"]
fn clade_ab() {
    let _session = crate::session::session();
    let t_process = Instant::now();
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .with_test_writer()
        .try_init();
    let root = PathBuf::from(must("CLADE_AB_PROJECT"));
    let out = PathBuf::from(must("CLADE_AB_OUT"));
    std::fs::create_dir_all(&out).unwrap();
    let level = var("CLADE_AB_LEVEL").unwrap_or_else(|| "scene/clade_gate.level".into());
    let gate: Value =
        serde_json::from_slice(&std::fs::read(must("CLADE_AB_GATE")).expect("gate.json"))
            .expect("gate json");
    let only: Option<Vec<String>> =
        var("CLADE_AB_SPECIES").map(|s| s.split(',').map(str::to_owned).collect());
    let plants: Vec<Plant> = gate["plants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            let mesh = p["mesh"].as_str().unwrap();
            let name: &'static str = Box::leak(
                mesh.rsplit('/')
                    .next()
                    .unwrap()
                    .trim_end_matches(".mesh")
                    .to_owned()
                    .into_boxed_str(),
            );
            let f = |k: &str| p[k].as_f64().unwrap();
            Plant {
                name,
                at: [f("x"), f("y"), f("z")],
                height: f("height"),
                radius: f("radius"),
            }
        })
        .filter(|p| {
            only.as_ref()
                .is_none_or(|o| o.iter().any(|s| p.name.contains(s.as_str())))
        })
        .collect();
    let quick = var("CLADE_AB_QUICK").as_deref() == Some("1");
    let size = numf("CLADE_AB_SIZE", 1440.0) as u32;
    let settle_n = numf("CLADE_AB_SETTLE", 12.0) as usize;
    let still_n = numf("CLADE_AB_STILL", 32.0) as usize;
    let azimuths = if quick { 8 } else { 16 };
    let split = var("CLADE_AB_SPLIT");
    if let Some(recorded) = std::fs::read_to_string(out.join(SWITCH_PIXELS_FILE))
        .ok()
        .filter(|_| split.as_deref() == Some("score"))
        .and_then(|v| v.trim().parse::<f64>().ok())
    {
        let _ = SWITCH_PIXELS.set(numf("CLADE_AB_SWITCH_PIXELS", recorded));
    }
    if split.as_deref() == Some("score") {
        score_split(&out, &plants, size);
        return;
    }
    let band = (var("CLADE_AB_CASE").as_deref() == Some("band")).then(|| must("CLADE_AB_BAND"));
    if band.as_deref() == Some("score") {
        let failed = score_band(
            &out,
            &plants,
            size,
            azimuths,
            numf("CLADE_AB_BAND_SLACK", 0.0),
        );
        println!("CLADE_AB_DONE band score");
        assert!(
            failed.is_empty(),
            "Clade steps more than the impostor does at the band: {failed:?}"
        );
        return;
    }

    engine_state::EngineContext::new().set_global();
    // The editor's order (ui_core publish_project_path): register the settings, activate the project, load its
    // saved .pulsar/project/*.toml. CLADE_AB_DEFAULTS=1: the schema defaults instead (no project files), an A/B
    // of the settings themselves.
    let defaults = var("CLADE_AB_DEFAULTS").as_deref() == Some("1");
    pulsar_settings::register_all_settings(engine_state::global_config());
    engine_state::set_project_path(root.to_string_lossy().into_owned());
    if !defaults {
        let settings = engine_state::ProjectSettings::new(&root).expect("the project's settings");
        settings.load_all();
    }
    // CLADE_AB_SET="owner.key=value,...": project settings over the loaded ones (a fix check without a
    // rebuild, e.g. clade.temporal=false). Values: true/false, a number, else text.
    let mut overrides = var("CLADE_AB_SET").unwrap_or_default();
    let apply = |list: &str| {
        for item in list.split(',').filter(|s| !s.trim().is_empty()) {
            let (path, value) = item
                .split_once('=')
                .expect("CLADE_AB_SET item is owner.key=value");
            let (owner, key) = path
                .trim()
                .split_once('.')
                .expect("CLADE_AB_SET path is owner.key");
            let value = value.trim();
            let v = match value {
                "true" => engine_state::settings::ConfigValue::Bool(true),
                "false" => engine_state::settings::ConfigValue::Bool(false),
                _ => match value.parse::<f64>() {
                    Ok(n) => engine_state::settings::ConfigValue::Float(n),
                    Err(_) => engine_state::settings::ConfigValue::String(value.to_owned()),
                },
            };
            engine_state::settings::renderer_settings::set(
                engine_state::settings::global_config(),
                owner,
                key,
                v,
            )
            .unwrap_or_else(|e| panic!("set {owner}.{key}: {e:?}"));
            println!("override {owner}.{key} = {value}");
        }
    };
    apply(&overrides);
    // The hand-over distance, from the switch size before the band case changes it.
    let switch_size = match engine_state::settings::renderer_settings::in_effect(
        engine_state::settings::global_config(),
        "impostors",
        "switch_size",
    ) {
        Some(engine_state::settings::ConfigValue::Int(n)) => n as f64,
        Some(engine_state::settings::ConfigValue::Float(n)) => n,
        other => panic!("impostors.switch_size is {other:?}"),
    };
    let switch = switch_render_pixels(
        var("CLADE_AB_SWITCH_PIXELS").and_then(|v| v.parse().ok()),
        switch_size,
        numf("CLADE_AB_VIEW_SCALE", 0.75),
    );
    SWITCH_PIXELS.set(switch).expect("set once");
    std::fs::write(out.join(SWITCH_PIXELS_FILE), format!("{switch}\n")).unwrap();
    println!("hand-over at {switch} render pixels");
    // The band case's own settings, after CLADE_AB_SET so that they hold.
    let mut band_settings = "";
    match band.as_deref() {
        None | Some("background") => {}
        Some("full" | "clade") => band_settings = "impostors.enabled=false",
        Some("impostor") => {
            band_settings =
                "impostors.enabled=true,impostors.switch_size=4096,impostors.dissolve_band=0"
        }
        Some(other) => {
            panic!("CLADE_AB_BAND is background, full, impostor, clade or score, not {other}")
        }
    }
    apply(band_settings);
    if !band_settings.is_empty() {
        overrides = format!("{overrides},{band_settings}")
            .trim_start_matches(',')
            .to_owned();
    }
    let setting = |owner: &str, key: &str| {
        engine_state::settings::renderer_settings::in_effect(
            engine_state::settings::global_config(),
            owner,
            key,
        )
        .map(|v| format!("{v:?}"))
        .unwrap_or_default()
    };
    let settings_line = format!(
        "settings {}{}: rendering.render_scale {}, rendering.tsr_quality {}, impostors.switch_size {}, gi.enabled {}, clade.temporal {}",
        if defaults { "schema defaults" } else { "project" },
        if overrides.is_empty() { String::new() } else { format!(" + {overrides}") },
        setting("rendering", "render_scale"), setting("rendering", "tsr_quality"), setting("impostors", "switch_size"), setting("gi", "enabled"), setting("clade", "temporal")
    );
    println!("{settings_line}");
    // CLADE_AB_TSR: the temporal path (off, performance, balanced, quality, native); default the project's
    // (the bench: balanced at render_scale 0.75), as the player sees it. Off shows the raw noise.
    let tsr = var("CLADE_AB_TSR");
    if let Some(q) = &tsr {
        engine_state::settings::global_config()
            .owner_handle(engine_state::settings::NS_PROJECT, "rendering")
            .expect("rendering settings")
            .set("tsr_quality", q.as_str())
            .expect("tsr_quality");
    }
    let tsr = tsr.unwrap_or_else(|| "project".into());
    // The editor's instance flags (release: none, so no indirect-call validation; WGPU_* overrides). wgpu's
    // defaults validate indirect calls, which hid the editor-only loss of indirect first_instance on DX12
    // (every VG hardware bin re-read bin 0's rows, 2026-12-11): the harness must run as the editor does.
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::from_env().unwrap_or(wgpu::Backends::DX12),
        flags: helio::recommended_instance_flags(),
        ..wgpu::InstanceDescriptor::new_without_display_handle_from_env()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("adapter");
    let adapter_name = adapter.get_info().name;
    println!(
        "adapter {adapter_name}, flags {:?}, TSR {}, BC {}",
        helio::recommended_instance_flags(),
        var("CLADE_AB_TSR").unwrap_or_else(|| "project".into()),
        adapter
            .features()
            .contains(wgpu::Features::TEXTURE_COMPRESSION_BC)
    );
    let features = adapter.features();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        // As every engine device: BC textures (compressed atlases and textures), or the run measures RGBA8.
        required_features: helio::required_wgpu_features(features)
            | (features & wgpu::Features::TEXTURE_COMPRESSION_BC),
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        experimental_features: helio::required_experimental_features(features),
        ..Default::default()
    }))
    .expect("device");
    // CLADE_AB_WIDTH: the vbuffer case at the editor's frame (3440 x 1440); the A/B suite itself is square.
    let width = numf("CLADE_AB_WIDTH", size as f64) as u32;
    assert!(
        width == size || var("CLADE_AB_CASE").is_some(),
        "CLADE_AB_WIDTH is for CLADE_AB_CASE only"
    );
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width,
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
    let gpu = Gpu {
        device,
        queue,
        texture,
        width,
        size,
    };
    let state = LevelEditorState::new();
    ui_level_editor::scene_edit::level_io::load_from_file(
        &mut state.scene.world_mut(),
        root.join(&level),
    )
    .expect("load the level");
    let mut rd = HelioRenderer::new(state.scene.shared_scene());
    // Realtime animation (foliage wind, shader-graph `time`) runs on wall time: two processes, or two modes at
    // different moments, capture the leaves at different wind phases. In split mode that made classic against
    // classic (A/A2) differ by a colour of 25-40 near the plant, as much as Clade against classic (2026-12-11).
    // Frozen (the toolbar's Realtime off: clock delta 0 from the first frame) every frame sees the same wind.
    // CLADE_AB_REALTIME=1: wall time (wind on), to judge the plant in motion.
    let realtime = var("CLADE_AB_REALTIME").as_deref() == Some("1");
    rd.editor_mailbox().set_viewport_realtime(realtime);
    let realtime_note = if realtime {
        "realtime (wind on wall time)"
    } else {
        "animation frozen"
    };
    println!("{realtime_note}");
    use engine_backend::subsystems::render::helio_renderer::pipelines;
    rd.editor_mailbox()
        .set_render_pipeline(Some(pipelines::migrate_pipeline_id(
            pipelines::LEGACY_DEFAULT_PIPELINE.to_string(),
        )));
    if let Some(m) = split.as_deref() {
        let header = json!(format!("adapter {adapter_name}, {size}x{size}, TSR {tsr}, {realtime_note}, {settings_line}, settle {settle_n}, still {still_n}, quick {quick}, split processes (C, A, B, A2: no toggles)"));
        render_split(
            m,
            &gpu,
            &state,
            &mut rd,
            &plants,
            &out,
            size,
            settle_n,
            still_n,
            quick,
            azimuths,
            gate["plants"].as_array().unwrap().len(),
            header,
        );
        return;
    }
    // Warm: every species' Clade cooked and landed (the cook is cached beside the source), the impostors baked.
    let t_warm = Instant::now();
    // The band case's impostor picture switches every plant to its stand-in (switch_size 4096), so Clade
    // never lands there: warm it on the classic path.
    let warm = if band.as_deref() == Some("impostor") {
        Mode::A
    } else {
        Mode::B
    };
    for p in &plants {
        let cam = look(
            [p.at[0], p.at[1] + p.height * 0.55, p.at[2] + 10.0],
            [p.at[0], p.at[1] + p.height * 0.55, p.at[2]],
        );
        let f = set_mode(&gpu, &state, &mut rd, warm, cam);
        println!(
            "warm {}: {warm:?} settled in {f} frames, vg_instances {}",
            p.name,
            stat(&rd, "foliage.stored.vg_instances")
        );
    }
    // The impostors: every species' stored atlas loaded (the far side of the hand-over draws them; with none
    // the plant draws nothing there and every far pose would compare two empty views).
    let t_atlas = Instant::now();
    let far = |p: &Plant| {
        look(
            [
                p.at[0],
                p.at[1] + p.height * 0.55,
                p.at[2] + handover(p, size) * 1.5,
            ],
            [p.at[0], p.at[1] + p.height * 0.55 - 1e-3, p.at[2]],
        )
    };
    let want = gate["plants"].as_array().unwrap().len();
    let mut ready = 0;
    'atlas: for round in 0..numf("CLADE_AB_ATLAS_ROUNDS", 200.0) as usize {
        for p in &plants {
            frame(&gpu, &mut rd, far(p), round);
        }
        ready = impostor_runtime(&rd).map_or(0, |r| r.ready().len());
        if ready >= want {
            break 'atlas;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    println!(
        "atlases ready {ready} of {want} after {:.1} s",
        t_atlas.elapsed().as_secs_f32()
    );
    // Without the atlases, past the dissolve both modes draw nothing there: the far side is not measured (the
    // poses there have no plant and are not judged), only reported. CLADE_AB_REQUIRE_ATLAS=1 stops instead.
    if ready < plants.len() {
        println!("NO_ATLAS: {ready} of {want} impostor atlases loaded headless; the far side of the hand-over is not measured");
        assert!(
            var("CLADE_AB_REQUIRE_ATLAS").as_deref() != Some("1"),
            "the impostor atlases did not load"
        );
    }
    let atlas_note = if ready < plants.len() {
        format!(
            "NO ATLAS ({ready} of {want} loaded): the far side of the hand-over is not measured"
        )
    } else {
        format!("atlases {ready} of {want}")
    };
    println!("warm {:.1} s", t_warm.elapsed().as_secs_f32());
    // The layer must hold the gate's plants (a damaged file loads as none, and every pose would measure an empty level).
    let held_plants: usize = state
        .scene
        .world()
        .query::<&FoliageVolume>()
        .filter(|(_, c)| c.file.contains("clade_gate_trees"))
        .map(|(_, c)| c.instances.len())
        .sum();
    assert_eq!(
        held_plants,
        gate["plants"].as_array().unwrap().len(),
        "the gate layer's plants: is scene/clade_gate_trees.foliage readable?"
    );

    // CLADE_AB_CASE=vbuffer: Clade's plant must reach the visibility buffer (any leaf material, one- or two-sided:
    // a two-sided leaf graph once sent its clusters to the masked bins and nothing reached it, 2026-12-11). For
    // the first species, at 5, 10 and 20 m level, up and down (azimuth 0): B's plant coverage over A's (C's
    // mask) must be at least CLADE_AB_CASE_MIN_COVER (0.85), with composed instances drawn. Sheets per pose.
    if var("CLADE_AB_CASE").as_deref() == Some("vbuffer") {
        let p = plants[0];
        NEAR.with(|n| n.set(Some(near_cam(&p))));
        let min_cover = numf("CLADE_AB_CASE_MIN_COVER", 0.85);
        // CLADE_AB_CASE_D: the distances (default 5,10,20); CLADE_AB_CASE_ALL=1: every pose at them (all azimuths,
        // elevations and the straight-down ones), not only level, up and down at azimuth 0.
        let ds: Vec<f64> = var("CLADE_AB_CASE_D").map_or(vec![5.0, 10.0, 20.0], |s| {
            s.split(',').map(|x| x.trim().parse().unwrap()).collect()
        });
        let all = var("CLADE_AB_CASE_ALL").as_deref() == Some("1");
        let qs: Vec<(f64, Pose)> = ds
            .iter()
            .flat_map(|&d| {
                poses(&p, d, azimuths)
                    .into_iter()
                    .filter(move |q| all || (q.a == 0 && ["level", "up", "down"].contains(&q.el)))
                    .map(move |q| (d, q))
            })
            .collect();
        let mut frames: Vec<[Vec<u8>; 3]> = vec![[Vec::new(), Vec::new(), Vec::new()]; qs.len()];
        let mut vg = vec![0f32; qs.len()];
        for (k, m) in [Mode::C, Mode::A, Mode::B].into_iter().enumerate() {
            set_mode(&gpu, &state, &mut rd, m, qs[0].1.cam);
            // A re-enabled layer's classic materials may still be compiling (a changed leaf graph): the first
            // pose after C -> A once drew the sky only. Settle long at the first pose before any capture.
            settle(&gpu, &mut rd, qs[0].1.cam, 120);
            for (i, (_, q)) in qs.iter().enumerate() {
                settle(&gpu, &mut rd, q.cam, settle_n.max(16));
                frames[i][k] = gpu.read();
                if k == 2 {
                    vg[i] = stat(&rd, "foliage.stored.vg_instances");
                }
            }
        }
        let mut failed = 0;
        for (i, (d, q)) in qs.iter().enumerate() {
            let [c, a, b] = &frames[i];
            let r = compare(a, b, c, gpu.width as usize);
            let ok = r.cov_a < 0.005 || (r.cover >= min_cover && vg[i] > 0.0);
            failed += !ok as usize;
            sheet_wh(
                &out.join(format!(
                    "case_vbuffer_{}_{}_a{}_d{d}.png",
                    p.name, q.el, q.a
                )),
                a,
                b,
                gpu.width,
                size,
            );
            println!("CASE vbuffer {} {} a{} d{d} {}x{size}: cover {:.3} iou {:.3} colour {:.1} cov_a {:.4} vg_instances {}: {}", p.name, q.el, q.a, gpu.width, r.cover, r.iou, r.colour, r.cov_a, vg[i], if ok { "PASS" } else { "FAIL" });
        }
        println!(
            "CASE vbuffer {}: {} of {} poses fail (min cover {min_cover})",
            p.name,
            failed,
            qs.len()
        );
        println!("CLADE_AB_DONE case");
        assert_eq!(
            failed, 0,
            "Clade's plant did not reach the visibility buffer at {failed} poses"
        );
        return;
    }

    if let Some(picture) = band.as_deref() {
        let mode = match picture {
            "background" => Mode::C,
            "clade" => Mode::B,
            _ => Mode::A,
        };
        if picture == "impostor" {
            assert!(
                ready >= want,
                "the impostor picture needs every atlas: {ready} of {want}"
            );
        }
        let view = numf("CLADE_AB_VIEW", 0.0) as u32;
        for p in &plants {
            NEAR.with(|n| n.set(Some(near_cam(p))));
            let d = band_distance(p, size);
            let list = band_poses(p, d, azimuths);
            set_mode(&gpu, &state, &mut rd, mode, list[0].cam);
            rd.editor_mailbox().set_viewport_debug_mode(view);
            settle(&gpu, &mut rd, list[0].cam, 120);
            for q in &list {
                settle(&gpu, &mut rd, q.cam, settle_n.max(32));
                let path = band_file(&out, picture, p.name, q.el, q.a);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                image::save_buffer(&path, &gpu.read(), size, size, image::ColorType::Rgb8).unwrap();
            }
            println!(
                "BAND {picture} {}: {} poses at {d:.1} m, view {view} ({settings_line})",
                p.name,
                list.len()
            );
        }
        println!("CLADE_AB_DONE band {picture}");
        return;
    }

    // CLADE_AB_PROBE_TOGGLE=1: which switch loses Clade. B (warm) -> A -> B; then -> C -> B; then -> C -> A -> B.
    if var("CLADE_AB_PROBE_TOGGLE").as_deref() == Some("1") {
        let p = plants[0];
        NEAR.with(|n| {
            n.set(Some(look(
                [p.at[0], p.at[1] + p.height * 0.55, p.at[2] + 10.0],
                [p.at[0], p.at[1] + p.height * 0.55 - 1e-3, p.at[2]],
            )))
        });
        let cam = NEAR.with(|n| n.get()).unwrap();
        for (name, seq) in [
            ("A->B", vec![Mode::A, Mode::B]),
            ("C->B", vec![Mode::C, Mode::B]),
            ("C->A->B", vec![Mode::C, Mode::A, Mode::B]),
            ("A->B again", vec![Mode::A, Mode::B]),
        ] {
            println!("PROBE sequence {name}");
            for m in seq {
                set_mode(&gpu, &state, &mut rd, m, cam);
            }
        }
        // Bark check at beech_B level 10 m azimuth 0, in B: Clade's level view (116) and the lit frame.
        let q = poses(&p, 10.0, azimuths)
            .into_iter()
            .find(|q| q.el == "level" && q.a == 0)
            .unwrap();
        for mode in [116u32, 0] {
            rd.editor_mailbox().set_viewport_debug_mode(mode);
            settle(&gpu, &mut rd, q.cam, settle_n.max(16));
            let rgb = gpu.read();
            image::save_buffer(
                out.join(format!("probe_{}_level_d10_m{mode}.png", p.name)),
                &rgb,
                size,
                size,
                image::ColorType::Rgb8,
            )
            .unwrap();
        }
        println!(
            "PROBE vg_instances at level 10 m: {}",
            stat(&rd, "foliage.stored.vg_instances")
        );
        println!("CLADE_AB_DONE probe");
        return;
    }
    let mut rows: Vec<Value> = Vec::new();
    let mut floor_rows: Vec<Value> = Vec::new();
    let mut still_rows: Vec<Value> = Vec::new();
    let mut moving_rows: Vec<Value> = Vec::new();
    // The worst poses' frames, per species: (score, label, A, B).
    let mut worst: BTreeMap<&str, Vec<(f64, String, Vec<u8>, Vec<u8>)>> = BTreeMap::new();
    let mut toggles: Vec<usize> = Vec::new();
    for p in &plants {
        let t_species = Instant::now();
        NEAR.with(|n| {
            n.set(Some(look(
                [p.at[0], p.at[1] + p.height * 0.55, p.at[2] + 10.0],
                [p.at[0], p.at[1] + p.height * 0.55 - 1e-3, p.at[2]],
            )))
        });
        let ho = handover(p, size);
        let base: &[f64] = if quick {
            &[2.0, 5.0, 10.0, 20.0, 40.0]
        } else {
            &[
                1.0, 2.0, 3.5, 5.0, 7.5, 10.0, 15.0, 20.0, 30.0, 40.0, 60.0, 80.0,
            ]
        };
        let mut ds: Vec<f64> = base
            .iter()
            .copied()
            .chain([ho - 5.0, ho + 5.0])
            .chain(if quick {
                vec![]
            } else {
                vec![ho, ho * 1.5, ho * 2.0]
            })
            .filter(|d| *d >= 1.0 && *d <= ho * 3.0)
            .collect();
        ds.sort_by(f64::total_cmp);
        ds.dedup_by(|a, b| (*a - *b).abs() < 0.08 * *b);
        println!(
            "SPECIES {} hand-over {ho:.1} m (dissolve from {:.1} m), distances {:?}",
            p.name,
            ho / (1.0 + numf("CLADE_AB_DISSOLVE", 0.25)),
            ds.iter()
                .map(|d| (d * 10.0).round() / 10.0)
                .collect::<Vec<_>>()
        );
        let mut chunks: Vec<(String, Vec<Pose>)> = ds
            .iter()
            .map(|d| (format!("{d:.1}"), poses(p, *d, azimuths)))
            .collect();
        chunks.insert(0, ("under".into(), under(p)));
        for (dlabel, list) in &chunks {
            let mut held: [Vec<Vec<u8>>; 2] = [Vec::new(), Vec::new()];
            let mut cost_a = Vec::new();
            let mut still_a: Vec<Vec<f32>> = Vec::new();
            let still_poses: Vec<usize> = list
                .iter()
                .enumerate()
                .filter(|(_, q)| q.a == 0 && (q.el == "level" || q.el == "up"))
                .map(|(i, _)| i)
                .collect();
            for (k, mode) in [Mode::C, Mode::A].into_iter().enumerate() {
                toggles.push(set_mode(&gpu, &state, &mut rd, mode, list[0].cam));
                for (i, q) in list.iter().enumerate() {
                    let ms = settle(&gpu, &mut rd, q.cam, settle_n);
                    held[k].push(gpu.read());
                    if mode == Mode::A {
                        cost_a.push(ms);
                        if still_poses.contains(&i) {
                            still_a.push(still(&gpu, &mut rd, q.cam, still_n));
                        }
                    }
                }
            }
            toggles.push(set_mode(&gpu, &state, &mut rd, Mode::B, list[0].cam));
            if let Ok(d) = dlabel.parse::<f64>() {
                if d < ho / 1.3 {
                    settle(&gpu, &mut rd, list[1].cam, settle_n);
                    assert!(
                        stat(&rd, "foliage.stored.vg_instances") > 0.0,
                        "mode B drew no Clade at {d} m (hand-over {ho:.1} m)"
                    );
                }
            }
            let mut b_frames: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
            let mut s = 0;
            for (i, q) in list.iter().enumerate() {
                let ms = settle(&gpu, &mut rd, q.cam, settle_n);
                let b = gpu.read();
                let m = compare(&held[1][i], &b, &held[0][i], size as usize);
                let label = format!("{} {} d{dlabel} a{}", p.name, q.el, q.a);
                let score = (1.0 - m.iou) / 0.02 + m.colour / 3.0 + m.edge / 0.5;
                let list_w = worst.entry(p.name).or_default();
                if m.cov_a > 1e-4 && (list_w.len() < 6 || score > list_w.last().unwrap().0) {
                    list_w.push((score, label.clone(), held[1][i].clone(), b.clone()));
                    list_w.sort_by(|x, y| y.0.total_cmp(&x.0));
                    list_w.truncate(6);
                }
                // Representative sheets, pass or fail: level and down at azimuth 0, every distance.
                if q.a == 0 && (q.el == "level" || q.el == "down" || q.el == "under1") {
                    sheet(
                        &out.join(format!("pose_{}_{}_d{dlabel}.png", p.name, q.el)),
                        &held[1][i],
                        &b,
                        size,
                    );
                }
                rows.push(json!({"species": p.name, "ho": ho, "d": dlabel, "el": q.el, "a": q.a, "cov_a": m.cov_a, "iou": m.iou, "cover": m.cover,
                    "colour": m.colour, "edge": m.edge, "ms_a": cost_a[i], "ms_b": ms}));
                if still_poses.contains(&i) {
                    let sb = still(&gpu, &mut rd, q.cam, still_n);
                    let mask: Vec<bool> = (0..held[0][i].len() / 3)
                        .map(|j| {
                            d3(&held[1][i], &held[0][i], j) > MASK || d3(&b, &held[0][i], j) > MASK
                        })
                        .collect();
                    still_rows.push(json!({"species": p.name, "d": dlabel, "el": q.el, "flicker_b": flicker(&sb, &still_a[s], &mask), "flicker_a": flicker(&still_a[s], &sb, &mask)}));
                    s += 1;
                }
                if q.a % 4 == 0 && (q.el == "level" || q.el == "top" || q.el.starts_with("under")) {
                    b_frames.insert(i, b);
                }
            }
            // The floor: A again at the poses kept from B's pass.
            toggles.push(set_mode(&gpu, &state, &mut rd, Mode::A, list[0].cam));
            for &i in b_frames.keys() {
                let ms = settle(&gpu, &mut rd, list[i].cam, settle_n);
                let a2 = gpu.read();
                let m = compare(&held[1][i], &a2, &held[0][i], size as usize);
                floor_rows.push(json!({"species": p.name, "d": dlabel, "el": list[i].el, "a": list[i].a, "iou": m.iou, "cover": m.cover, "colour": m.colour, "edge": m.edge, "ms_a": cost_a[i], "ms_a2": ms}));
            }
            println!(
                "CHUNK {} d {dlabel}: {} poses, {:.0} s so far",
                p.name,
                list.len(),
                t_species.elapsed().as_secs_f32()
            );
        }
        // Who draws what in B: Clade's own debug views at the representative poses (116: the plant level each
        // Clade piece drew at; 33: the virtual-geometry raster tier). Pixels these colour are Clade's; bark or
        // leaves left lit are drawn by something else (a fallback).
        toggles.push(set_mode(
            &gpu,
            &state,
            &mut rd,
            Mode::B,
            NEAR.with(|n| n.get()).unwrap(),
        ));
        for (dl, list) in &chunks {
            for q in list
                .iter()
                .filter(|q| q.a == 0 && (q.el == "level" || q.el == "under1"))
            {
                for mode in [116u32, 33] {
                    rd.editor_mailbox().set_viewport_debug_mode(mode);
                    settle(&gpu, &mut rd, q.cam, settle_n.max(16));
                    let rgb = gpu.read();
                    image::save_buffer(
                        out.join(format!("view{mode}_{}_{}_d{dl}.png", p.name, q.el)),
                        &rgb,
                        size,
                        size,
                        image::ColorType::Rgb8,
                    )
                    .unwrap();
                }
                rd.editor_mailbox().set_viewport_debug_mode(0);
            }
        }
        settle(&gpu, &mut rd, NEAR.with(|n| n.get()).unwrap(), 30);
        // Moving: the dolly and the turns.
        let c = [p.at[0], p.at[1] + p.height * 0.55, p.at[2]];
        let mut dolly = Vec::new();
        let mut d = 1.0;
        while d <= ho * 3.0 {
            dolly.push(look(
                [p.at[0], c[1], p.at[2] + d],
                [c[0], c[1] - 1e-3, c[2]],
            ));
            d *= 1.015;
        }
        let mut seqs: Vec<(String, Vec<EditorCameraState>, Vec<f64>)> = vec![(
            "dolly".into(),
            dolly.clone(),
            (0..dolly.len()).map(|i| 1.015f64.powi(i as i32)).collect(),
        )];
        if !quick {
            for r in [5.0, 20.0, ho - 5.0, ho + 5.0] {
                let turn: Vec<EditorCameraState> = (0..360)
                    .map(|k| {
                        let az = (k as f64).to_radians();
                        look(
                            [p.at[0] + az.sin() * r, c[1], p.at[2] + az.cos() * r],
                            [c[0], c[1] - 1e-3, c[2]],
                        )
                    })
                    .collect();
                seqs.push((format!("turn{r:.0}"), turn, vec![r; 360]));
            }
        }
        for (name, cams, dist) in &seqs {
            let (v, w) = moving(&gpu, &state, &mut rd, cams);
            if let Some((prev, cur, i)) = w {
                sheet(
                    &out.join(format!("pop_{}_{name}_{i}.png", p.name)),
                    &prev,
                    &cur,
                    size,
                );
            }
            for (i, (pb, pa)) in v.iter().enumerate() {
                moving_rows.push(json!({"species": p.name, "seq": name, "frame": i, "d": dist[i], "pop_b": pb, "pop_a": pa}));
            }
            println!(
                "MOVING {} {name}: {} frames, worst pop {:.4}",
                p.name,
                v.len(),
                v.iter().map(|x| x.0).fold(0.0, f64::max)
            );
        }
        println!(
            "SPECIES {} done in {:.0} s",
            p.name,
            t_species.elapsed().as_secs_f32()
        );
    }

    let header = json!(format!("adapter {adapter_name}, {size}x{size}, TSR {tsr}, {realtime_note}, {settings_line}, {atlas_note}, settle {settle_n}, still {still_n}, quick {quick}, {:.0} s", t_process.elapsed().as_secs_f32()));
    let landing = LANDING.with(|l| l.borrow().clone());
    finish(
        &out,
        &plants,
        size,
        header,
        rows,
        floor_rows,
        still_rows,
        moving_rows,
        worst,
        landing,
        toggles,
    );
}

/// Thresholds from the A/A floor, verdicts, the report (report.md, results.json, worst sheets).
#[expect(clippy::too_many_arguments)]
fn finish(
    out: &Path,
    plants: &[Plant],
    size: u32,
    header: Value,
    mut rows: Vec<Value>,
    floor_rows: Vec<Value>,
    still_rows: Vec<Value>,
    moving_rows: Vec<Value>,
    worst: BTreeMap<&str, Vec<(f64, String, Vec<u8>, Vec<u8>)>>,
    landing: Vec<usize>,
    toggles: Vec<usize>,
) {
    // Thresholds from the A/A floor.
    let floor = |k: &str| -> f64 {
        let mut v: Vec<f64> = floor_rows
            .iter()
            .map(|r| match k {
                "iou" => 1.0 - r["iou"].as_f64().unwrap(),
                "cover" => (r["cover"].as_f64().unwrap() - 1.0).abs(),
                "ms" => {
                    (r["ms_a2"].as_f64().unwrap_or(0.0) - r["ms_a"].as_f64().unwrap_or(0.0)).abs()
                }
                _ => r[k].as_f64().unwrap(),
            })
            .filter(|x| x.is_finite())
            .collect();
        p95(&mut v)
    };
    let t_iou = (3.0 * floor("iou")).max(numf("CLADE_AB_MIN_IOU_LOSS", 0.02));
    let t_colour = (3.0 * floor("colour")).max(numf("CLADE_AB_MIN_COLOUR", 3.0));
    let t_edge = (3.0 * floor("edge")).max(numf("CLADE_AB_MIN_EDGE", 0.5));
    let t_cover = (3.0 * floor("cover")).max(numf("CLADE_AB_MIN_COVER", 0.03));
    let t_cost = (3.0 * floor("ms")).max(numf("CLADE_AB_MIN_COST_MS", 0.05));
    let mut fa: Vec<f64> = still_rows
        .iter()
        .map(|r| r["flicker_a"].as_f64().unwrap())
        .collect();
    let t_flicker = (3.0 * p95(&mut fa)).max(numf("CLADE_AB_MIN_FLICKER", 0.002));
    let mut pa: Vec<f64> = moving_rows
        .iter()
        .map(|r| r["pop_a"].as_f64().unwrap())
        .collect();
    let t_pop = (3.0 * p95(&mut pa)).max(numf("CLADE_AB_MIN_POP", 0.01));
    let thresholds = json!({"iou_loss": t_iou, "colour": t_colour, "edge": t_edge, "cover": t_cover, "cost_ms": t_cost, "flicker": t_flicker, "pop": t_pop});

    // Verdicts and the report.
    let mut md = format!(
        "# Clade A/B suite\n\n{}\n\nThresholds (max(3 x A/A floor p95, minimum)): {thresholds}\n\n",
        header.as_str().unwrap_or_default()
    );
    let mut verdicts = Vec::new();
    for r in rows.iter_mut() {
        let present = r["cov_a"].as_f64().unwrap() > 1e-4;
        let look_fail = r["no_clade"].as_bool() == Some(true)
            || present
                && (1.0 - r["iou"].as_f64().unwrap() > t_iou
                    || r["colour"].as_f64().unwrap() > t_colour
                    || r["edge"].as_f64().unwrap() > t_edge
                    || (r["cover"].as_f64().unwrap() - 1.0).abs() > t_cover);
        let cost_fail =
            r["ms_b"].as_f64().unwrap_or(0.0) > r["ms_a"].as_f64().unwrap_or(0.0) + t_cost;
        r["look_fail"] = json!(look_fail);
        r["cost_fail"] = json!(cost_fail);
        verdicts.push((
            r["species"].as_str().unwrap().to_owned(),
            r["d"].as_str().unwrap().to_owned(),
            r["el"].as_str().unwrap().to_owned(),
            look_fail,
            cost_fail,
        ));
    }
    for p in plants {
        md += &format!("## {}\n\nhand-over {:.1} m. Cells: look failures / cost failures / poses.\n\n| d \\ elevation | under | up | level | down | top |\n|---|---|---|---|---|---|\n", p.name, handover(p, size));
        let mut ds: Vec<String> = verdicts
            .iter()
            .filter(|v| v.0 == p.name)
            .map(|v| v.1.clone())
            .collect();
        ds.dedup();
        for d in &ds {
            md += &format!("| {d} |");
            for el in ["under", "up", "level", "down", "top"] {
                let cell: Vec<_> = verdicts
                    .iter()
                    .filter(|v| v.0 == p.name && &v.1 == d && v.2.starts_with(el))
                    .collect();
                md += &if cell.is_empty() {
                    " |".to_owned()
                } else {
                    format!(
                        " {}/{}/{} |",
                        cell.iter().filter(|v| v.3).count(),
                        cell.iter().filter(|v| v.4).count(),
                        cell.len()
                    )
                };
            }
            md += "\n";
        }
        md += "\nCost, median GPU ms of the frame per distance (A classic, B Clade):\n\n| d | A | B | B - A |\n|---|---|---|---|\n";
        for d in &ds {
            let mut a: Vec<f64> = rows
                .iter()
                .filter(|r| r["species"] == p.name && r["d"].as_str() == Some(d))
                .filter_map(|r| r["ms_a"].as_f64())
                .collect();
            let mut b: Vec<f64> = rows
                .iter()
                .filter(|r| r["species"] == p.name && r["d"].as_str() == Some(d))
                .filter_map(|r| r["ms_b"].as_f64())
                .collect();
            a.sort_by(f64::total_cmp);
            b.sort_by(f64::total_cmp);
            if !a.is_empty() && !b.is_empty() {
                let (ma, mb) = (a[a.len() / 2], b[b.len() / 2]);
                md += &format!("| {d} | {ma:.3} | {mb:.3} | {:+.3} |\n", mb - ma);
            }
        }
        let fl: Vec<_> = still_rows
            .iter()
            .filter(|r| r["species"] == p.name && r["flicker_b"].as_f64().unwrap() > t_flicker)
            .map(|r| {
                format!(
                    "{} {} ({:.4})",
                    r["d"],
                    r["el"],
                    r["flicker_b"].as_f64().unwrap()
                )
            })
            .collect();
        md += &format!(
            "\nStill flicker failures: {}\n",
            if fl.is_empty() {
                "none".into()
            } else {
                fl.join(", ")
            }
        );
        let pops: Vec<_> = moving_rows
            .iter()
            .filter(|r| r["species"] == p.name && r["pop_b"].as_f64().unwrap() > t_pop)
            .map(|r| {
                format!(
                    "{} f{} d{:.1} ({:.3})",
                    r["seq"].as_str().unwrap(),
                    r["frame"],
                    r["d"].as_f64().unwrap(),
                    r["pop_b"].as_f64().unwrap()
                )
            })
            .collect();
        md += &format!(
            "\nPops: {} {}\n\n",
            pops.len(),
            pops.iter().take(30).cloned().collect::<Vec<_>>().join(", ")
        );
        for (k, (score, label, a, b)) in worst.get(p.name).into_iter().flatten().enumerate() {
            let file = format!("worst_{}_{k}.png", p.name);
            sheet(&out.join(&file), a, b, size);
            md += &format!("- worst {k}: {label} (score {score:.2}): {file}\n");
        }
        md += "\n";
    }
    let mut ts = toggles.clone();
    ts.sort();
    let mut lf = landing.clone();
    lf.sort();
    md += &format!(
        "Clade landing after a switch to B, frames: median {}, max {} (n {})
",
        lf.get(lf.len() / 2).unwrap_or(&0),
        lf.last().unwrap_or(&0),
        lf.len()
    );
    md += &format!(
        "Mode switch settle frames: median {}, max {}\n",
        ts.get(ts.len() / 2).unwrap_or(&0),
        ts.last().unwrap_or(&0)
    );
    std::fs::write(out.join("report.md"), &md).unwrap();
    std::fs::write(
        out.join("results.json"),
        serde_json::to_vec(&json!({"header": header, "thresholds": thresholds, "poses": rows, "floor": floor_rows, "still": still_rows, "moving": moving_rows, "toggles": toggles})).unwrap(),
    )
    .unwrap();
    let fails = verdicts.iter().filter(|v| v.3 || v.4).count();
    println!("CLADE_AB_DONE {} poses, {fails} failed", verdicts.len());
}

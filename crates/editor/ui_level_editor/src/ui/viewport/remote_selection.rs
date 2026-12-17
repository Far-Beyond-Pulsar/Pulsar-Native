//! The other participants of a shared session in the viewport: each one's
//! editor camera, floating where they are, in their color and with their name.
//! (What they have selected is outlined in their color by the renderer.)

use std::sync::{Arc, Mutex};

use engine_backend::services::gpu_renderer::GpuRenderer;
use gpui::{prelude::*, *};

use crate::state::LevelEditorState;

/// Most tags drawn at once (a large selection would paint a wall of them).
const MAX_TAGS: usize = 64;

/// One tag: who, in which color, and where (normalized viewport coordinates).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Marker {
    pub color: u32,
    pub name: String,
    pub x: f32,
    pub y: f32,
    /// Which way the camera faces on screen, radians (`None` when unknown).
    pub toward: Option<f32>,
}

/// The cameras to draw now. Empty without a shared session.
pub(super) fn markers(state: &LevelEditorState, gpu: &Arc<Mutex<GpuRenderer>>) -> Vec<Marker> {
    let Some(collab) = state.scene.collab.as_ref() else {
        return Vec::new();
    };
    let (views, names) = {
        let session = collab.lock();
        let names: std::collections::HashMap<u32, String> =
            session.people().into_iter().map(|(p, n, _, _)| (p, n)).collect();
        (session.views(), names)
    };
    if views.is_empty() {
        return Vec::new();
    }
    // The UI thread never waits for the renderer: when the render thread has
    // it, the cameras of the last frame stay.
    let Ok(gpu) = gpu.try_lock() else {
        return LAST.lock().map(|last| last.clone()).unwrap_or_default();
    };
    // What others sent arrives about thirty times a second; what is drawn
    // glides: each camera follows its newest sample with a critically damped
    // spring advanced by the real time since the last frame (idempotent within
    // one instant, so the signature and the build can both ask).
    let smoothed = smoothed_views(&views.into_iter().take(MAX_TAGS).collect::<Vec<_>>());
    let mut out = Vec::new();
    for (pid, color, at, look) in smoothed {
        let name = names.get(&pid).cloned().unwrap_or_else(|| format!("Editor {pid}"));
        let position = [f64::from(at[0]), f64::from(at[1]), f64::from(at[2])];
        let Some([x, y]) = gpu.project_world_point(position) else { continue };
        if !(-0.05..=1.05).contains(&x) || !(-0.05..=1.05).contains(&y) {
            continue;
        }
        // Where it looks: a point a metre ahead, to turn the camera toward it.
        let ahead = engine_backend::subsystems::render::EditorCameraState { position, yaw: look[0], pitch: look[1] }.focus_point(1.0);
        let toward = gpu.project_world_point(ahead).map(|[ax, ay]| (ay - y).atan2(ax - x));
        out.push(Marker { color, name, x, y, toward });
    }
    if let Ok(mut last) = LAST.lock() {
        *last = out.clone();
    }
    out
}

/// Time constant of the glide: the drawn camera trails the newest sample by
/// about twice this.
const SMOOTH_TIME: f32 = 0.04;
/// A jump farther than this (world units) is a teleport, not a glide.
const SNAP_DISTANCE: f32 = 500.0;

/// The glide of every participant's camera, by participant.
struct Glides {
    at: std::time::Instant,
    by_pid: std::collections::HashMap<u32, Glide>,
}
static GLIDES: Mutex<Option<Glides>> = Mutex::new(None);

/// The cameras advanced to now: `(participant, color, position, [yaw, pitch])`.
fn smoothed_views(views: &[(u32, u32, [f32; 3], [f32; 2])]) -> Vec<(u32, u32, [f32; 3], [f32; 2])> {
    let now = std::time::Instant::now();
    let Ok(mut guard) = GLIDES.lock() else {
        return views.to_vec();
    };
    let g = guard.get_or_insert_with(|| Glides { at: now, by_pid: Default::default() });
    let dt = now.saturating_duration_since(g.at).as_secs_f32().min(0.1);
    g.at = now;
    g.by_pid.retain(|pid, _| views.iter().any(|v| v.0 == *pid));
    views
        .iter()
        .map(|&(pid, color, at, look)| {
            let target = Pose { at, yaw: look[0], pitch: look[1] };
            let glide = g.by_pid.entry(pid).or_insert_with(|| Glide::at(target));
            glide.step(target, dt);
            (pid, color, glide.pose.at, [glide.pose.yaw, glide.pose.pitch])
        })
        .collect()
}

/// A camera pose: world position, yaw and pitch (radians).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Pose {
    pub at: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
}

/// A pose that chases a target with a critically damped spring per component.
#[derive(Clone, Copy, Debug)]
pub(super) struct Glide {
    pub pose: Pose,
    vel: [f32; 5],
}

impl Glide {
    pub fn at(pose: Pose) -> Self {
        Glide { pose, vel: [0.0; 5] }
    }

    /// Advance `dt` seconds toward `target`. Yaw takes the short way round.
    /// Returns whether it is still moving (a repaint is due).
    pub fn step(&mut self, target: Pose, dt: f32) -> bool {
        let far = (0..3).any(|i| (target.at[i] - self.pose.at[i]).abs() > SNAP_DISTANCE);
        if far {
            *self = Glide::at(target);
            return false;
        }
        let yaw_target = self.pose.yaw + wrap_pi(target.yaw - self.pose.yaw);
        let goal = [target.at[0], target.at[1], target.at[2], yaw_target, target.pitch];
        let mut cur = [self.pose.at[0], self.pose.at[1], self.pose.at[2], self.pose.yaw, self.pose.pitch];
        let mut moving = false;
        for i in 0..5 {
            let (p, v) = smooth_damp(cur[i], self.vel[i], goal[i], SMOOTH_TIME, dt);
            // At rest to well under a pixel or a hundredth of a degree: land.
            let eps = if i < 3 { 1e-3 } else { 2e-4 };
            if (goal[i] - p).abs() < eps && v.abs() < eps * 4.0 {
                cur[i] = goal[i];
                self.vel[i] = 0.0;
            } else {
                cur[i] = p;
                self.vel[i] = v;
                moving = true;
            }
        }
        self.pose = Pose { at: [cur[0], cur[1], cur[2]], yaw: wrap_pi(cur[3]), pitch: cur[4] };
        if !moving {
            self.pose.yaw = wrap_pi(target.yaw);
        }
        moving
    }
}

/// `a` wrapped into `(-pi, pi]`.
pub(super) fn wrap_pi(a: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    let r = (a + PI).rem_euclid(TAU) - PI;
    if r <= -PI { PI } else { r }
}

/// One critically damped spring step (the closed-form approximation used by
/// most engines): returns the new value and velocity. `smooth_time` is about
/// the time to reach the target; `dt` may vary frame to frame.
pub(super) fn smooth_damp(cur: f32, vel: f32, target: f32, smooth_time: f32, dt: f32) -> (f32, f32) {
    if dt <= 0.0 {
        return (cur, vel);
    }
    let omega = 2.0 / smooth_time.max(1e-4);
    let x = omega * dt;
    let exp = 1.0 / (1.0 + x + 0.48 * x * x + 0.235 * x * x * x);
    let change = cur - target;
    let temp = (vel + omega * change) * dt;
    let new_vel = (vel - omega * temp) * exp;
    let new_cur = target + (change + temp) * exp;
    (new_cur, new_vel)
}

/// The tags of the last frame the renderer could be asked.
static LAST: Mutex<Vec<Marker>> = Mutex::new(Vec::new());

/// The markers a repaint must follow: whole pixels, so a still camera is quiet.
pub(super) fn signature(markers: &[Marker], size: Size<Pixels>) -> Vec<(u32, i32, i32)> {
    markers
        .iter()
        .map(|m| (m.color, (m.x * f32::from(size.width)) as i32, (m.y * f32::from(size.height)) as i32))
        .collect()
}

/// Side of the square each camera glyph is drawn in.
const GLYPH: f32 = 72.0;

/// The cameras, placed over the viewport element of `bounds`: a body, a lens
/// and a faint view cone turned the way the camera looks, with the name below.
pub(super) fn overlay(markers: &[Marker], bounds: Option<Bounds<Pixels>>) -> AnyElement {
    let Some(bounds) = bounds else { return div().into_any_element() };
    div()
        .absolute()
        .size_full()
        .children(markers.iter().map(|m| {
            let color: Hsla = rgb(m.color).into();
            let toward = m.toward;
            div()
                .absolute()
                .left(bounds.size.width * m.x - px(GLYPH / 2.0))
                .top(bounds.size.height * m.y - px(GLYPH / 2.0))
                .w(px(GLYPH))
                .child(
                    canvas(|_, _, _| {}, move |b, (), window, _| paint_camera(window, b, color, toward))
                        .w(px(GLYPH))
                        .h(px(GLYPH)),
                )
                .child(
                    div()
                        .flex()
                        .justify_center()
                        .child(div().px_1().rounded_sm().bg(color).text_xs().text_color(white()).child(m.name.clone())),
                )
        }))
        .into_any_element()
}

/// The camera glyph in `b`, its front toward `toward` (screen angle, radians).
fn paint_camera(window: &mut Window, b: Bounds<Pixels>, color: Hsla, toward: Option<f32>) {
    let c = b.origin + point(b.size.width / 2.0, b.size.height / 2.0);
    let a = toward.unwrap_or(0.0);
    let (f, r) = ((a.cos(), a.sin()), (-a.sin(), a.cos()));
    let at = |along: f32, across: f32| c + point(px(f.0 * along + r.0 * across), px(f.1 * along + r.1 * across));
    let polygon = |builder: &mut PathBuilder, pts: &[(f32, f32)]| {
        for (i, (along, across)) in pts.iter().enumerate() {
            if i == 0 {
                builder.move_to(at(*along, *across));
            } else {
                builder.line_to(at(*along, *across));
            }
        }
        builder.close();
    };
    // The view cone first, so the body sits over it.
    if toward.is_some() {
        let mut cone = PathBuilder::fill();
        polygon(&mut cone, &[(12.0, -3.0), (34.0, -13.0), (34.0, 13.0), (12.0, 3.0)]);
        if let Ok(path) = cone.build() {
            window.paint_path(path, color.opacity(0.22));
        }
    }
    // Body, then the lens barrel in front of it.
    let mut body = PathBuilder::fill();
    polygon(&mut body, &[(-11.0, -7.0), (5.0, -7.0), (5.0, 7.0), (-11.0, 7.0)]);
    if let Ok(path) = body.build() {
        window.paint_path(path, color);
    }
    let mut lens = PathBuilder::fill();
    polygon(&mut lens, &[(5.0, -3.0), (12.0, -5.0), (12.0, 5.0), (5.0, 3.0)]);
    if let Ok(path) = lens.build() {
        window.paint_path(path, white());
    }
    // A small viewfinder bump on the back top.
    let mut bump = PathBuilder::fill();
    polygon(&mut bump, &[(-9.0, -7.0), (-3.0, -7.0), (-4.0, -10.0), (-8.0, -10.0)]);
    if let Ok(path) = bump.build() {
        window.paint_path(path, color);
    }
    let mut edge = PathBuilder::stroke(px(1.25));
    polygon(&mut edge, &[(-11.0, -7.0), (5.0, -7.0), (5.0, 7.0), (-11.0, 7.0)]);
    if let Ok(path) = edge.build() {
        window.paint_path(path, white());
    }
}

#[cfg(test)]
mod tests {
    use super::{smooth_damp, wrap_pi, Glide, Pose};
    use std::f32::consts::PI;

    fn pose(x: f32, yaw: f32) -> Pose {
        Pose { at: [x, 0.0, 0.0], yaw, pitch: 0.0 }
    }

    #[test]
    fn wrap_takes_the_short_way() {
        assert!((wrap_pi(3.0 * PI) - PI).abs() < 1e-4);
        assert!((wrap_pi(-PI - 0.1) - (PI - 0.1)).abs() < 1e-4);
        assert!(wrap_pi(0.25).abs() - 0.25 < 1e-6);
    }

    #[test]
    fn a_sample_is_followed_without_overshoot_and_comes_to_rest() {
        let mut g = Glide::at(pose(0.0, 0.0));
        let target = pose(10.0, 0.0);
        let mut last = 0.0;
        let mut frames = 0;
        while g.step(target, 1.0 / 120.0) {
            assert!(g.pose.at[0] >= last, "never goes back");
            assert!(g.pose.at[0] <= 10.0 + 1e-3, "never overshoots");
            last = g.pose.at[0];
            frames += 1;
            assert!(frames < 600, "comes to rest");
        }
        assert_eq!(g.pose.at[0], 10.0);
        // Already at rest: stays put and reports no motion.
        assert!(!g.step(target, 1.0 / 60.0));
    }

    #[test]
    fn a_camera_sampled_at_30_hz_glides_each_frame_instead_of_stepping() {
        // The sender moves at 5 units/s, sampled every 33 ms; we draw at 120 fps.
        let mut g = Glide::at(pose(0.0, 0.0));
        let dt = 1.0 / 120.0;
        let mut t = 0.0f32;
        let mut sample = 0.0f32;
        let mut prev = 0.0f32;
        let mut biggest = 0.0f32;
        let mut next_sample = 0.0f32;
        while t < 1.5 {
            if t >= next_sample {
                sample = 5.0 * t;
                next_sample += 1.0 / 30.0;
            }
            g.step(pose(sample, 0.0), dt);
            if t > 0.4 {
                biggest = biggest.max((g.pose.at[0] - prev).abs());
                assert!(g.pose.at[0] >= prev, "monotone");
            }
            prev = g.pose.at[0];
            t += dt;
        }
        // The raw samples jump 5/30 = 0.167 at once; the drawn camera moves at
        // most a few hundredths per frame (5 / 120 = 0.042 at constant speed).
        assert!(biggest < 0.06, "largest per-frame step {biggest}");
        // And it trails the newest sample by about the smoothing time, not more.
        assert!(sample - g.pose.at[0] < 5.0 * 0.15, "lag {}", sample - g.pose.at[0]);
    }

    #[test]
    fn yaw_crosses_the_wrap_the_short_way_and_a_teleport_snaps() {
        let mut g = Glide::at(pose(0.0, PI - 0.05));
        g.step(pose(0.0, -PI + 0.05), 1.0 / 60.0);
        // 0.1 rad apart across the wrap: the glide must not swing the long way.
        assert!(g.pose.yaw.abs() > 3.0, "stayed near pi: {}", g.pose.yaw);
        g.step(pose(10_000.0, 0.0), 1.0 / 60.0);
        assert_eq!(g.pose.at[0], 10_000.0);
    }

    #[test]
    fn zero_time_changes_nothing() {
        let mut g = Glide::at(pose(1.0, 0.0));
        g.step(pose(5.0, 1.0), 0.0);
        assert_eq!(g.pose, pose(1.0, 0.0));
    }
}

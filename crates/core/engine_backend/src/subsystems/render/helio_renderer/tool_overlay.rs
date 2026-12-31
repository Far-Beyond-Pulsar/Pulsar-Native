//! What an editor tool draws over its viewport from its own state: selected
//! edges and faces, manipulators, dimension labels.
//!
//! The editor publishes a [`ToolOverlay`] through the viewport's mailbox
//! ([`super::HelioEditorMailbox::set_tool_overlay`]). Each drawn frame turns it
//! into Helio debug geometry with that frame's camera, so a width in pixels
//! holds at any distance: [`OverlayDepth::Tested`] geometry goes to the editor
//! line layers, which the scene hides, and [`OverlayDepth::OnTop`] geometry to
//! the debug pass the gizmo draws with. Text is drawn by the editor's UI at
//! the positions [`super::HelioEditorMailbox::tool_overlay_labels`] gives.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use glam::{DVec3, Vec3};
use helio::WorldVertex;

use super::interaction::View;

/// The debug-layer name of the depth-tested geometry.
pub(super) const TOOL_OVERLAY_LAYER: &str = "editor.tool_overlay";

/// Geometry nearer the camera than this (along its view) is cut off.
const NEAR: f32 = 0.1;

/// Whether the scene hides a shape that is behind it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverlayDepth {
    #[default]
    Tested,
    OnTop,
}

/// A line between two world positions, `width` logical pixels wide.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayLine {
    pub from: [f64; 3],
    pub to: [f64; 3],
    pub color: [f32; 4],
    pub width: f32,
    pub depth: OverlayDepth,
}

/// A square of `size` logical pixels facing the camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayPoint {
    pub position: [f64; 3],
    pub color: [f32; 4],
    pub size: f32,
    pub depth: OverlayDepth,
}

/// A filled triangle, blended by its colour's alpha.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayTriangle {
    pub corners: [[f64; 3]; 3],
    pub color: [f32; 4],
    pub depth: OverlayDepth,
}

/// Text centred on a world position, always over the scene.
#[derive(Clone, Debug, PartialEq)]
pub struct OverlayLabel {
    pub position: [f64; 3],
    pub text: String,
    pub color: [f32; 4],
}

/// Everything a tool draws over a viewport.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolOverlay {
    pub lines: Vec<OverlayLine>,
    pub points: Vec<OverlayPoint>,
    pub triangles: Vec<OverlayTriangle>,
    pub labels: Vec<OverlayLabel>,
}

impl ToolOverlay {
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
            && self.points.is_empty()
            && self.triangles.is_empty()
            && self.labels.is_empty()
    }
}

/// A label placed on the last drawn frame: `at` is 0..1 from the view's top
/// left.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedLabel {
    pub at: [f32; 2],
    pub text: String,
    pub color: [f32; 4],
}

/// The overlay as the UI thread last set it and the labels as the render
/// thread last placed them, shared between a viewport's mailbox and renderer.
#[derive(Clone, Default)]
pub(super) struct ToolOverlaySlot(Arc<Slot>);

#[derive(Default)]
struct Slot {
    overlay: Mutex<Arc<ToolOverlay>>,
    changed: AtomicBool,
    labels: Mutex<Vec<PlacedLabel>>,
}

impl ToolOverlaySlot {
    /// Replace the overlay; one equal to it wakes no frame.
    pub(super) fn set(&self, overlay: ToolOverlay) {
        let mut shown = self
            .0
            .overlay
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if **shown != overlay {
            *shown = Arc::new(overlay);
            self.0.changed.store(true, Ordering::Release);
        }
    }

    /// Whether a new overlay has not been drawn yet.
    pub(super) fn changed(&self) -> bool {
        self.0.changed.load(Ordering::Acquire)
    }

    /// The overlay to draw now.
    pub(super) fn take(&self) -> Arc<ToolOverlay> {
        self.0.changed.store(false, Ordering::Release);
        self.0
            .overlay
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(super) fn set_labels(&self, labels: Vec<PlacedLabel>) {
        *self.0.labels.lock().unwrap_or_else(PoisonError::into_inner) = labels;
    }

    pub(super) fn labels(&self) -> Vec<PlacedLabel> {
        self.0
            .labels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// The camera and viewport a frame is drawn with: the gizmo's [`View`], and
/// the screen axes a point faces.
#[derive(Clone)]
pub(super) struct OverlayView {
    pub view: View,
    pub right: Vec3,
    pub up: Vec3,
    /// What bends the picture (`None`: nothing does).
    pub lens: Option<super::DrawnLens>,
}

/// An overlay's geometry for one frame: line pairs and triangle triples.
#[derive(Default)]
pub(super) struct OverlayGeometry {
    pub tested_lines: Vec<WorldVertex>,
    pub tested_triangles: Vec<WorldVertex>,
    pub top_lines: Vec<WorldVertex>,
    pub top_triangles: Vec<WorldVertex>,
    pub labels: Vec<PlacedLabel>,
}

impl OverlayView {
    fn orthographic(&self) -> bool {
        self.view.ortho_half_height > 0.0
    }

    fn depth(&self, relative: Vec3) -> f32 {
        relative.dot(self.view.forward)
    }

    /// World units one logical pixel spans at `relative`.
    fn pixel(&self, relative: Vec3) -> f32 {
        self.view.world_height(self.depth(relative).max(NEAR)) / self.view.size.y.max(1.0)
    }

    /// The part of the segment in front of the camera. An orthographic view
    /// cuts nothing.
    fn clip(&self, a: Vec3, b: Vec3) -> Option<(Vec3, Vec3)> {
        if self.orthographic() {
            return Some((a, b));
        }
        let (da, db) = (self.depth(a), self.depth(b));
        let cut = |from: Vec3, to: Vec3, from_depth: f32, to_depth: f32| {
            from.lerp(to, (NEAR - from_depth) / (to_depth - from_depth))
        };
        match (da >= NEAR, db >= NEAR) {
            (true, true) => Some((a, b)),
            (true, false) => Some((a, cut(a, b, da, db))),
            (false, true) => Some((cut(a, b, da, db), b)),
            (false, false) => None,
        }
    }

    /// Where `position` is on screen, 0..1 from the top left; `None` behind
    /// the camera or outside the view.
    fn place(&self, position: [f64; 3]) -> Option<[f32; 2]> {
        let straight = self.view.project(self.view.relative(position))? / self.view.size;
        let at = match &self.lens {
            Some(lens) => lens.shown_at(straight)?,
            None => straight,
        };
        at.to_array()
            .iter()
            .all(|value| (0.0..=1.0).contains(value))
            .then_some(at.to_array())
    }

    fn line(&self, line: &OverlayLine, lines: &mut Vec<WorldVertex>, tris: &mut Vec<WorldVertex>) {
        let (from, to) = (self.view.relative(line.from), self.view.relative(line.to));
        let Some((a, b)) = self.clip(from, to) else {
            return;
        };
        let vertex = |v: Vec3| WorldVertex::new(self.view.vertex(v), line.color);
        if line.width <= 1.0 {
            lines.extend([vertex(a), vertex(b)]);
            return;
        }
        let toward_eye = if self.orthographic() {
            -self.view.forward
        } else {
            -(a + b) * 0.5
        };
        let side = (b - a).cross(toward_eye).normalize_or_zero();
        let side = if side == Vec3::ZERO { self.right } else { side };
        let (wa, wb) = (
            side * (line.width * 0.5 * self.pixel(a)),
            side * (line.width * 0.5 * self.pixel(b)),
        );
        tris.extend([a - wa, a + wa, b + wb, a - wa, b + wb, b - wb].map(vertex));
    }

    fn point(&self, point: &OverlayPoint, tris: &mut Vec<WorldVertex>) {
        let center = self.view.relative(point.position);
        if !self.orthographic() && self.depth(center) < NEAR {
            return;
        }
        let half = point.size * 0.5 * self.pixel(center);
        let (x, y) = (self.right * half, self.up * half);
        let vertex = |v: Vec3| WorldVertex::new(self.view.vertex(v), point.color);
        let [a, b, c, d] = [
            center - x - y,
            center + x - y,
            center + x + y,
            center - x + y,
        ];
        tris.extend([a, b, c, a, c, d].map(vertex));
    }

    /// The geometry of `overlay` seen from this view.
    pub(super) fn geometry(&self, overlay: &ToolOverlay) -> OverlayGeometry {
        let mut out = OverlayGeometry::default();
        for triangle in &overlay.triangles {
            let target = match triangle.depth {
                OverlayDepth::Tested => &mut out.tested_triangles,
                OverlayDepth::OnTop => &mut out.top_triangles,
            };
            target.extend(
                triangle
                    .corners
                    .map(|corner| WorldVertex::new(DVec3::from_array(corner), triangle.color)),
            );
        }
        for line in &overlay.lines {
            match line.depth {
                OverlayDepth::Tested => {
                    self.line(line, &mut out.tested_lines, &mut out.tested_triangles)
                }
                OverlayDepth::OnTop => self.line(line, &mut out.top_lines, &mut out.top_triangles),
            }
        }
        // After the lines, so a vertex shows over the edges that meet in it.
        for point in &overlay.points {
            match point.depth {
                OverlayDepth::Tested => self.point(point, &mut out.tested_triangles),
                OverlayDepth::OnTop => self.point(point, &mut out.top_triangles),
            }
        }
        out.labels = overlay
            .labels
            .iter()
            .filter_map(|label| {
                Some(PlacedLabel {
                    at: self.place(label.position)?,
                    text: label.text.clone(),
                    color: label.color,
                })
            })
            .collect();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec2;

    /// At the origin looking down -Z with a 90 degree field of view, 200
    /// pixels high.
    fn view() -> OverlayView {
        let projection = glam::camera::rh::proj::directx::perspective(
            std::f32::consts::FRAC_PI_2,
            2.0,
            0.1,
            1000.0,
        );
        let matrix =
            projection * glam::camera::rh::view::look_at_mat4(Vec3::ZERO, -Vec3::Z, Vec3::Y);
        OverlayView {
            view: View {
                matrix,
                size: Vec2::new(400.0, 200.0),
                tan_half_fov_y: 1.0,
                ..View::default()
            },
            right: Vec3::X,
            up: Vec3::Y,
            lens: None,
        }
    }

    fn line(from: [f64; 3], to: [f64; 3], width: f32, depth: OverlayDepth) -> OverlayLine {
        OverlayLine {
            from,
            to,
            color: [1.0; 4],
            width,
            depth,
        }
    }

    #[test]
    fn a_width_in_pixels_holds_at_any_distance() {
        for distance in [1.0, 50.0] {
            let overlay = ToolOverlay {
                lines: vec![line(
                    [-1.0, 0.0, -distance],
                    [1.0, 0.0, -distance],
                    4.0,
                    OverlayDepth::OnTop,
                )],
                ..Default::default()
            };
            let geometry = view().geometry(&overlay);
            assert_eq!(geometry.top_triangles.len(), 6);
            assert!(geometry.tested_triangles.is_empty());
            let height =
                (geometry.top_triangles[1].position - geometry.top_triangles[0].position).length();
            // 4 of 200 pixels, of a view `2 * distance` high there.
            let expected = 4.0 / 200.0 * 2.0 * distance;
            assert!((height - expected).abs() < expected * 0.05, "{height}");
        }
    }

    #[test]
    fn a_thin_line_stays_a_line_and_is_cut_at_the_camera() {
        let overlay = ToolOverlay {
            lines: vec![
                line([0.0, 0.0, -2.0], [0.0, 0.0, 2.0], 1.0, OverlayDepth::Tested),
                line([0.0, 0.0, 1.0], [0.0, 0.0, 2.0], 1.0, OverlayDepth::Tested),
            ],
            ..Default::default()
        };
        let geometry = view().geometry(&overlay);
        assert_eq!(geometry.tested_lines.len(), 2);
        assert!((geometry.tested_lines[1].position.z + f64::from(NEAR)).abs() < 1e-5);
    }

    #[test]
    fn labels_are_placed_on_screen_and_dropped_behind_the_camera() {
        let label = |position| OverlayLabel {
            position,
            text: "2 m".into(),
            color: [1.0; 4],
        };
        let overlay = ToolOverlay {
            labels: vec![label([0.0, 0.0, -5.0]), label([0.0, 0.0, 5.0])],
            ..Default::default()
        };
        let geometry = view().geometry(&overlay);
        assert_eq!(geometry.labels.len(), 1);
        let [x, y] = geometry.labels[0].at;
        assert!((x - 0.5).abs() < 1e-4 && (y - 0.5).abs() < 1e-4);
    }

    #[test]
    fn an_unchanged_overlay_wakes_no_frame() {
        let slot = ToolOverlaySlot::default();
        slot.set(ToolOverlay::default());
        assert!(!slot.changed());
        let overlay = ToolOverlay {
            points: vec![OverlayPoint {
                position: [0.0; 3],
                color: [1.0; 4],
                size: 6.0,
                depth: OverlayDepth::OnTop,
            }],
            ..Default::default()
        };
        slot.set(overlay.clone());
        assert!(slot.changed());
        assert_eq!(*slot.take(), overlay);
        slot.set(overlay);
        assert!(!slot.changed());
    }
}

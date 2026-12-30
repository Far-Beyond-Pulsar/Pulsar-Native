//! Drag handles a tool mode draws over the viewport: screen-sized dots that
//! are dragged along a world axis (the faces of a box, a radius, a height),
//! in a perspective or an orthographic view.
//!
//! A mode builds its [`Dot`]s from the selection, draws them with [`draw`]
//! (in [`ToolMode::overlay`](crate::tool_modes::ToolMode::overlay)), picks one
//! with [`pick`] on press, follows the pointer with an [`AxisDrag`] and writes
//! the component through a [`PropertyDrag`]: the value shows while dragging,
//! the release is one undo step and Escape puts the old value back.

use glam::{DQuat, DVec3};

use super::ExtensionCommand;
use crate::commands::{CommandResult, SceneCommand, execute_command};
use crate::scene_edit::components;
use crate::state::LevelEditorState;
use crate::tool_modes::{
    CameraFrame, OverlayDepth, OverlayLine, OverlayPoint, ToolModeContext, ToolOverlay,
    ViewportFrame,
};

/// How near the pointer must be to a dot, in pixels.
pub const REACH_PIXELS: f32 = 10.0;
/// Geometry nearer the eye than this is not picked.
const NEAR: f64 = 0.1;

/// The viewport's view, for turning pointer positions into rays and world
/// positions into pixels.
#[derive(Clone, Copy, Debug)]
pub struct View {
    eye: DVec3,
    forward: DVec3,
    right: DVec3,
    up: DVec3,
    /// Tangent of half the vertical field of view.
    tan: f64,
    /// Half the world height of an orthographic view.
    ortho: Option<f64>,
    width: f64,
    height: f64,
}

impl View {
    /// The view a pointer event was made in; `None` while the viewport has no
    /// size.
    pub fn of(ctx: &ToolModeContext) -> Option<Self> {
        Self::new(
            ctx.camera,
            ctx.viewport,
            ctx.state.editor.view_ortho_half_height,
        )
    }

    pub fn new(
        camera: CameraFrame,
        viewport: ViewportFrame,
        ortho_half_height: Option<f32>,
    ) -> Option<Self> {
        if !(viewport.width > 0.0 && viewport.height > 0.0) {
            return None;
        }
        let (sy, cy) = f64::from(camera.yaw).sin_cos();
        let (sp, cp) = f64::from(camera.pitch).sin_cos();
        let forward = DVec3::new(sy * cp, sp, -cy * cp);
        let right = DVec3::new(cy, 0.0, sy);
        Some(Self {
            eye: DVec3::from_array(camera.position),
            forward,
            right,
            up: right.cross(forward).normalize_or_zero(),
            tan: (f64::from(camera.fov).to_radians() * 0.5).tan(),
            ortho: ortho_half_height.map(f64::from),
            width: f64::from(viewport.width),
            height: f64::from(viewport.height),
        })
    }

    /// The eye's ray through the pointer: origin and unit direction. `x` and
    /// `y` are 0..1 from the view's top left.
    pub fn ray(&self, x: f32, y: f32) -> (DVec3, DVec3) {
        let ndc_x = f64::from(x) * 2.0 - 1.0;
        let ndc_y = 1.0 - f64::from(y) * 2.0;
        let aspect = self.width / self.height;
        match self.ortho {
            Some(half) => (
                self.eye + self.right * ndc_x * half * aspect + self.up * ndc_y * half,
                self.forward,
            ),
            None => (
                self.eye,
                (self.forward
                    + self.right * ndc_x * self.tan * aspect
                    + self.up * ndc_y * self.tan)
                    .normalize(),
            ),
        }
    }

    /// Where `point` is in the view, in pixels from its top left; `None`
    /// behind the eye.
    pub fn project(&self, point: DVec3) -> Option<[f32; 2]> {
        let relative = point - self.eye;
        let half_height = match self.ortho {
            Some(half) => half,
            None => {
                let depth = relative.dot(self.forward);
                if depth < NEAR {
                    return None;
                }
                depth * self.tan
            }
        };
        let ndc_x = relative.dot(self.right) / (half_height * self.width / self.height);
        let ndc_y = relative.dot(self.up) / half_height;
        Some([
            ((ndc_x + 1.0) * 0.5 * self.width) as f32,
            ((1.0 - ndc_y) * 0.5 * self.height) as f32,
        ])
    }

    /// The world length of a pixel at `point`.
    pub fn pixel_size(&self, point: DVec3) -> f64 {
        let half = self
            .ortho
            .unwrap_or_else(|| (point - self.eye).dot(self.forward).max(NEAR) * self.tan);
        2.0 * half / self.height
    }

    /// The pointer position in pixels.
    pub fn pixels(&self, x: f32, y: f32) -> [f32; 2] {
        [x * self.width as f32, y * self.height as f32]
    }
}

/// A handle: a screen-sized dot at `position` that is dragged along `axis`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dot<I> {
    pub id: I,
    pub position: DVec3,
    /// The world direction a drag moves it along (the direction in which the
    /// value grows).
    pub axis: DVec3,
    pub color: [f32; 4],
    /// Size in logical pixels.
    pub size: f32,
}

/// The dot under the pointer (`x`, `y` 0..1), the nearest in pixels within
/// [`REACH_PIXELS`].
pub fn pick<'a, I>(view: &View, dots: &'a [Dot<I>], x: f32, y: f32) -> Option<&'a Dot<I>> {
    let [px, py] = view.pixels(x, y);
    dots.iter()
        .filter_map(|dot| {
            let [dx, dy] = view.project(dot.position)?;
            let distance = (dx - px).hypot(dy - py);
            (distance <= REACH_PIXELS).then_some((dot, distance))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(dot, _)| dot)
}

/// Adds the dots to a mode's overlay, over the scene.
pub fn draw<I>(overlay: &mut ToolOverlay, dots: &[Dot<I>]) {
    overlay.points.extend(dots.iter().map(|dot| OverlayPoint {
        position: dot.position.to_array(),
        color: dot.color,
        size: dot.size,
        depth: OverlayDepth::OnTop,
    }));
}

/// The pointer moving a point along a world line.
#[derive(Clone, Copy, Debug)]
pub struct AxisDrag {
    anchor: DVec3,
    axis: DVec3,
    start: f64,
}

impl AxisDrag {
    /// A drag of the point at `anchor` along `axis`, from the pointer at
    /// `(x, y)`. `None` when the view looks along the axis.
    pub fn begin(view: &View, anchor: DVec3, axis: DVec3, x: f32, y: f32) -> Option<Self> {
        let axis = axis.try_normalize()?;
        let start = along(view, anchor, axis, x, y)?;
        Some(Self {
            anchor,
            axis,
            start,
        })
    }

    /// How far along the axis the pointer has taken the point since the drag
    /// began, in metres.
    pub fn travel(&self, view: &View, x: f32, y: f32) -> Option<f64> {
        along(view, self.anchor, self.axis, x, y).map(|t| t - self.start)
    }
}

/// The distance along the line `anchor + t * axis` of its point nearest the
/// pointer's ray.
fn along(view: &View, anchor: DVec3, axis: DVec3, x: f32, y: f32) -> Option<f64> {
    let (origin, direction) = view.ray(x, y);
    let between = axis.dot(direction);
    let spread = 1.0 - between * between;
    // Looking within a few degrees along the axis: a pixel is too far.
    if spread < 0.01 {
        return None;
    }
    let offset = origin - anchor;
    Some((axis.dot(offset) - between * direction.dot(offset)) / spread)
}

/// A face of a box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Face {
    /// 0, 1 or 2 for X, Y or Z.
    pub axis: usize,
    /// -1.0 or 1.0.
    pub side: f64,
}

/// An oriented box in the world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoxShape {
    pub center: DVec3,
    pub rotation: DQuat,
    /// Half extents in the box's own space, in world metres.
    pub half: DVec3,
}

impl BoxShape {
    /// The six faces in order -X, +X, -Y, +Y, -Z, +Z.
    pub const FACES: [Face; 6] = [
        Face {
            axis: 0,
            side: -1.0,
        },
        Face { axis: 0, side: 1.0 },
        Face {
            axis: 1,
            side: -1.0,
        },
        Face { axis: 1, side: 1.0 },
        Face {
            axis: 2,
            side: -1.0,
        },
        Face { axis: 2, side: 1.0 },
    ];

    /// The outward world normal of `face`.
    pub fn normal(&self, face: Face) -> DVec3 {
        let mut local = DVec3::ZERO;
        local[face.axis] = face.side;
        self.rotation * local
    }

    /// The middle of `face`.
    pub fn face_center(&self, face: Face) -> DVec3 {
        self.center + self.normal(face) * self.half[face.axis]
    }

    /// A dot on the middle of each face, dragged outward.
    pub fn dots(&self, color: [f32; 4]) -> [Dot<Face>; 6] {
        Self::FACES.map(|face| Dot {
            id: face,
            position: self.face_center(face),
            axis: self.normal(face),
            color,
            size: 9.0,
        })
    }

    /// The box with `face` moved `travel` metres outward and the opposite face
    /// where it was; never thinner than `least`.
    pub fn moved(&self, face: Face, travel: f64, least: f64) -> Self {
        let half = (self.half[face.axis] + travel * 0.5).max(least * 0.5);
        let shift = half - self.half[face.axis];
        let mut moved = *self;
        moved.half[face.axis] = half;
        moved.center += self.normal(face) * shift;
        moved
    }

    /// The corner at the signs `(x, y, z)`.
    fn corner(&self, corner: usize) -> DVec3 {
        let sign = |bit| if corner & bit == 0 { -1.0 } else { 1.0 };
        self.center + self.rotation * (self.half * DVec3::new(sign(1), sign(2), sign(4)))
    }

    /// The twelve edges as lines.
    pub fn outline(&self, color: [f32; 4], width: f32) -> Vec<OverlayLine> {
        let mut lines = Vec::with_capacity(12);
        for from in 0..8 {
            for bit in [1, 2, 4] {
                if from & bit == 0 {
                    lines.push(OverlayLine {
                        from: self.corner(from).to_array(),
                        to: self.corner(from | bit).to_array(),
                        color,
                        width,
                        depth: OverlayDepth::OnTop,
                    });
                }
            }
        }
        lines
    }
}

/// A value a handle writes to a component property.
#[derive(Clone, Debug, PartialEq)]
pub enum HandleValue {
    Number(f32),
    Pair([f32; 2]),
    Triple([f32; 3]),
}

impl HandleValue {
    fn boxed(&self) -> Box<dyn std::any::Any> {
        match *self {
            Self::Number(value) => Box::new(value),
            Self::Pair(value) => Box::new(value),
            Self::Triple(value) => Box::new(value),
        }
    }
}

/// Properties of one component and their values.
pub type Writes = Vec<(&'static str, HandleValue)>;

/// The component a handle drags.
#[derive(Clone, Debug, PartialEq)]
pub struct HandleTarget {
    pub object_id: String,
    /// The component's index in its object's list.
    pub index: usize,
    pub class: &'static str,
}

/// A component being dragged: live writes, then one undo step.
#[derive(Clone, Debug)]
pub struct PropertyDrag {
    target: HandleTarget,
    /// The values the drag found.
    before: Writes,
    after: Writes,
}

impl PropertyDrag {
    /// A drag of `target`, whose properties hold `before` now. List every
    /// property the drag may write.
    pub fn new(target: HandleTarget, before: Writes) -> Self {
        Self {
            target,
            before,
            after: Vec::new(),
        }
    }

    pub fn target(&self) -> &HandleTarget {
        &self.target
    }

    /// Show `after` without an undo step.
    pub fn show(&mut self, state: &mut LevelEditorState, after: Writes) {
        write(state, &self.target, &after);
        self.after = after;
    }

    /// Keep what the drag showed, as one undo step named `label`.
    pub fn finish(self, state: &mut LevelEditorState, label: String) {
        if self.after.is_empty() || self.before == self.after {
            return;
        }
        write(state, &self.target, &self.before);
        execute_command(
            state,
            SceneCommand::Extension(Box::new(HandleEdit {
                label,
                target: self.target,
                writes: self.after,
            })),
        );
    }

    /// Put the old values back.
    pub fn cancel(self, state: &mut LevelEditorState) {
        if !self.after.is_empty() {
            write(state, &self.target, &self.before);
        }
    }
}

/// Write `writes` to the component, without an undo step.
fn write(state: &mut LevelEditorState, target: &HandleTarget, writes: &Writes) -> bool {
    let mut written = false;
    {
        let mut world = state.scene.world_mut();
        for (property, value) in writes {
            written |= components::update_live_component_property(
                &mut world,
                &target.object_id,
                target.class,
                target.index,
                property,
                value.boxed(),
            )
            .is_ok();
        }
    }
    if written {
        state.scene.bump_revision(true);
    }
    written
}

struct HandleEdit {
    label: String,
    target: HandleTarget,
    writes: Writes,
}

impl ExtensionCommand for HandleEdit {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn scope(&self, _world: &pulsar_scenedb::World) -> Vec<String> {
        vec![self.target.object_id.clone()]
    }

    fn apply(self: Box<Self>, state: &mut LevelEditorState) -> CommandResult {
        if write(state, &self.target, &self.writes) {
            CommandResult::ok(vec![self.target.object_id])
        } else {
            CommandResult::noop("The component could not be changed")
        }
    }

    fn describe(&self) -> String {
        format!("HandleEdit({:?})", self.target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(position: [f64; 3], pitch: f32, ortho: Option<f32>) -> View {
        View::new(
            CameraFrame {
                position,
                yaw: 0.0,
                pitch,
                fov: 90.0,
            },
            ViewportFrame {
                width: 200.0,
                height: 100.0,
            },
            ortho,
        )
        .unwrap()
    }

    #[test]
    fn a_point_projects_back_onto_its_ray() {
        for ortho in [None, Some(5.0)] {
            let view = view([1.0, 2.0, 3.0], -0.4, ortho);
            let (origin, direction) = view.ray(0.3, 0.8);
            let [x, y] = view.project(origin + direction * 7.0).unwrap();
            assert!(
                (x - 60.0).abs() < 0.01 && (y - 80.0).abs() < 0.01,
                "{ortho:?}: {x} {y}"
            );
        }
    }

    #[test]
    fn a_drag_tells_its_travel_in_metres() {
        for ortho in [None, Some(10.0)] {
            let view = view([0.0, 0.0, 10.0], 0.0, ortho);
            let at = |p: DVec3| {
                let [x, y] = view.project(p).unwrap();
                [x / 200.0, y / 100.0]
            };
            let [x, y] = at(DVec3::X);
            let drag = AxisDrag::begin(&view, DVec3::X, DVec3::X, x, y).unwrap();
            let [x, y] = at(DVec3::X * 3.5);
            assert!(
                (drag.travel(&view, x, y).unwrap() - 2.5).abs() < 1e-3,
                "{ortho:?}"
            );
        }
    }

    #[test]
    fn an_axis_seen_end_on_is_not_dragged() {
        let view = view([0.0, 0.0, 10.0], 0.0, Some(5.0));
        assert!(AxisDrag::begin(&view, DVec3::ZERO, DVec3::Z, 0.5, 0.5).is_none());
    }

    #[test]
    fn moving_a_face_leaves_the_opposite_one() {
        let shape = BoxShape {
            center: DVec3::ZERO,
            rotation: DQuat::from_rotation_y(std::f64::consts::FRAC_PI_2),
            half: DVec3::ONE,
        };
        let face = BoxShape::FACES[1];
        let other = BoxShape::FACES[0];
        let moved = shape.moved(face, 2.0, 0.1);
        assert!(
            moved
                .face_center(other)
                .abs_diff_eq(shape.face_center(other), 1e-9)
        );
        assert!((moved.half.x - 2.0).abs() < 1e-9);
        let thin = shape.moved(face, -100.0, 0.1);
        assert!((thin.half.x - 0.05).abs() < 1e-9);
        assert!(
            thin.face_center(other)
                .abs_diff_eq(shape.face_center(other), 1e-9)
        );
        assert_eq!(shape.outline([1.0; 4], 1.0).len(), 12);
    }

    #[test]
    fn the_dot_nearest_the_pointer_is_picked() {
        let view = view([0.0, 0.0, 10.0], 0.0, None);
        let shape = BoxShape {
            center: DVec3::ZERO,
            rotation: DQuat::IDENTITY,
            half: DVec3::ONE,
        };
        let dots = shape.dots([1.0; 4]);
        let [x, y] = view.project(shape.face_center(BoxShape::FACES[3])).unwrap();
        let picked = pick(&view, &dots, x / 200.0, y / 100.0).unwrap();
        assert_eq!(picked.id, BoxShape::FACES[3]);
        assert!(pick(&view, &dots, 0.0, 0.0).is_none());
    }
}

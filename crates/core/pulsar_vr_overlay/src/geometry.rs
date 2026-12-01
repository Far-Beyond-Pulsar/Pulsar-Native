//! An [`OverlayFrame`] as triangles: world points relative to the frame's
//! world origin, view-following ones in view space, for the vertex shader to
//! place with the camera of the frame it draws.

use crate::{Follows, OverlayFrame, OverlayLine, OverlayPanel, OverlayRing};
use glam::{DVec3, Vec3};

/// `position` is in view space ([`Vertex::flags`]).
pub const POSITION_IN_VIEW: u32 = 1;
/// `other` is in view space.
pub const OTHER_IN_VIEW: u32 = 2;

/// One corner. A line's vertex is the point `along` of the way from
/// `position` to `other`; the vertex shader moves it sideways by
/// `half_width`, across the line and toward the camera, so every view (each
/// eye) sees it face on. The line's two ends may be in different spaces, so
/// the shader joins them.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    /// Signed; zero for panels and rings, which keep their place.
    pub half_width: f32,
    pub other: [f32; 3],
    pub along: f32,
    pub uv: [f32; 2],
    pub color: [f32; 4],
    /// One to sample the panel's texture, two to blend by its alpha too, zero
    /// for plain colour.
    pub textured: f32,
    pub flags: u32,
}

/// A panel with no texture: dark grey, linear.
const BLANK: [f32; 4] = [0.02, 0.022, 0.028, 0.96];
const RING_SEGMENTS: u32 = 40;
/// The most dashes a line is cut into; a longer line gets longer dashes.
const MAX_DASHES: u32 = 256;
const DASH_GAP: f64 = 0.6;

/// The frame's triangles: six vertices per drawn panel first, in panel order,
/// then the lines and rings.
#[derive(Debug, Default)]
pub struct Geometry {
    pub vertices: Vec<Vertex>,
    /// The frame's panels that are drawn, in vertex order.
    pub panels: Vec<usize>,
}

impl Geometry {
    pub fn build(frame: &OverlayFrame, origin: DVec3) -> Self {
        let mut vertices = Vec::new();
        let mut panels = Vec::new();
        for (index, panel) in frame.panels.iter().enumerate() {
            if push_panel(&mut vertices, panel, origin).is_some() {
                panels.push(index);
            }
        }
        for line in &frame.lines {
            push_line(&mut vertices, line, origin);
        }
        for ring in &frame.rings {
            push_ring(&mut vertices, ring, origin);
        }
        Self { vertices, panels }
    }
}

/// `position` as the shader reads it, and whether that is in view space.
/// `None` for a hand's point nothing has placed.
fn near(position: DVec3, follows: Follows, origin: DVec3) -> Option<(Vec3, bool)> {
    match follows {
        Follows::World => Some(((position - origin).as_vec3(), false)),
        Follows::View => Some((position.as_vec3(), true)),
        Follows::Hand(_) | Follows::Head => None,
    }
}

fn still(position: Vec3, in_view: bool, color: [f32; 4]) -> Vertex {
    Vertex {
        position: position.to_array(),
        half_width: 0.0,
        other: [0.0; 3],
        along: 0.0,
        uv: [0.0; 2],
        color,
        textured: 0.0,
        flags: if in_view { POSITION_IN_VIEW } else { 0 },
    }
}

fn push_panel(vertices: &mut Vec<Vertex>, panel: &OverlayPanel, origin: DVec3) -> Option<()> {
    const UV: [[f32; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]];
    for corner in [0, 2, 1, 1, 2, 3] {
        let (position, in_view) = near(panel.corners[corner], panel.follows, origin)?;
        let (textured, color) = match panel.texture {
            Some(_) if panel.translucent => (2.0, [1.0; 4]),
            Some(_) => (1.0, [1.0; 4]),
            None => (0.0, BLANK),
        };
        vertices.push(Vertex {
            uv: UV[corner],
            textured,
            ..still(position, in_view, color)
        });
    }
    Some(())
}

fn push_line(vertices: &mut Vec<Vertex>, line: &OverlayLine, origin: DVec3) {
    let (Some((from, from_in_view)), Some((to, to_in_view))) = (
        near(line.from, line.follows[0], origin),
        near(line.to, line.follows[1], origin),
    ) else {
        return;
    };
    // How long it is, for its dashes. With its ends in different spaces that
    // is not known here; its length when composed is close enough, and only
    // spaces dashes.
    let length = if from_in_view == to_in_view {
        (line.to - line.from).length()
    } else {
        f64::from(line.length_hint)
    };
    if !(length.is_finite() && length > 1e-6) {
        return;
    }
    let (count, dash, step) = match line.dash.map(f64::from) {
        Some(dash) if dash > 0.0 => {
            let wanted = (length / (dash * (1.0 + DASH_GAP))).ceil();
            let count = (wanted as u32).clamp(1, MAX_DASHES);
            let step = (dash * (1.0 + DASH_GAP)).max(length / f64::from(count));
            (count, step / (1.0 + DASH_GAP), step)
        }
        _ => (1, length, length),
    };
    let flags = u32::from(from_in_view) * POSITION_IN_VIEW + u32::from(to_in_view) * OTHER_IN_VIEW;
    for index in 0..count {
        let start = f64::from(index) * step;
        if start >= length {
            break;
        }
        let ends = [start, (start + dash).min(length)].map(|at| {
            let along = (at / length) as f32;
            let width = line.width[0] + (line.width[1] - line.width[0]) * along;
            (along, width * 0.5)
        });
        for (end, side) in [
            (0, -1.0),
            (1, -1.0),
            (0, 1.0),
            (0, 1.0),
            (1, -1.0),
            (1, 1.0),
        ] {
            let (along, half_width) = ends[end];
            vertices.push(Vertex {
                position: from.to_array(),
                half_width: half_width * side,
                other: to.to_array(),
                along,
                uv: [0.0; 2],
                color: line.color,
                textured: 0.0,
                flags,
            });
        }
    }
}

fn push_ring(vertices: &mut Vec<Vertex>, ring: &OverlayRing, origin: DVec3) {
    let Some(normal) = ring.normal.as_vec3().try_normalize() else {
        return;
    };
    let Some((center, in_view)) = near(ring.center, ring.follows, origin) else {
        return;
    };
    let side = normal.any_orthonormal_vector();
    let up = normal.cross(side);
    let inner = (ring.radius - ring.thickness).max(0.0);
    let point = |segment: u32, radius: f32| {
        let angle = segment as f32 / RING_SEGMENTS as f32 * std::f32::consts::TAU;
        center + (side * angle.cos() + up * angle.sin()) * radius
    };
    for segment in 0..RING_SEGMENTS {
        let (a, b) = (segment, segment + 1);
        for position in [
            point(a, inner),
            point(a, ring.radius),
            point(b, inner),
            point(b, inner),
            point(a, ring.radius),
            point(b, ring.radius),
        ] {
            vertices.push(still(position, in_view, ring.color));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(dash: Option<f32>) -> OverlayFrame {
        OverlayFrame {
            lines: vec![OverlayLine {
                from: DVec3::new(1_000_000.0, 0.0, 0.0),
                to: DVec3::new(1_000_001.0, 0.0, 0.0),
                width: [0.002, 0.006],
                color: [1.0; 4],
                dash,
                length_hint: 1.0,
                follows: [Follows::World; 2],
            }],
            ..Default::default()
        }
    }

    /// Where a vertex of the 1 m test line lies along X.
    fn x(vertex: &Vertex) -> f32 {
        vertex.position[0] + (vertex.other[0] - vertex.position[0]) * vertex.along
    }

    #[test]
    fn a_solid_line_is_one_strip_that_widens_toward_its_end() {
        let built = Geometry::build(&line(None), DVec3::new(1_000_000.0, 0.0, 0.0));
        assert_eq!(built.vertices.len(), 6);
        // Exact far from the world's origin.
        assert_eq!(built.vertices[0].position, [0.0; 3]);
        assert_eq!(built.vertices[1].other, [1.0, 0.0, 0.0]);
        assert_eq!(built.vertices[1].along, 1.0);
        assert_eq!(built.vertices[0].half_width, -0.001);
        assert_eq!(built.vertices[5].half_width, 0.003);
    }

    #[test]
    fn a_dashed_line_leaves_gaps_and_stops_at_its_end() {
        let built = Geometry::build(&line(Some(0.1)), DVec3::new(1_000_000.0, 0.0, 0.0));
        // One dash every 0.16 m along 1 m.
        assert_eq!(built.vertices.len(), 7 * 6);
        let furthest = built
            .vertices
            .iter()
            .map(x)
            .fold(0.0, f32::max);
        assert!(furthest <= 1.0, "{furthest}");
        assert!((x(&built.vertices[1]) - 0.1).abs() < 1e-5);
        assert!((x(&built.vertices[6]) - 0.16).abs() < 1e-5);
        // A very fine dash is capped, not unbounded.
        let fine = Geometry::build(&line(Some(1e-7)), DVec3::ZERO);
        assert!(fine.vertices.len() <= MAX_DASHES as usize * 6);
    }

    #[test]
    fn degenerate_shapes_draw_nothing() {
        let mut frame = line(None);
        frame.lines[0].to = frame.lines[0].from;
        frame.rings.push(OverlayRing {
            center: DVec3::ZERO,
            normal: DVec3::ZERO,
            radius: 0.1,
            thickness: 0.01,
            color: [1.0; 4],
            follows: Follows::World,
        });
        assert!(Geometry::build(&frame, DVec3::ZERO).vertices.is_empty());
    }

    #[test]
    fn what_follows_the_view_is_left_in_view_space() {
        let mut frame = line(None);
        frame.lines[0].from = DVec3::new(0.2, -0.2, -0.6);
        frame.lines[0].follows = [Follows::View, Follows::World];
        let origin = DVec3::new(1_000_000.0, 0.0, 0.0);
        let built = Geometry::build(&frame, origin);
        assert_eq!(built.vertices[0].position, [0.2, -0.2, -0.6]);
        assert_eq!(built.vertices[0].other, [1.0, 0.0, 0.0]);
        assert_eq!(built.vertices[0].flags, POSITION_IN_VIEW);
        // An unplaced hand's things are not drawn.
        frame.lines[0].follows[0] = Follows::Hand(pulsar_vr::Hand::Left);
        assert!(Geometry::build(&frame, origin).vertices.is_empty());
    }
}

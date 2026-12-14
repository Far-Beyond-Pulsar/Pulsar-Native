//! What the VR editor draws in the scene: panels showing editor UI, pointer
//! lines and cursor rings. An editor publishes an [`OverlayFrame`] per
//! viewport under [`VR_OVERLAY`]; the overlay pass draws it over the final
//! image.
//!
//! Positions are `f64` metres in the space their [`Follows`] names: the
//! world, or relative to something that moves faster than frames are
//! published. Colours are linear, with straight alpha.

use glam::DVec3;
use pulsar_vr::{Hand, Hands, Pose};

/// What a point keeps its place against.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Follows {
    /// A place in the world.
    #[default]
    World,
    /// The camera drawing the frame: the point is in its view space (x right,
    /// y up, -z ahead). The pass places it with that frame's own camera, so
    /// it never trails the view, however old the published frame is.
    View,
    /// A tracked hand: the point is relative to its pose. A runtime with
    /// fresher poses than the publisher places these each headset frame
    /// ([`OverlayFrame::place_hands`]); the pass draws none left unplaced.
    Hand(Hand),
    /// The tracked head: the point is relative to it, so it holds its place
    /// in the view. Unlike [`Follows::View`] it is one place for both eyes,
    /// which keeps its depth; a headset session places it each headset frame
    /// ([`OverlayFrame::place_tracked`]), and the pass draws none left
    /// unplaced.
    Head,
}

/// The viewport payload the overlay pass draws.
pub const VR_OVERLAY: helio_core::PayloadContract<OverlayFrame> =
    helio_core::PayloadContract::new("vr_editor_overlay");

/// A quad showing a texture.
#[derive(Clone, Debug, PartialEq)]
pub struct OverlayPanel {
    /// Top left, top right, bottom left, bottom right.
    pub corners: [DVec3; 4],
    /// A view on the renderer's device that samples as linear colour;
    /// `None` for a blank panel, one with nothing to show yet.
    pub texture: Option<wgpu::TextureView>,
    pub follows: Follows,
    /// The texture's alpha (straight) shapes the panel, a round menu say.
    /// Off, the panel is opaque whatever its alpha holds, as copied UI panels
    /// need.
    pub translucent: bool,
}

/// A straight line facing the camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayLine {
    pub from: DVec3,
    pub to: DVec3,
    /// Width in metres at each end.
    pub width: [f32; 2],
    pub color: [f32; 4],
    /// The length of a dash in metres, followed by a gap of 0.6 of it;
    /// `None` for a solid line.
    pub dash: Option<f32>,
    /// The line's length in metres when composed, to space its dashes when its
    /// ends are in different spaces.
    pub length_hint: f32,
    /// What `from` and `to` each follow.
    pub follows: [Follows; 2],
}

/// A flat ring: a cursor on a surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayRing {
    pub center: DVec3,
    pub normal: DVec3,
    pub radius: f32,
    /// The band's width in metres; a band as wide as the radius is a disc.
    pub thickness: f32,
    pub color: [f32; 4],
    /// What `center` and `normal` follow.
    pub follows: Follows,
}

/// One frame of the overlay. Panels are drawn first, in order (farthest
/// first), then lines and rings over them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OverlayFrame {
    pub panels: Vec<OverlayPanel>,
    pub lines: Vec<OverlayLine>,
    pub rings: Vec<OverlayRing>,
}

impl OverlayFrame {
    pub fn is_empty(&self) -> bool {
        self.panels.is_empty() && self.lines.is_empty() && self.rings.is_empty()
    }

    /// Take every point from the world into the space it follows. `pose`
    /// gives where the view or a hand was when the frame was composed; a
    /// point following something with no pose stays in the world.
    pub fn localize(&mut self, pose: impl Fn(Follows) -> Option<Pose>) {
        let local =
            |follows: &mut Follows, points: &mut [&mut DVec3], directions: &mut [&mut DVec3]| {
                if *follows == Follows::World {
                    return;
                }
                let Some(pose) = pose(*follows) else {
                    *follows = Follows::World;
                    return;
                };
                let inverse = pose.rotation.inverse();
                for point in points {
                    **point = inverse * (**point - pose.position);
                }
                for direction in directions {
                    **direction = inverse * **direction;
                }
            };
        for panel in &mut self.panels {
            let [a, b, c, d] = &mut panel.corners;
            local(&mut panel.follows, &mut [a, b, c, d], &mut []);
        }
        for line in &mut self.lines {
            let [from, to] = &mut line.follows;
            local(from, &mut [&mut line.from], &mut []);
            local(to, &mut [&mut line.to], &mut []);
        }
        for ring in &mut self.rings {
            local(
                &mut ring.follows,
                &mut [&mut ring.center],
                &mut [&mut ring.normal],
            );
        }
    }

    /// This frame with everything following a hand or the head put where
    /// `hands` and `head` are now, in the world. What follows a hand that is
    /// not tracked is left out.
    pub fn place_tracked(&self, hands: &Hands, head: Pose) -> OverlayFrame {
        let tracked = |follows: Follows| match follows {
            Follows::Hand(hand) => hands.get(hand),
            Follows::Head => Some(head),
            Follows::World | Follows::View => None,
        };
        let place = |follows: Follows, point: DVec3| match follows {
            Follows::Hand(_) | Follows::Head => {
                tracked(follows).map(|pose| (Follows::World, pose.transform_point(point)))
            }
            other => Some((other, point)),
        };
        let panel = |panel: &OverlayPanel| {
            let mut placed = panel.clone();
            for corner in &mut placed.corners {
                (placed.follows, *corner) = place(panel.follows, *corner)?;
            }
            Some(placed)
        };
        let line = |line: &OverlayLine| {
            let (from_follows, from) = place(line.follows[0], line.from)?;
            let (to_follows, to) = place(line.follows[1], line.to)?;
            Some(OverlayLine {
                from,
                to,
                follows: [from_follows, to_follows],
                ..*line
            })
        };
        let ring = |ring: &OverlayRing| {
            let (follows, center) = place(ring.follows, ring.center)?;
            let normal = match ring.follows {
                Follows::Hand(_) | Follows::Head => tracked(ring.follows)?.rotation * ring.normal,
                _ => ring.normal,
            };
            Some(OverlayRing {
                center,
                normal,
                follows,
                ..*ring
            })
        };
        OverlayFrame {
            panels: self.panels.iter().filter_map(panel).collect(),
            lines: self.lines.iter().filter_map(line).collect(),
            rings: self.rings.iter().filter_map(ring).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::DQuat;

    fn frame() -> OverlayFrame {
        OverlayFrame {
            lines: vec![OverlayLine {
                from: DVec3::new(1.0, 2.0, 1.0),
                to: DVec3::new(5.0, 2.0, 0.0),
                width: [0.002; 2],
                color: [1.0; 4],
                dash: None,
                length_hint: 4.0,
                follows: [Follows::Hand(Hand::Right), Follows::World],
            }],
            ..Default::default()
        }
    }

    fn pose(position: DVec3) -> Pose {
        Pose::new(
            position,
            DQuat::from_rotation_y(std::f64::consts::FRAC_PI_2),
        )
    }

    #[test]
    fn a_hands_points_move_with_the_hand_and_the_worlds_stay() {
        let mut composed = frame();
        let hand = pose(DVec3::new(1.0, 1.0, 1.0));
        composed.localize(|_| Some(hand));
        assert_eq!(composed.lines[0].to, DVec3::new(5.0, 2.0, 0.0));
        let mut hands = Hands::default();
        hands.set(Hand::Right, Some(pose(DVec3::new(1.0, 1.0, 4.0))));
        let head = pose(DVec3::ZERO);
        let placed = composed.place_tracked(&hands, head);
        assert!(placed.lines[0]
            .from
            .abs_diff_eq(DVec3::new(1.0, 2.0, 4.0), 1e-9));
        assert_eq!(placed.lines[0].to, DVec3::new(5.0, 2.0, 0.0));
        assert_eq!(placed.lines[0].follows, [Follows::World; 2]);
        // An untracked hand's things are not drawn.
        assert!(composed.place_tracked(&Hands::default(), head).is_empty());
    }

    #[test]
    fn what_follows_the_head_goes_where_the_head_is_now() {
        let mut composed = frame();
        composed.lines[0].follows = [Follows::Head; 2];
        let before = pose(DVec3::new(1.0, 1.0, 1.0));
        composed.localize(|_| Some(before));
        let after = pose(DVec3::new(1.0, 1.0, 6.0));
        let placed = composed.place_tracked(&Hands::default(), after);
        assert!(placed.lines[0]
            .from
            .abs_diff_eq(DVec3::new(1.0, 2.0, 6.0), 1e-9));
        assert!(placed.lines[0]
            .to
            .abs_diff_eq(DVec3::new(5.0, 2.0, 5.0), 1e-9));
        assert_eq!(placed.lines[0].follows, [Follows::World; 2]);
    }

    #[test]
    fn what_has_nothing_to_follow_stays_in_the_world() {
        let mut composed = frame();
        composed.localize(|_| None);
        assert_eq!(composed.lines[0].from, DVec3::new(1.0, 2.0, 1.0));
        assert_eq!(composed.lines[0].follows, [Follows::World; 2]);
    }
}

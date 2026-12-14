//! What the overlay shows for the panels, the hands and the dominant hand's
//! pointer.
//!
//! Pointing at a panel draws a solid blue line to a small cursor on it;
//! pointing at an object draws a dashed amber line to a ring. The two differ
//! in more than colour.

use glam::DVec3;
use pulsar_vr::{Hand, Hands, PointerTarget, Pose};
use pulsar_vr_overlay::{Follows, OverlayFrame, OverlayLine, OverlayPanel, OverlayRing};

/// Linear colours.
const BLUE: [f32; 4] = [0.036, 0.571, 1.0, 1.0];
const AMBER: [f32; 4] = [1.0, 0.407, 0.027, 1.0];
const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
const HAND: [f32; 4] = [0.72, 0.74, 0.8, 0.9];

/// What is drawn besides the panels.
#[derive(Clone, Copy)]
pub(crate) struct Scene {
    /// Where the hands are seen.
    pub hands: Hands,
    pub dominant: Hand,
    /// What the dominant hand points at.
    pub target: PointerTarget,
    /// The eye the frame is composed for.
    pub head: Pose,
    /// What each hand, and what it holds, keeps its place against: the view
    /// on a monitor, where the hands rest before the camera; the hand itself
    /// in a headset.
    pub follows: [Follows; 2],
    /// What a panel held in the view keeps its place against: the view on a
    /// monitor, the tracked head in a headset.
    pub view: Follows,
}

impl Scene {
    pub fn follows(&self, hand: Hand) -> Follows {
        self.follows[hand.index()]
    }
}

/// A frame around a dock preview.
pub(crate) struct Outline {
    /// Top left, top right, bottom left, bottom right.
    pub corners: [DVec3; 4],
    /// Pointed at, rather than the shown panel's.
    pub hovered: bool,
    pub follows: Follows,
}

fn outline(frame: &mut OverlayFrame, outline: &Outline) {
    let [top_left, top_right, bottom_left, bottom_right] = outline.corners;
    let (color, width) = if outline.hovered {
        (WHITE, 0.0014)
    } else {
        (BLUE, 0.0024)
    };
    for (from, to) in [
        (top_left, top_right),
        (top_right, bottom_right),
        (bottom_right, bottom_left),
        (bottom_left, top_left),
    ] {
        frame.lines.push(OverlayLine {
            from,
            to,
            width: [width, width],
            color,
            dash: None,
            length_hint: 0.0,
            follows: [outline.follows; 2],
        });
    }
}

/// A hand, until there is a controller model to draw.
fn hand_marker(frame: &mut OverlayFrame, position: DVec3, eye: DVec3, follows: Follows) {
    for (radius, thickness) in [(0.016, 0.003), (0.004, 0.004)] {
        frame.rings.push(OverlayRing {
            center: position,
            normal: eye - position,
            radius,
            thickness,
            color: HAND,
            follows,
        });
    }
}

/// A panel the dominant hand points at: the way its front faces, and what it
/// follows.
#[derive(Clone, Copy)]
pub(crate) struct Pointed {
    pub normal: DVec3,
    pub follows: Follows,
}

/// The open quick menu as drawn: its picture, and where the dominant hand's
/// ray crosses it.
pub(crate) struct Menu {
    pub panel: OverlayPanel,
    pub cursor: Option<DVec3>,
}

/// Draw `menu` over everything composed so far, with the hand's line to where
/// it points on it. Its points stay in the world, where the menu is.
pub(crate) fn add_menu(frame: &mut OverlayFrame, menu: Menu, hand: Option<DVec3>) {
    let normal = {
        let [top_left, top_right, bottom_left, _] = menu.panel.corners;
        (top_right - top_left)
            .cross(top_left - bottom_left)
            .normalize_or(DVec3::Z)
    };
    frame.panels.push(menu.panel);
    let Some((cursor, from)) = menu.cursor.zip(hand) else {
        return;
    };
    frame.lines.push(OverlayLine {
        from,
        to: cursor,
        width: [0.0022, 0.0022],
        color: BLUE,
        dash: None,
        length_hint: (cursor - from).length() as f32,
        follows: [Follows::World; 2],
    });
    for (radius, thickness, color) in [(0.0065, 0.002, BLUE), (0.0028, 0.0028, WHITE)] {
        frame.rings.push(OverlayRing {
            center: cursor,
            normal,
            radius,
            thickness,
            color,
            follows: Follows::World,
        });
    }
}

/// The frame for `panels` (farthest first), composed in the world and then
/// handed over relative to what each thing follows.
pub(crate) fn frame(
    panels: Vec<OverlayPanel>,
    outlines: &[Outline],
    scene: &Scene,
    pointed: Option<Pointed>,
) -> OverlayFrame {
    let mut frame = compose(panels, outlines, scene, pointed);
    frame.localize(|follows| match follows {
        Follows::World => None,
        Follows::View | Follows::Head => Some(scene.head),
        Follows::Hand(hand) => scene.hands.get(hand),
    });
    frame
}

fn compose(
    panels: Vec<OverlayPanel>,
    outlines: &[Outline],
    scene: &Scene,
    pointed: Option<Pointed>,
) -> OverlayFrame {
    let eye = scene.head.position;
    let mut frame = OverlayFrame {
        panels,
        ..Default::default()
    };
    for mark in outlines {
        outline(&mut frame, mark);
    }
    for hand in Hand::BOTH {
        if let Some(pose) = scene.hands.get(hand) {
            hand_marker(&mut frame, pose.position, eye, scene.follows(hand));
        }
    }
    let Some(from) = scene.hands.get(scene.dominant).map(|pose| pose.position) else {
        return frame;
    };
    let hand_follows = scene.follows(scene.dominant);
    match scene.target {
        PointerTarget::Hand => {}
        PointerTarget::Panel { point, .. } => {
            let normal = pointed.map_or(eye - point, |pointed| pointed.normal);
            let follows = pointed.map_or(Follows::World, |pointed| pointed.follows);
            frame.lines.push(OverlayLine {
                from,
                to: point,
                width: [0.0022, 0.0022],
                color: BLUE,
                dash: None,
                length_hint: (point - from).length() as f32,
                follows: [hand_follows, follows],
            });
            for (radius, thickness, color) in [(0.0075, 0.0022, BLUE), (0.003, 0.003, WHITE)] {
                frame.rings.push(OverlayRing {
                    center: point,
                    normal,
                    radius,
                    thickness,
                    color,
                    follows,
                });
            }
        }
        PointerTarget::Object { point } => {
            // The ring keeps its size on screen, near or far.
            let distance = (point - eye).length() as f32;
            frame.lines.push(OverlayLine {
                from,
                to: point,
                width: [0.0026, (distance * 0.0022).max(0.0026)],
                color: AMBER,
                dash: Some(0.05),
                length_hint: (point - from).length() as f32,
                follows: [hand_follows, Follows::World],
            });
            for (radius, thickness, color) in [(0.014, 0.003, AMBER), (0.004, 0.004, WHITE)] {
                frame.rings.push(OverlayRing {
                    center: point,
                    normal: eye - point,
                    radius: radius * distance,
                    thickness: thickness * distance,
                    color,
                    follows: Follows::World,
                });
            }
        }
    }
    frame
}

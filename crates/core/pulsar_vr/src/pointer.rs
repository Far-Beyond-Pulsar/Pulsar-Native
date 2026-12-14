//! What one hand points at, decided only by where it points.
//!
//! No button chooses between pointing at a panel and pointing at the scene:
//! whatever the hand's ray meets first is the target. A panel gets the panel
//! pointer, an object in the level gets the selection line, and with neither
//! the controller is just a hand. A hand that holds or touches something is
//! a hand whatever it aims at.

use glam::{DVec2, DVec3};

use crate::panel::ray_plane;
use crate::{Hand, Hands, PanelId, Panels};

/// How far past its edge, in metres, a panel keeps a pointer that is
/// already on it, so aiming at the edge does not flicker.
const EDGE_MARGIN: f64 = 0.025;
/// Panels farther than this, in metres, are not pointed at.
pub const PANEL_REACH: f64 = 6.0;

/// What the pointer is on.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum PointerTarget {
    /// Nothing to point at: the controller is just a hand.
    #[default]
    Hand,
    Panel {
        panel: PanelId,
        point: DVec3,
        uv: DVec2,
    },
    /// Something selectable in the level, at this point.
    Object { point: DVec3 },
}

/// What a hand does this frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct Aim {
    /// The trigger is held.
    pub trigger: bool,
    /// The hand holds an object, a panel or the world, or touches an object.
    pub busy: bool,
    /// How far along the hand's ray the first selectable thing in the level
    /// is, in metres.
    pub object: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PanelEventKind {
    Move,
    Down,
    Up,
    /// The pointer left the panel.
    Leave,
}

/// A pointer event for a panel's contents.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelEvent {
    pub panel: PanelId,
    pub kind: PanelEventKind,
    /// As [`crate::PanelHit::uv`]. A drag may go outside the panel.
    pub uv: DVec2,
}

/// One frame's result for one hand.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PointerFrame {
    pub target: PointerTarget,
    pub events: Vec<PanelEvent>,
    /// The trigger was pulled on an object: select it.
    pub select_object: bool,
}

/// One hand's pointer.
#[derive(Debug)]
pub struct Pointer {
    hand: Hand,
    /// The panel the pointer is on, and where it last was on it.
    on: Option<(PanelId, DVec2)>,
    /// The trigger went down on that panel: the panel keeps the pointer until
    /// it comes up, so a drag survives leaving the panel.
    pressing: bool,
    trigger_was_down: bool,
}

impl Pointer {
    pub fn new(hand: Hand) -> Self {
        Self {
            hand,
            on: None,
            pressing: false,
            trigger_was_down: false,
        }
    }

    /// The nearest panel this hand may point at, no farther than `limit`.
    fn panel_under(
        &self,
        panels: &Panels,
        hands: &Hands,
        limit: f64,
    ) -> Option<(PanelId, crate::PanelHit)> {
        let ray = hands.get(self.hand)?.ray();
        panels
            .iter()
            .filter(|panel| !panel.is_on(self.hand))
            .filter_map(|panel| {
                let hit = ray_plane(ray, panel.pose(hands)?, panel.size)?;
                // The panel already pointed at holds on a little past its edge.
                let margin = match self.on {
                    Some((on, _)) if on == panel.id => EDGE_MARGIN,
                    _ => 0.0,
                };
                let inside = hit.is_within(panel.size, 0.0);
                ((inside || hit.is_within(panel.size, margin)) && hit.distance <= limit)
                    .then_some((panel.id, hit, inside))
            })
            // Really being on a panel beats another's margin, so small
            // neighbours (a dock's previews) can be told apart.
            .min_by(|a, b| {
                b.2.cmp(&a.2)
                    .then_with(|| a.1.distance.total_cmp(&b.1.distance))
            })
            .map(|(id, hit, _)| (id, hit))
    }

    pub fn update(&mut self, panels: &Panels, hands: &Hands, aim: Aim) -> PointerFrame {
        let pressed = aim.trigger && !self.trigger_was_down;
        let released = !aim.trigger && self.trigger_was_down;
        self.trigger_was_down = aim.trigger;
        let mut frame = PointerFrame::default();

        if self.pressing {
            self.drag(panels, hands, released, &mut frame);
            return frame;
        }

        let found = if aim.busy {
            None
        } else {
            // A nearer object hides a panel behind it.
            let limit = aim.object.unwrap_or(PANEL_REACH).min(PANEL_REACH);
            self.panel_under(panels, hands, limit)
        };

        match found {
            Some((id, hit)) => {
                if let Some((left, uv)) = self.on.filter(|(on, _)| *on != id) {
                    frame.events.push(event(left, PanelEventKind::Leave, uv));
                }
                self.on = Some((id, hit.uv));
                // Within the edge margin the event stays on the panel.
                let uv = hit.uv.clamp(DVec2::ZERO, DVec2::ONE);
                frame.events.push(event(id, PanelEventKind::Move, uv));
                if pressed {
                    self.pressing = true;
                    frame.events.push(event(id, PanelEventKind::Down, uv));
                }
                frame.target = PointerTarget::Panel {
                    panel: id,
                    point: hit.point,
                    uv,
                };
            }
            None => {
                if let Some((left, uv)) = self.on.take() {
                    frame.events.push(event(left, PanelEventKind::Leave, uv));
                }
                let ray = hands.get(self.hand).map(|pose| pose.ray());
                if let (false, Some(ray), Some(distance)) = (aim.busy, ray, aim.object) {
                    frame.target = PointerTarget::Object {
                        point: ray.at(distance),
                    };
                    frame.select_object = pressed;
                }
            }
        }
        frame
    }

    /// The trigger is held on a panel: follow the ray across its plane until
    /// the trigger comes up.
    fn drag(&mut self, panels: &Panels, hands: &Hands, released: bool, frame: &mut PointerFrame) {
        let Some((id, last)) = self.on else {
            self.pressing = false;
            return;
        };
        let hit = panels.get(id).and_then(|panel| {
            ray_plane(hands.get(self.hand)?.ray(), panel.pose(hands)?, panel.size)
        });
        let uv = hit.map_or(last, |hit| hit.uv);
        self.on = Some((id, uv));
        frame.events.push(event(id, PanelEventKind::Move, uv));
        if let Some(hit) = hit {
            frame.target = PointerTarget::Panel {
                panel: id,
                point: hit.point,
                uv,
            };
        }
        // Losing the panel or the hand ends the press where it last was.
        if released || hit.is_none() {
            frame.events.push(event(id, PanelEventKind::Up, uv));
            self.pressing = false;
        }
    }

    /// Forget the panel, releasing a press, as when the editor leaves VR.
    pub fn reset(&mut self) -> PointerFrame {
        let mut frame = PointerFrame::default();
        if let Some((id, uv)) = self.on.take() {
            if std::mem::take(&mut self.pressing) {
                frame.events.push(event(id, PanelEventKind::Up, uv));
            }
            frame.events.push(event(id, PanelEventKind::Leave, uv));
        }
        self.trigger_was_down = false;
        frame
    }
}

fn event(panel: PanelId, kind: PanelEventKind, uv: DVec2) -> PanelEvent {
    PanelEvent { panel, kind, uv }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Anchor, Panel, Pose};
    use glam::DQuat;

    use PanelEventKind::{Down, Leave, Move, Up};

    fn panel(id: u32, x: f64, z: f64) -> Panel {
        Panel {
            id: PanelId(id),
            anchor: Anchor::World(Pose::new(DVec3::new(x, 0.0, z), DQuat::IDENTITY)),
            size: DVec2::new(0.4, 0.3),
        }
    }

    fn scene() -> Panels {
        let mut panels = Panels::default();
        panels.insert(panel(1, 0.0, -1.0));
        panels
    }

    /// The right hand at the origin, aiming at `target`.
    fn aiming(target: DVec3) -> Hands {
        let mut hands = Hands::default();
        hands.set(
            Hand::Right,
            Some(Pose::looking_at(DVec3::ZERO, target, DVec3::Y)),
        );
        hands
    }

    fn kinds(frame: &PointerFrame) -> Vec<PanelEventKind> {
        frame.events.iter().map(|event| event.kind).collect()
    }

    const AT_PANEL: DVec3 = DVec3::new(0.0, 0.0, -1.0);
    const AWAY: DVec3 = DVec3::new(2.0, 0.0, -1.0);

    #[test]
    fn where_it_points_alone_chooses_the_line() {
        let panels = scene();
        let mut pointer = Pointer::new(Hand::Right);
        let object = Aim {
            object: Some(3.0),
            ..Default::default()
        };
        let frame = pointer.update(&panels, &aiming(AT_PANEL), object);
        assert!(matches!(frame.target, PointerTarget::Panel { .. }));
        let frame = pointer.update(&panels, &aiming(AWAY), object);
        assert!(matches!(frame.target, PointerTarget::Object { .. }));
        assert_eq!(kinds(&frame), [Leave]);
        let frame = pointer.update(&panels, &aiming(AWAY), Aim::default());
        assert_eq!(frame.target, PointerTarget::Hand);
    }

    #[test]
    fn whatever_is_nearer_wins() {
        let panels = scene();
        let mut pointer = Pointer::new(Hand::Right);
        let nearer = Aim {
            object: Some(0.5),
            ..Default::default()
        };
        let frame = pointer.update(&panels, &aiming(AT_PANEL), nearer);
        assert!(matches!(frame.target, PointerTarget::Object { .. }));
    }

    #[test]
    fn a_busy_hand_has_no_line() {
        let mut pointer = Pointer::new(Hand::Right);
        let busy = Aim {
            busy: true,
            trigger: true,
            object: Some(3.0),
        };
        let frame = pointer.update(&scene(), &aiming(AT_PANEL), busy);
        assert_eq!(frame, PointerFrame::default());
    }

    #[test]
    fn the_trigger_clicks_a_panel_or_selects_an_object() {
        let panels = scene();
        let mut pointer = Pointer::new(Hand::Right);
        let down = Aim {
            trigger: true,
            object: Some(3.0),
            ..Default::default()
        };
        let frame = pointer.update(&panels, &aiming(AT_PANEL), down);
        assert_eq!(kinds(&frame), [Move, Down]);
        assert!(!frame.select_object);
        let frame = pointer.update(&panels, &aiming(AT_PANEL), Aim::default());
        assert_eq!(kinds(&frame), [Move, Up]);

        let frame = pointer.update(&panels, &aiming(AWAY), down);
        assert!(frame.select_object);
        assert_eq!(kinds(&frame), [Leave]);
        // Held, it selects once.
        assert!(!pointer.update(&panels, &aiming(AWAY), down).select_object);
    }

    #[test]
    fn a_drag_keeps_its_panel_past_the_edge_and_over_objects() {
        let panels = scene();
        let mut pointer = Pointer::new(Hand::Right);
        let down = Aim {
            trigger: true,
            object: Some(0.2),
            ..Default::default()
        };
        pointer.update(
            &panels,
            &aiming(AT_PANEL),
            Aim {
                object: None,
                ..down
            },
        );
        let frame = pointer.update(&panels, &aiming(AWAY), down);
        assert_eq!(kinds(&frame), [Move]);
        assert!(frame.events[0].uv.x > 1.0 && !frame.select_object);
        let frame = pointer.update(&panels, &aiming(AWAY), Aim::default());
        assert_eq!(kinds(&frame), [Move, Up]);
    }

    #[test]
    fn a_trigger_already_held_does_not_click_a_panel_it_sweeps_onto() {
        let panels = scene();
        let mut pointer = Pointer::new(Hand::Right);
        let down = Aim {
            trigger: true,
            ..Default::default()
        };
        pointer.update(&panels, &aiming(AWAY), down);
        assert_eq!(
            kinds(&pointer.update(&panels, &aiming(AT_PANEL), down)),
            [Move]
        );
    }

    #[test]
    fn the_edge_holds_a_little_so_it_does_not_flicker() {
        let panels = scene();
        let mut pointer = Pointer::new(Hand::Right);
        let just_past = DVec3::new(0.215, 0.0, -1.0);
        // Arriving from outside, just past the edge is not on the panel.
        let frame = pointer.update(&panels, &aiming(just_past), Aim::default());
        assert_eq!(frame.target, PointerTarget::Hand);
        pointer.update(&panels, &aiming(AT_PANEL), Aim::default());
        let frame = pointer.update(&panels, &aiming(just_past), Aim::default());
        assert!(matches!(frame.target, PointerTarget::Panel { uv, .. } if uv.x == 1.0));
    }

    #[test]
    fn a_neighbour_wins_over_the_held_panels_margin() {
        let mut panels = Panels::default();
        panels.insert(panel(1, 0.0, -1.0));
        // Its neighbour begins 1 cm to the right, inside the first's margin.
        panels.insert(panel(2, 0.41, -1.0));
        let mut pointer = Pointer::new(Hand::Right);
        pointer.update(&panels, &aiming(AT_PANEL), Aim::default());
        let just_onto_two = DVec3::new(0.215, 0.0, -1.0);
        let frame = pointer.update(&panels, &aiming(just_onto_two), Aim::default());
        assert!(
            matches!(frame.target, PointerTarget::Panel { panel, .. } if panel == PanelId(2)),
            "{:?}",
            frame.target
        );
    }

    #[test]
    fn either_hand_can_be_the_one_that_points() {
        let panels = scene();
        let mut hands = Hands::default();
        hands.set(
            Hand::Left,
            Some(Pose::looking_at(DVec3::ZERO, AT_PANEL, DVec3::Y)),
        );
        let hand = crate::Handedness::Left.dominant();
        let frame = Pointer::new(hand).update(&panels, &hands, Aim::default());
        assert!(matches!(frame.target, PointerTarget::Panel { .. }));
        assert_eq!(crate::Handedness::Left.off_hand(), Hand::Right);
    }

    #[test]
    fn a_hand_cannot_point_at_the_panel_it_holds() {
        let mut panels = scene();
        let hands = aiming(AT_PANEL);
        assert!(panels.grab(PanelId(1), Hand::Right, &hands));
        let frame = Pointer::new(Hand::Right).update(&panels, &hands, Aim::default());
        assert_eq!(frame.target, PointerTarget::Hand);
    }

    #[test]
    fn removing_the_panel_or_resetting_releases_a_press() {
        let mut panels = scene();
        let mut pointer = Pointer::new(Hand::Right);
        let down = Aim {
            trigger: true,
            ..Default::default()
        };
        pointer.update(&panels, &aiming(AT_PANEL), down);
        panels.remove(PanelId(1));
        let frame = pointer.update(&panels, &aiming(AT_PANEL), down);
        assert_eq!(kinds(&frame), [Move, Up]);

        let panels = scene();
        let mut pointer = Pointer::new(Hand::Right);
        pointer.update(&panels, &aiming(AT_PANEL), down);
        assert_eq!(kinds(&pointer.reset()), [Up, Leave]);
    }
}

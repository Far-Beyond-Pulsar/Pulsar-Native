//! Panels in space: where they are, what holds them, and where a ray meets
//! them.

use glam::{DVec2, DVec3};

use crate::{Hand, Hands, Pose, Ray};

/// Names a panel for as long as it exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PanelId(pub u32);

impl PanelId {
    const PREVIEW: u32 = 1 << 31;

    /// The id of this panel's small preview in a dock: a thing of its own to
    /// point at.
    pub fn preview(self) -> PanelId {
        PanelId(self.0 | Self::PREVIEW)
    }

    pub fn is_preview(self) -> bool {
        self.0 & Self::PREVIEW != 0
    }

    /// The panel itself: what a preview is of, or this panel.
    pub fn panel(self) -> PanelId {
        PanelId(self.0 & !Self::PREVIEW)
    }
}

/// What a panel moves with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Anchor {
    /// Left where it is in the level.
    World(Pose),
    /// Carried by a hand, at this pose relative to it.
    Hand { hand: Hand, offset: Pose },
}

/// A flat panel. Its pose is at its centre and its face looks along +Z.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Panel {
    pub id: PanelId,
    pub anchor: Anchor,
    /// Width and height in metres.
    pub size: DVec2,
}

/// Where a ray meets a panel's plane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelHit {
    pub distance: f64,
    pub point: DVec3,
    /// Across and down from the top-left corner, in the panel's width and
    /// height: inside 0..=1 on the panel, outside it beside the panel.
    pub uv: DVec2,
}

impl PanelHit {
    /// Whether the hit is on the panel, or within `margin` metres of it.
    pub fn is_within(&self, size: DVec2, margin: f64) -> bool {
        let allowed = DVec2::splat(margin) / size;
        self.uv.x >= -allowed.x
            && self.uv.y >= -allowed.y
            && self.uv.x <= 1.0 + allowed.x
            && self.uv.y <= 1.0 + allowed.y
    }
}

/// Where `ray` meets the front of a `size` panel posed at `pose`, on its
/// plane. `None` from behind, edge on, or when the plane is behind the ray.
pub fn ray_plane(ray: Ray, pose: Pose, size: DVec2) -> Option<PanelHit> {
    let normal = pose.rotation * DVec3::Z;
    let facing = ray.direction.dot(normal);
    if facing >= -1e-6 {
        return None;
    }
    let distance = (pose.position - ray.origin).dot(normal) / facing;
    if !(distance.is_finite() && distance > 0.0) {
        return None;
    }
    let point = ray.at(distance);
    let offset = point - pose.position;
    let uv = DVec2::new(
        offset.dot(pose.right()) / size.x + 0.5,
        0.5 - offset.dot(pose.up()) / size.y,
    );
    Some(PanelHit {
        distance,
        point,
        uv,
    })
}

impl Panel {
    /// Its pose now; `None` while the hand carrying it is not tracked.
    pub fn pose(&self, hands: &Hands) -> Option<Pose> {
        match self.anchor {
            Anchor::World(pose) => Some(pose),
            Anchor::Hand { hand, offset } => Some(hands.get(hand)?.then(offset)),
        }
    }

    /// Its corners in the world: top left, top right, bottom left, bottom
    /// right.
    pub fn corners(&self, hands: &Hands) -> Option<[DVec3; 4]> {
        let pose = self.pose(hands)?;
        let half = self.size * 0.5;
        Some(
            [(-1.0, 1.0), (1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)]
                .map(|(x, y)| pose.transform_point(DVec3::new(half.x * x, half.y * y, 0.0))),
        )
    }

    /// Whether `hand` carries it: a hand cannot point at what it holds.
    pub fn is_on(&self, hand: Hand) -> bool {
        matches!(self.anchor, Anchor::Hand { hand: held, .. } if held == hand)
    }
}

/// A panel released this near the other hand, in metres, attaches to it.
pub const ATTACH_REACH: f64 = 0.22;

/// A panel a hand is moving.
#[derive(Clone, Copy, Debug)]
struct Grab {
    panel: PanelId,
    hand: Hand,
}

/// The editor's panels.
#[derive(Debug, Default)]
pub struct Panels {
    panels: Vec<Panel>,
    grabs: Vec<Grab>,
}

impl Panels {
    pub fn iter(&self) -> impl Iterator<Item = &Panel> {
        self.panels.iter()
    }

    pub fn get(&self, id: PanelId) -> Option<&Panel> {
        self.panels.iter().find(|panel| panel.id == id)
    }

    fn get_mut(&mut self, id: PanelId) -> Option<&mut Panel> {
        self.panels.iter_mut().find(|panel| panel.id == id)
    }

    /// Add `panel`, replacing one of the same id.
    pub fn insert(&mut self, panel: Panel) {
        match self.get_mut(panel.id) {
            Some(existing) => *existing = panel,
            None => self.panels.push(panel),
        }
    }

    pub fn remove(&mut self, id: PanelId) {
        self.panels.retain(|panel| panel.id != id);
        self.grabs.retain(|grab| grab.panel != id);
    }

    pub fn clear(&mut self) {
        self.panels.clear();
        self.grabs.clear();
    }

    pub fn is_grabbing(&self, hand: Hand) -> bool {
        self.grabs.iter().any(|grab| grab.hand == hand)
    }

    /// Take `id` into `hand`: it keeps its place relative to the hand until
    /// released. A hand already moving a panel takes no second one.
    pub fn grab(&mut self, id: PanelId, hand: Hand, hands: &Hands) -> bool {
        if self.is_grabbing(hand) {
            return false;
        }
        let Some(held) = hands.get(hand) else {
            return false;
        };
        let Some(panel) = self.get_mut(id) else {
            return false;
        };
        let Some(pose) = panel.pose(hands) else {
            return false;
        };
        panel.anchor = Anchor::Hand {
            hand,
            offset: held.relative(pose),
        };
        // Taken from the other hand, if that was moving it.
        self.grabs.retain(|grab| grab.panel != id);
        self.grabs.push(Grab { panel: id, hand });
        true
    }

    /// Let go of what `hand` is moving: near the other hand it attaches to
    /// that one, anywhere else it stays in the level.
    pub fn release(&mut self, hand: Hand, hands: &Hands) {
        let Some(at) = self.grabs.iter().position(|grab| grab.hand == hand) else {
            return;
        };
        let grab = self.grabs.remove(at);
        let other = match hand {
            Hand::Left => Hand::Right,
            Hand::Right => Hand::Left,
        };
        let releasing = hands.get(hand);
        let Some(panel) = self.get_mut(grab.panel) else {
            return;
        };
        let Some(pose) = panel.pose(hands) else {
            return;
        };
        let near = releasing
            .zip(hands.get(other))
            .filter(|(a, b)| a.position.distance(b.position) <= ATTACH_REACH);
        panel.anchor = match near {
            Some((_, target)) => Anchor::Hand {
                hand: other,
                offset: target.relative(pose),
            },
            None => Anchor::World(pose),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::DQuat;

    const SIZE: DVec2 = DVec2::new(0.4, 0.2);

    fn facing_viewer(z: f64) -> Pose {
        Pose::new(DVec3::new(0.0, 0.0, z), DQuat::IDENTITY)
    }

    fn toward(target: DVec3) -> Ray {
        Ray {
            origin: DVec3::ZERO,
            direction: target.normalize(),
        }
    }

    #[test]
    fn uv_runs_from_the_top_left() {
        let hit = ray_plane(
            toward(DVec3::new(-0.2, 0.1, -1.0)),
            facing_viewer(-1.0),
            SIZE,
        )
        .expect("hit");
        assert!(hit.uv.abs_diff_eq(DVec2::ZERO, 1e-9), "{:?}", hit.uv);
        let hit = ray_plane(
            toward(DVec3::new(0.1, -0.05, -1.0)),
            facing_viewer(-1.0),
            SIZE,
        )
        .expect("hit");
        assert!(hit.uv.abs_diff_eq(DVec2::new(0.75, 0.75), 1e-9));
        assert!(hit.is_within(SIZE, 0.0));
    }

    #[test]
    fn the_back_and_beside_are_not_hits_but_a_margin_reaches_beside() {
        let turned = Pose::new(
            DVec3::new(0.0, 0.0, -1.0),
            DQuat::from_rotation_y(std::f64::consts::PI),
        );
        assert!(ray_plane(toward(DVec3::NEG_Z), turned, SIZE).is_none());
        assert!(ray_plane(toward(DVec3::Z), facing_viewer(-1.0), SIZE).is_none());
        let beside = ray_plane(
            toward(DVec3::new(0.23, 0.0, -1.0)),
            facing_viewer(-1.0),
            SIZE,
        )
        .expect("on the plane");
        assert!(!beside.is_within(SIZE, 0.0));
        assert!(beside.is_within(SIZE, 0.04));
    }

    fn hands(left: DVec3, right: DVec3) -> Hands {
        let mut hands = Hands::default();
        hands.set(Hand::Left, Some(Pose::new(left, DQuat::IDENTITY)));
        hands.set(Hand::Right, Some(Pose::new(right, DQuat::IDENTITY)));
        hands
    }

    fn one_floating() -> Panels {
        let mut panels = Panels::default();
        panels.insert(Panel {
            id: PanelId(1),
            anchor: Anchor::World(facing_viewer(-1.0)),
            size: SIZE,
        });
        panels
    }

    #[test]
    fn a_grabbed_panel_follows_the_hand_and_stays_where_dropped() {
        let mut panels = one_floating();
        let start = hands(DVec3::new(-1.0, 0.0, 0.0), DVec3::new(0.3, 0.0, -0.5));
        assert!(panels.grab(PanelId(1), Hand::Right, &start));
        // It does not jump to the hand.
        let panel = *panels.get(PanelId(1)).expect("panel");
        assert!(panel
            .pose(&start)
            .expect("pose")
            .position
            .abs_diff_eq(DVec3::new(0.0, 0.0, -1.0), 1e-9));
        let moved = hands(DVec3::new(-1.0, 0.0, 0.0), DVec3::new(0.3, 0.4, -0.5));
        panels.release(Hand::Right, &moved);
        let panel = panels.get(PanelId(1)).expect("panel");
        let Anchor::World(pose) = panel.anchor else {
            panic!("left in the world: {:?}", panel.anchor);
        };
        assert!(pose.position.abs_diff_eq(DVec3::new(0.0, 0.4, -1.0), 1e-9));
    }

    #[test]
    fn released_by_the_other_hand_it_attaches_to_that_hand() {
        let mut panels = one_floating();
        let start = hands(DVec3::new(-0.3, 0.0, -0.4), DVec3::new(0.3, 0.0, -0.4));
        panels.grab(PanelId(1), Hand::Right, &start);
        let together = hands(DVec3::new(-0.3, 0.0, -0.4), DVec3::new(-0.2, 0.0, -0.4));
        panels.release(Hand::Right, &together);
        let panel = *panels.get(PanelId(1)).expect("panel");
        assert!(panel.is_on(Hand::Left));
        // It now moves with the left hand.
        let carried = hands(DVec3::new(-0.3, 1.0, -0.4), DVec3::new(0.3, 0.0, -0.4));
        let y = panel.pose(&carried).expect("pose").position.y;
        assert!((y - 1.0).abs() < 1e-9, "{y}");
    }

    #[test]
    fn a_hand_moves_one_panel_and_an_untracked_hand_hides_its_panel() {
        let mut panels = one_floating();
        panels.insert(Panel {
            id: PanelId(2),
            anchor: Anchor::World(facing_viewer(-2.0)),
            size: SIZE,
        });
        let both = hands(DVec3::ZERO, DVec3::X);
        assert!(panels.grab(PanelId(1), Hand::Left, &both));
        assert!(!panels.grab(PanelId(2), Hand::Left, &both));
        let mut lost = both;
        lost.set(Hand::Left, None);
        assert!(panels.get(PanelId(1)).expect("panel").pose(&lost).is_none());
        assert!(panels
            .get(PanelId(1))
            .expect("panel")
            .corners(&lost)
            .is_none());
    }
}

//! The off hand's dock: the panels it carries.
//!
//! A row of small previews, one per panel, sits directly above the hand.
//! Above the row, the main display shows one of them at working size. The
//! off hand steps through them with its shortcut, and the dominant hand can
//! pick one by pointing at its preview.

use glam::{DQuat, DVec2, DVec3};

use crate::{Hand, PanelId, Pose};

/// The box a preview is fitted into, metres.
pub const PREVIEW_BOX: DVec2 = DVec2::new(0.068, 0.056);
const PREVIEW_GAP: f64 = 0.008;
/// From the hand to the bottom of the preview row, metres.
const ROW_HEIGHT: f64 = 0.045;
/// Between the preview row and the main display, metres.
const DISPLAY_GAP: f64 = 0.014;
/// How far the dock turns toward the middle of the body, radians.
const TURN: f64 = 0.22;

/// Which panels a dock holds, and which one its main display shows.
#[derive(Debug, Default)]
pub struct Dock {
    items: Vec<PanelId>,
    active: Option<PanelId>,
}

impl Dock {
    /// Hold `items`, in this order. The shown panel stays shown while it is
    /// among them; if it is gone, the one that took its place is shown.
    pub fn set_items(&mut self, items: &[PanelId]) {
        let place = self.active_index();
        let kept = self.active.filter(|active| items.contains(active));
        self.items.clear();
        self.items.extend_from_slice(items);
        self.active = kept.or_else(|| {
            let last = items.len().checked_sub(1)?;
            items.get(place.unwrap_or(0).min(last)).copied()
        });
    }

    pub fn items(&self) -> &[PanelId] {
        &self.items
    }

    /// The panel on the main display.
    pub fn active(&self) -> Option<PanelId> {
        self.active
    }

    fn active_index(&self) -> Option<usize> {
        let active = self.active?;
        self.items.iter().position(|item| *item == active)
    }

    /// Show `panel`, if the dock holds it.
    pub fn select(&mut self, panel: PanelId) -> bool {
        let held = self.items.contains(&panel);
        if held {
            self.active = Some(panel);
        }
        held
    }

    /// Show the next panel along the row, or the previous one, wrapping round.
    pub fn step(&mut self, forward: bool) {
        let count = self.items.len();
        let Some(at) = self.active_index() else {
            self.active = self.items.first().copied();
            return;
        };
        let next = if forward {
            (at + 1) % count
        } else {
            (at + count - 1) % count
        };
        self.active = self.items.get(next).copied();
    }
}

/// The largest size of `aspect` (height over width) inside `bounds`.
pub fn fit(aspect: f64, bounds: DVec2) -> DVec2 {
    if bounds.x * aspect <= bounds.y {
        DVec2::new(bounds.x, bounds.x * aspect)
    } else {
        DVec2::new(bounds.y / aspect, bounds.y)
    }
}

/// Where the parts of a dock are, relative to the hand carrying it.
#[derive(Clone, Debug, PartialEq)]
pub struct DockLayout {
    /// Each preview's pose, in the order given.
    pub previews: Vec<Pose>,
    /// The main display's pose.
    pub display: Pose,
}

/// Lay out a dock on `hand`: `previews` previews and a main display
/// `display_height` metres tall. The row is centred directly above the hand
/// and the display above the row, all in one plane.
pub fn layout(hand: Hand, previews: usize, display_height: f64) -> DockLayout {
    let turn = match hand {
        Hand::Left => TURN,
        Hand::Right => -TURN,
    };
    let plane = Pose::new(
        DVec3::new(0.0, ROW_HEIGHT, 0.0),
        DQuat::from_rotation_y(turn),
    );
    let at = |x: f64, y: f64| plane.then(Pose::new(DVec3::new(x, y, 0.0), DQuat::IDENTITY));
    let pitch = PREVIEW_BOX.x + PREVIEW_GAP;
    let middle = (previews as f64 - 1.0) * 0.5;
    DockLayout {
        previews: (0..previews)
            .map(|index| at((index as f64 - middle) * pitch, PREVIEW_BOX.y * 0.5))
            .collect(),
        display: at(0.0, PREVIEW_BOX.y + DISPLAY_GAP + display_height * 0.5),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: PanelId = PanelId(0);
    const B: PanelId = PanelId(1);
    const C: PanelId = PanelId(2);

    #[test]
    fn the_first_panel_shows_and_stepping_wraps_both_ways() {
        let mut dock = Dock::default();
        dock.set_items(&[A, B, C]);
        assert_eq!(dock.active(), Some(A));
        dock.step(false);
        assert_eq!(dock.active(), Some(C));
        dock.step(true);
        dock.step(true);
        assert_eq!(dock.active(), Some(B));
        assert!(dock.select(C) && !dock.select(PanelId(9)));
        assert_eq!(dock.active(), Some(C));
    }

    #[test]
    fn the_shown_panel_survives_changes_and_a_removed_one_gives_way() {
        let mut dock = Dock::default();
        dock.set_items(&[A, B, C]);
        dock.select(B);
        dock.set_items(&[C, A, B]);
        assert_eq!(dock.active(), Some(B));
        // B was third; with it gone the last one takes that place.
        dock.set_items(&[C, A]);
        assert_eq!(dock.active(), Some(A));
        dock.set_items(&[]);
        assert_eq!(dock.active(), None);
        dock.step(true);
        assert_eq!(dock.active(), None);
    }

    #[test]
    fn the_row_is_centred_over_the_hand_and_the_display_above_it() {
        let layout = layout(Hand::Left, 3, 0.3);
        assert_eq!(layout.previews.len(), 3);
        assert!(layout.previews[1].position.x.abs() < 1e-9);
        assert!(layout.previews[0].position.x < 0.0 && layout.previews[2].position.x > 0.0);
        // Previews do not overlap.
        let apart = layout.previews[0]
            .position
            .distance(layout.previews[1].position);
        assert!(apart > PREVIEW_BOX.x);
        let display_bottom = layout.display.position.y - 0.15;
        assert!(display_bottom > layout.previews[1].position.y + PREVIEW_BOX.y * 0.5);
        assert!(layout.previews[1].position.y - PREVIEW_BOX.y * 0.5 > 0.0);
    }

    #[test]
    fn each_hand_turns_its_dock_toward_the_middle() {
        let left = layout(Hand::Left, 1, 0.3).display.rotation * DVec3::Z;
        let right = layout(Hand::Right, 1, 0.3).display.rotation * DVec3::Z;
        assert!(left.x > 0.0 && right.x < 0.0);
    }

    #[test]
    fn fitting_keeps_the_shape() {
        assert_eq!(fit(0.5, DVec2::new(0.2, 0.2)), DVec2::new(0.2, 0.1));
        assert_eq!(fit(2.0, DVec2::new(0.2, 0.2)), DVec2::new(0.1, 0.2));
    }
}

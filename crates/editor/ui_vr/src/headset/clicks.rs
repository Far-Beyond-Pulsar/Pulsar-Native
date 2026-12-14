//! Counting trigger pulls as clicks, so that pulling twice in one place is a
//! double-click: opening a folder or an asset takes one.

use std::time::{Duration, Instant};

use glam::DVec2;
use pulsar_vr::PanelId;

/// How soon the next pull must follow.
const WITHIN: Duration = Duration::from_millis(500);
/// How near it must be, metres on the panel. A held controller wanders more
/// than a mouse.
const NEAR: f64 = 0.025;

#[derive(Default)]
pub(super) struct Clicks {
    last: Option<(PanelId, DVec2, Instant)>,
    count: usize,
}

impl Clicks {
    /// The trigger went down on `panel` at `at`, metres across and down it.
    pub fn down(&mut self, panel: PanelId, at: DVec2, now: Instant) {
        let again = self.last.is_some_and(|(on, was, then)| {
            on == panel && was.distance(at) <= NEAR && now.duration_since(then) <= WITHIN
        });
        self.count = if again { self.count + 1 } else { 1 };
        self.last = Some((panel, at, now));
    }

    /// Which click of its run the last pull is.
    pub fn count(&self) -> usize {
        self.count.max(1)
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's `test` macro would replace `#[test]`.
    use super::{Clicks, WITHIN};
    use glam::DVec2;
    use pulsar_vr::PanelId;
    use std::time::{Duration, Instant};

    #[test]
    fn a_second_pull_soon_in_the_same_place_is_a_double_click() {
        let start = Instant::now();
        let soon = start + Duration::from_millis(200);
        let mut clicks = Clicks::default();
        clicks.down(PanelId(0), DVec2::new(0.1, 0.1), start);
        assert_eq!(clicks.count(), 1);
        clicks.down(PanelId(0), DVec2::new(0.11, 0.1), soon);
        assert_eq!(clicks.count(), 2);
        // Elsewhere, on another panel, or too late, it starts over.
        clicks.down(PanelId(0), DVec2::new(0.3, 0.1), soon);
        assert_eq!(clicks.count(), 1);
        clicks.down(PanelId(1), DVec2::new(0.3, 0.1), soon);
        assert_eq!(clicks.count(), 1);
        clicks.down(PanelId(1), DVec2::new(0.3, 0.1), soon + WITHIN * 2);
        assert_eq!(clicks.count(), 1);
    }
}

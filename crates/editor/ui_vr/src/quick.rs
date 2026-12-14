//! The quick menu: an editor's actions in a ring in the scene, held open with
//! the dominant A / X and grip (`pulsar_vr::controls`, `pulsar_vr::radial`).
//!
//! An editor says what the actions are when it offers VR
//! ([`crate::toolbar_button`]); this decides when the menu is open, what is
//! picked and what is chosen.

use std::sync::Arc;

use glam::{DVec2, DVec3};
use gpui::App;
use pulsar_vr::radial::RadialPlace;
use pulsar_vr::Ray;

use crate::panels::PanelKind;

/// What choosing an entry does.
#[derive(Clone)]
pub enum QuickRun {
    /// The editor's own.
    Call(Arc<dyn Fn(&mut App) + Send + Sync>),
    /// Bring a panel up at the bottom of the view, or put it away.
    ToggleInView(PanelKind),
}

/// One entry of an editor's quick menu.
#[derive(Clone)]
pub struct QuickAction {
    /// What its slice says; a `\n` breaks it into two lines.
    pub label: &'static str,
    pub run: QuickRun,
}

impl QuickAction {
    pub fn new(label: &'static str, run: impl Fn(&mut App) + Send + Sync + 'static) -> Self {
        Self {
            label,
            run: QuickRun::Call(Arc::new(run)),
        }
    }

    /// An entry showing and hiding `panel` in the view.
    pub fn toggle_in_view(label: &'static str, panel: PanelKind) -> Self {
        Self {
            label,
            run: QuickRun::ToggleInView(panel),
        }
    }
}

/// The open menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Open {
    pub place: RadialPlace,
    pub picked: Option<usize>,
}

#[derive(Default)]
pub(crate) struct QuickMenu {
    open: Option<Open>,
    /// Cancelled while still held: it stays shut until let go.
    cancelled: bool,
}

impl QuickMenu {
    pub fn open(&self) -> Option<Open> {
        self.open
    }

    /// Whether the buttons that hold it open are down, so they and the hand do
    /// nothing else.
    pub fn is_held(&self) -> bool {
        self.open.is_some() || self.cancelled
    }

    /// One frame: `held` the buttons, `ray` the dominant hand's, `stick` its
    /// thumbstick, `head` the user's. Returns the action chosen by letting go.
    pub fn update(
        &mut self,
        held: bool,
        ray: Option<Ray>,
        stick: DVec2,
        head: DVec3,
        actions: usize,
    ) -> Option<usize> {
        if !held {
            self.cancelled = false;
            return self.open.take()?.picked;
        }
        if self.cancelled || actions == 0 {
            return None;
        }
        let open = match &mut self.open {
            Some(open) => open,
            None => self.open.insert(Open {
                place: RadialPlace::open(ray?, head),
                picked: None,
            }),
        };
        // A hand that stops being tracked keeps its pick.
        if ray.is_some() || stick != DVec2::ZERO {
            open.picked = open.place.pick(ray, stick, actions);
        }
        None
    }

    /// Close it choosing nothing.
    pub fn cancel(&mut self) {
        self.cancelled |= self.open.take().is_some();
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's `test` macro would replace `#[test]`.
    use super::QuickMenu;
    use glam::{DVec2, DVec3};
    use pulsar_vr::Ray;

    const AHEAD: Ray = Ray {
        origin: DVec3::ZERO,
        direction: DVec3::NEG_Z,
    };

    fn held(menu: &mut QuickMenu, stick: DVec2) -> Option<usize> {
        menu.update(true, Some(AHEAD), stick, DVec3::new(0.0, 0.2, 0.0), 8)
    }

    fn let_go(menu: &mut QuickMenu) -> Option<usize> {
        menu.update(false, Some(AHEAD), DVec2::ZERO, DVec3::ZERO, 8)
    }

    #[test]
    fn letting_go_chooses_what_is_picked() {
        let mut menu = QuickMenu::default();
        assert_eq!(held(&mut menu, DVec2::ZERO), None);
        assert!(menu.open().is_some_and(|open| open.picked.is_none()));
        held(&mut menu, DVec2::new(1.0, 0.0));
        assert_eq!(menu.open().and_then(|open| open.picked), Some(2));
        assert_eq!(let_go(&mut menu), Some(2));
        assert!(menu.open().is_none() && !menu.is_held());
        assert_eq!(let_go(&mut menu), None, "once");
    }

    #[test]
    fn letting_go_in_the_middle_chooses_nothing() {
        let mut menu = QuickMenu::default();
        held(&mut menu, DVec2::ZERO);
        assert_eq!(let_go(&mut menu), None);
    }

    #[test]
    fn it_stays_where_it_opened_and_a_cancel_lasts_until_let_go() {
        let mut menu = QuickMenu::default();
        held(&mut menu, DVec2::ZERO);
        let place = menu.open().unwrap().place;
        let turned = Ray {
            origin: DVec3::ZERO,
            direction: DVec3::new(0.3, 0.0, -1.0).normalize(),
        };
        menu.update(true, Some(turned), DVec2::ZERO, DVec3::ZERO, 8);
        let open = menu.open().unwrap();
        assert_eq!(open.place, place);
        assert_eq!(open.picked, Some(2), "pointing right of the middle");
        menu.cancel();
        assert!(menu.is_held());
        held(&mut menu, DVec2::new(0.0, 1.0));
        assert!(menu.open().is_none());
        assert_eq!(let_go(&mut menu), None);
        held(&mut menu, DVec2::ZERO);
        assert!(menu.open().is_some());
    }

    #[test]
    fn with_no_actions_or_no_hand_nothing_opens() {
        let mut menu = QuickMenu::default();
        menu.update(true, Some(AHEAD), DVec2::ZERO, DVec3::ZERO, 0);
        menu.update(true, None, DVec2::ZERO, DVec3::ZERO, 8);
        assert!(menu.open().is_none());
    }
}

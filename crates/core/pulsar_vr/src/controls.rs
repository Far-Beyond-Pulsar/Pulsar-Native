//! What Quest-style controllers mean in the VR editor, by role, so that the
//! left handed mode mirrors the right handed one.
//!
//! | Control | Action |
//! |---|---|
//! | Dominant trigger | click a panel; select what the pointer is on |
//! | Dominant A / X, on release | add or remove the pointed-at object from the selection |
//! | Dominant A / X + grip, held | the quick menu: point or push the stick, let go to choose |
//! | Dominant B / Y | cancel the move; without one, clear the selection |
//! | Dominant grip | grab the selection and move it |
//! | Dominant stick | up and down scrolls a panel; left and right snap-turns |
//! | Off hand stick | fly, relative to where you look |
//! | Off hand stick click | show the next panel in the dock |
//! | Off hand X / A | undo |
//! | Off hand Y / B | redo |
//! | Off hand grip | up with the stick: fly up and down |

use glam::DVec2;

use crate::Handedness;

/// One controller's state, as the headset's runtime reports it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Controller {
    /// +X right, +Y forward, each -1..=1.
    pub stick: DVec2,
    /// How far pulled, 0..=1.
    pub trigger: f64,
    /// How hard squeezed, 0..=1.
    pub grip: f64,
    /// The lower face button: X on the left, A on the right.
    pub primary: bool,
    /// The upper face button: Y on the left, B on the right.
    pub secondary: bool,
    pub stick_click: bool,
}

/// Something that happens once for a press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VrAction {
    NextPanel,
    Undo,
    Redo,
    /// Add or remove the pointed-at object from the selection.
    ToggleSelect,
    /// Cancel the move in progress, else clear the selection.
    Back,
}

/// What the controllers ask this frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VrInput {
    /// The dominant trigger is held.
    pub trigger: bool,
    /// The dominant grip is held.
    pub grab: bool,
    pub actions: Vec<VrAction>,
    /// Fly: right and forward, -1..=1, past the dead zone.
    pub fly: DVec2,
    /// Rise, -1..=1.
    pub rise: f64,
    /// The quick menu is held open: the dominant A / X and grip together.
    /// While it is, the dominant trigger, grip and stick do nothing else.
    pub menu: bool,
    /// The dominant stick while the quick menu is open, right and up.
    pub menu_stick: DVec2,
    /// A snap turn this frame: -1 left, 1 right.
    pub snap_turn: i8,
    /// Scrolling for a pointed-at panel, -1..=1, positive away from the user.
    pub scroll: f64,
}

const STICK_DEAD_ZONE: f64 = 0.18;
/// A trigger or grip counts as pulled past the first and released below the
/// second, so resting near one point does not chatter.
const PULL: (f64, f64) = (0.65, 0.4);
/// A snap turn needs the stick pushed past the first, and back inside the
/// second before the next.
const FLICK: (f64, f64) = (0.7, 0.35);

fn held(value: f64, was: bool) -> bool {
    value > if was { PULL.1 } else { PULL.0 }
}

fn dead_zone(stick: DVec2) -> DVec2 {
    let length = stick.length();
    if length <= STICK_DEAD_ZONE {
        return DVec2::ZERO;
    }
    let travel = ((length - STICK_DEAD_ZONE) / (1.0 - STICK_DEAD_ZONE)).min(1.0);
    stick / length * travel
}

/// Turns controller states into the editor's input, remembering presses.
#[derive(Debug, Default)]
pub struct Bindings {
    trigger: bool,
    grab: bool,
    rise: bool,
    flicked: bool,
    /// Dominant secondary, off primary, secondary and stick click.
    buttons: [bool; 4],
    /// The dominant A / X is down.
    primary: bool,
    /// A / X and grip were held together, and both are not yet let go: until
    /// then neither does anything of its own.
    chord: bool,
}

impl Bindings {
    /// `controllers` are the left and right ones.
    pub fn update(&mut self, controllers: [Controller; 2], handedness: Handedness) -> VrInput {
        let dominant = controllers[handedness.dominant().index()];
        let off = controllers[handedness.off_hand().index()];
        self.trigger = held(dominant.trigger, self.trigger);
        self.grab = held(dominant.grip, self.grab);
        self.rise = held(off.grip, self.rise);

        let menu = dominant.primary && self.grab;
        // A / X acts on release, so that pressing it to open the menu does
        // not also change the selection.
        let toggled = self.primary && !dominant.primary && !self.chord;
        self.chord |= menu;
        self.primary = dominant.primary;
        let grab = self.grab && !self.chord;
        if !dominant.primary && !self.grab {
            self.chord = false;
        }

        let now = [
            dominant.secondary,
            off.primary,
            off.secondary,
            off.stick_click,
        ];
        let meaning = [
            VrAction::Back,
            VrAction::Undo,
            VrAction::Redo,
            VrAction::NextPanel,
        ];
        let actions = toggled
            .then_some(VrAction::ToggleSelect)
            .into_iter()
            .chain(
                (0..now.len())
                    .filter(|index| now[*index] && !self.buttons[*index])
                    .map(|index| meaning[index]),
            )
            .collect();
        self.buttons = now;

        let turn = dominant.stick.x;
        let mut snap_turn = 0;
        if menu {
            // The stick picks in the menu: still pushed as it closes, it does
            // not turn.
            self.flicked = true;
        } else if !self.flicked && turn.abs() > FLICK.0 && turn.abs() > dominant.stick.y.abs() {
            // A mostly forward push scrolls and does not turn.
            self.flicked = true;
            snap_turn = if turn > 0.0 { 1 } else { -1 };
        } else if turn.abs() < FLICK.1 {
            self.flicked = false;
        }
        let stick = dead_zone(off.stick);
        let scroll = dead_zone(DVec2::new(0.0, dominant.stick.y)).y;
        VrInput {
            trigger: self.trigger && !menu,
            grab,
            menu,
            menu_stick: if menu { dominant.stick } else { DVec2::ZERO },
            actions,
            fly: if self.rise {
                DVec2::new(stick.x, 0.0)
            } else {
                stick
            },
            rise: if self.rise { stick.y } else { 0.0 },
            snap_turn,
            scroll: if self.flicked || menu { 0.0 } else { scroll },
        }
    }

    /// Whether a press is held, for a session losing focus to release it.
    pub fn is_pressing(&self) -> bool {
        self.trigger || self.grab
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Hand;

    fn with(hand: Hand, change: impl FnOnce(&mut Controller)) -> [Controller; 2] {
        let mut controllers = [Controller::default(); 2];
        change(&mut controllers[hand.index()]);
        controllers
    }

    #[test]
    fn roles_mirror_between_the_two_modes() {
        for mode in [Handedness::Right, Handedness::Left] {
            let mut bindings = Bindings::default();
            let input = bindings.update(with(mode.dominant(), |c| c.trigger = 1.0), mode);
            assert!(input.trigger, "{mode:?}");
            let input = bindings.update(with(mode.off_hand(), |c| c.trigger = 1.0), mode);
            assert!(!input.trigger, "{mode:?}");
            let input = bindings.update(with(mode.off_hand(), |c| c.stick_click = true), mode);
            assert_eq!(input.actions, [VrAction::NextPanel], "{mode:?}");
            let input = bindings.update(with(mode.off_hand(), |c| c.primary = true), mode);
            assert_eq!(input.actions, [VrAction::Undo]);
            let input = bindings.update(with(mode.dominant(), |c| c.secondary = true), mode);
            assert_eq!(input.actions, [VrAction::Back]);
        }
    }

    #[test]
    fn a_held_button_acts_once_and_a_trigger_does_not_chatter() {
        let mut bindings = Bindings::default();
        let mode = Handedness::Right;
        let pressed = with(Hand::Left, |c| c.secondary = true);
        assert_eq!(bindings.update(pressed, mode).actions, [VrAction::Redo]);
        assert!(bindings.update(pressed, mode).actions.is_empty());
        let at = |value| with(Hand::Right, move |c| c.trigger = value);
        assert!(!bindings.update(at(0.5), mode).trigger);
        assert!(bindings.update(at(0.7), mode).trigger);
        assert!(bindings.update(at(0.5), mode).trigger);
        assert!(!bindings.update(at(0.3), mode).trigger);
    }

    #[test]
    fn select_toggles_when_a_is_let_go() {
        let mut bindings = Bindings::default();
        let mode = Handedness::Right;
        let a = with(Hand::Right, |c| c.primary = true);
        assert!(bindings.update(a, mode).actions.is_empty());
        let released = bindings.update([Controller::default(); 2], mode);
        assert_eq!(released.actions, [VrAction::ToggleSelect]);
    }

    #[test]
    fn a_and_grip_open_the_menu_in_either_order_and_do_nothing_else() {
        let chord = |primary: bool, grip: f64, stick: DVec2| {
            with(Hand::Right, move |c| {
                c.primary = primary;
                c.grip = grip;
                c.stick = stick;
                c.trigger = 1.0;
            })
        };
        let mode = Handedness::Right;
        for (first, then) in [((true, 0.0), (true, 1.0)), ((false, 1.0), (true, 1.0))] {
            for (last_primary, last_grip) in [(true, 0.0), (false, 1.0)] {
                let mut bindings = Bindings::default();
                bindings.update(chord(first.0, first.1, DVec2::ZERO), mode);
                let open = bindings.update(chord(then.0, then.1, DVec2::new(1.0, 0.0)), mode);
                assert!(open.menu && !open.grab && !open.trigger, "{first:?}");
                assert_eq!(open.menu_stick, DVec2::new(1.0, 0.0));
                assert_eq!((open.snap_turn, open.scroll), (0, 0.0));
                // One let go: the menu closes, and what is still held does
                // nothing, the stick still pushed included.
                let closing =
                    bindings.update(chord(last_primary, last_grip, DVec2::new(1.0, 0.0)), mode);
                assert!(!closing.menu && !closing.grab, "{closing:?}");
                assert!(closing.actions.is_empty() && closing.snap_turn == 0);
                let closed = bindings.update([Controller::default(); 2], mode);
                assert!(closed.actions.is_empty(), "{closed:?}");
                // Both let go: they work on their own again.
                let grabbing = bindings.update(chord(false, 1.0, DVec2::ZERO), mode);
                assert!(grabbing.grab && !grabbing.menu);
            }
        }
    }

    #[test]
    fn the_menu_chord_follows_the_dominant_hand() {
        let mut bindings = Bindings::default();
        let hold = |c: &mut Controller| {
            c.primary = true;
            c.grip = 1.0;
        };
        assert!(
            !bindings
                .update(with(Hand::Right, hold), Handedness::Left)
                .menu
        );
        assert!(
            bindings
                .update(with(Hand::Left, hold), Handedness::Left)
                .menu
        );
    }

    #[test]
    fn a_flick_turns_once_and_a_push_forward_scrolls() {
        let mut bindings = Bindings::default();
        let mode = Handedness::Right;
        let stick = |x, y| with(Hand::Right, move |c| c.stick = DVec2::new(x, y));
        assert_eq!(bindings.update(stick(0.9, 0.1), mode).snap_turn, 1);
        assert_eq!(bindings.update(stick(0.9, 0.1), mode).snap_turn, 0);
        bindings.update(stick(0.0, 0.0), mode);
        assert_eq!(bindings.update(stick(-0.9, 0.0), mode).snap_turn, -1);
        bindings.update(stick(0.0, 0.0), mode);
        let input = bindings.update(stick(0.3, 0.95), mode);
        assert!(input.snap_turn == 0 && input.scroll > 0.8);
    }

    #[test]
    fn the_off_stick_flies_and_with_its_grip_rises() {
        let mut bindings = Bindings::default();
        let mode = Handedness::Right;
        let input = bindings.update(with(Hand::Left, |c| c.stick = DVec2::new(0.1, 0.05)), mode);
        assert_eq!(input.fly, DVec2::ZERO);
        let input = bindings.update(with(Hand::Left, |c| c.stick = DVec2::new(0.0, 1.0)), mode);
        assert_eq!((input.fly, input.rise), (DVec2::new(0.0, 1.0), 0.0));
        let input = bindings.update(
            with(Hand::Left, |c| {
                c.stick = DVec2::new(0.0, 1.0);
                c.grip = 1.0;
            }),
            mode,
        );
        assert_eq!((input.fly, input.rise), (DVec2::ZERO, 1.0));
    }
}

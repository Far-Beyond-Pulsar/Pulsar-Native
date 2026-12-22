//! A touch screen as the game's pointer.
//!
//! The first finger down is the pointer, as the mouse is: a press on something
//! that claims it (an on-screen button) is that thing's, and any other is the
//! primary mouse button. While the game has the input, dragging an unclaimed
//! finger also looks around, as the captured mouse does. Further fingers are
//! ignored until the first one lifts.

use winit::event::TouchPhase;

/// Where a cancelled claimed press is released: off the screen, so nothing
/// takes it for a click.
const NOWHERE: f64 = -1.0;

/// What one touch event means for the game's input.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum TouchInput {
    /// The finger went down, claimed by something on screen or not.
    Down {
        x: f64,
        y: f64,
        claimed: bool,
    },
    /// The finger moved. `look` turns the view; a claimed or menu drag moves
    /// the pointer only.
    Move {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
        claimed: bool,
        look: bool,
    },
    Up {
        x: f64,
        y: f64,
        claimed: bool,
    },
}

#[derive(Clone, Copy)]
struct Finger {
    id: u64,
    at: (f64, f64),
    claimed: bool,
    look: bool,
}

/// The finger that is the pointer.
#[derive(Default)]
pub(crate) struct PrimaryTouch(Option<Finger>);

impl PrimaryTouch {
    /// Take one touch event. `claims` answers whether something on screen takes
    /// a press; `game_input` whether the game, not a menu, has the input. Both
    /// are asked only as a finger goes down.
    pub(crate) fn handle(
        &mut self,
        phase: TouchPhase,
        id: u64,
        (x, y): (f64, f64),
        claims: impl FnOnce(f64, f64) -> bool,
        game_input: bool,
    ) -> Option<TouchInput> {
        if phase == TouchPhase::Started {
            if self.0.is_some() {
                return None;
            }
            let claimed = claims(x, y);
            self.0 = Some(Finger {
                id,
                at: (x, y),
                claimed,
                look: game_input && !claimed,
            });
            return Some(TouchInput::Down { x, y, claimed });
        }
        let finger = self.0.as_mut().filter(|finger| finger.id == id)?;
        let claimed = finger.claimed;
        match phase {
            TouchPhase::Moved => {
                let (dx, dy) = (x - finger.at.0, y - finger.at.1);
                finger.at = (x, y);
                // Every finger's move is reported for every other's: skip the
                // ones where this one stayed.
                (dx != 0.0 || dy != 0.0).then_some(TouchInput::Move {
                    x,
                    y,
                    dx,
                    dy,
                    claimed,
                    look: finger.look,
                })
            }
            TouchPhase::Ended => {
                self.0 = None;
                Some(TouchInput::Up { x, y, claimed })
            }
            TouchPhase::Cancelled => self.cancel(),
            TouchPhase::Started => None,
        }
    }

    /// Let go of the finger without a click: the system took the touch, or the
    /// app went to the background.
    pub(crate) fn cancel(&mut self) -> Option<TouchInput> {
        let finger = self.0.take()?;
        let (x, y) = if finger.claimed {
            (NOWHERE, NOWHERE)
        } else {
            finger.at
        };
        Some(TouchInput::Up {
            x,
            y,
            claimed: finger.claimed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TouchPhase::{Cancelled, Ended, Moved, Started};

    fn no_claim(_: f64, _: f64) -> bool {
        false
    }

    #[test]
    fn the_first_finger_presses_drags_to_look_and_releases() {
        let mut touch = PrimaryTouch::default();
        assert_eq!(
            touch.handle(Started, 7, (10.0, 20.0), no_claim, true),
            Some(TouchInput::Down {
                x: 10.0,
                y: 20.0,
                claimed: false
            })
        );
        // A second finger is nobody's, down, moving or up.
        for phase in [Started, Moved, Ended] {
            assert_eq!(touch.handle(phase, 8, (50.0, 50.0), no_claim, true), None);
        }
        assert_eq!(
            touch.handle(Moved, 7, (13.0, 18.0), no_claim, true),
            Some(TouchInput::Move {
                x: 13.0,
                y: 18.0,
                dx: 3.0,
                dy: -2.0,
                claimed: false,
                look: true
            })
        );
        assert_eq!(touch.handle(Moved, 7, (13.0, 18.0), no_claim, true), None);
        assert_eq!(
            touch.handle(Ended, 7, (13.0, 18.0), no_claim, true),
            Some(TouchInput::Up {
                x: 13.0,
                y: 18.0,
                claimed: false
            })
        );
        assert_eq!(touch.cancel(), None, "nothing is held after the release");
    }

    #[test]
    fn a_claimed_or_menu_drag_does_not_look_and_a_cancel_does_not_click() {
        let mut touch = PrimaryTouch::default();
        touch.handle(Started, 1, (5.0, 5.0), |_, _| true, true);
        assert!(matches!(
            touch.handle(Moved, 1, (9.0, 5.0), no_claim, true),
            Some(TouchInput::Move {
                claimed: true,
                look: false,
                ..
            })
        ));
        assert_eq!(
            touch.handle(Cancelled, 1, (9.0, 5.0), no_claim, true),
            Some(TouchInput::Up {
                x: NOWHERE,
                y: NOWHERE,
                claimed: true
            })
        );
        touch.handle(Started, 2, (5.0, 5.0), no_claim, false);
        assert!(matches!(
            touch.handle(Moved, 2, (6.0, 5.0), no_claim, false),
            Some(TouchInput::Move { look: false, .. })
        ));
    }
}

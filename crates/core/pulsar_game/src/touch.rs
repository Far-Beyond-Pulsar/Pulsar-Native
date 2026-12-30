//! A touch screen as the game's pointer and its fingers.
//!
//! Every finger is published as `TouchDown`/`TouchMoved`/`TouchUp` with a small
//! number that stays its own while it is down, for on-screen sticks and
//! buttons. The first finger down is also the pointer, as the mouse is: a press
//! on something that claims it (an on-screen button) is that thing's, and any
//! other is the primary mouse button. While the game has the input, dragging an
//! unclaimed finger also looks around, as the captured mouse does: one finger
//! at a time, so one thumb can hold a stick while the other looks.

use winit::event::TouchPhase;

/// Where a cancelled press is released: off the screen, so nothing takes it for
/// a click.
const NOWHERE: f64 = -1.0;

/// Fingers beyond this many at once are ignored.
const MOST: usize = 10;

/// What one touch event means for the game's input. `finger` is the number the
/// finger keeps while it is down, from 0; `primary` marks the one that is also
/// the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum TouchInput {
    /// The finger went down, claimed by something on screen or not.
    Down {
        finger: usize,
        primary: bool,
        x: f64,
        y: f64,
        claimed: bool,
    },
    /// The finger moved. `look` turns the view; a claimed or menu drag does
    /// not.
    Move {
        finger: usize,
        primary: bool,
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
        claimed: bool,
        look: bool,
    },
    Up {
        finger: usize,
        primary: bool,
        x: f64,
        y: f64,
        claimed: bool,
        look: bool,
    },
}

#[derive(Clone, Copy)]
struct Finger {
    id: u64,
    number: usize,
    primary: bool,
    at: (f64, f64),
    claimed: bool,
    look: bool,
}

impl Finger {
    fn released(self, (x, y): (f64, f64)) -> TouchInput {
        TouchInput::Up {
            finger: self.number,
            primary: self.primary,
            x,
            y,
            claimed: self.claimed,
            look: self.look,
        }
    }
}

/// The fingers that are down.
#[derive(Default)]
pub(crate) struct Touches(Vec<Finger>);

impl Touches {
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
            let number = (0..MOST).find(|n| self.0.iter().all(|finger| finger.number != *n))?;
            // The pointer is the finger that went down with no other on the
            // screen: a second one does not take over when it lifts.
            let primary = self.0.is_empty();
            let claimed = claims(x, y);
            let look = game_input && !claimed && self.0.iter().all(|finger| !finger.look);
            self.0.push(Finger {
                id,
                number,
                primary,
                at: (x, y),
                claimed,
                look,
            });
            return Some(TouchInput::Down {
                finger: number,
                primary,
                x,
                y,
                claimed,
            });
        }
        let index = self.0.iter().position(|finger| finger.id == id)?;
        match phase {
            TouchPhase::Moved => {
                let finger = &mut self.0[index];
                let (dx, dy) = (x - finger.at.0, y - finger.at.1);
                finger.at = (x, y);
                // Every finger's move is reported for every other's: skip the
                // ones where this one stayed.
                (dx != 0.0 || dy != 0.0).then_some(TouchInput::Move {
                    finger: finger.number,
                    primary: finger.primary,
                    x,
                    y,
                    dx,
                    dy,
                    claimed: finger.claimed,
                    look: finger.look,
                })
            }
            TouchPhase::Ended => Some(self.0.remove(index).released((x, y))),
            TouchPhase::Cancelled => Some(Self::cancelled(self.0.remove(index))),
            TouchPhase::Started => None,
        }
    }

    fn cancelled(finger: Finger) -> TouchInput {
        let at = if finger.claimed {
            (NOWHERE, NOWHERE)
        } else {
            finger.at
        };
        finger.released(at)
    }

    /// Let go of every finger without a click: the system took the touches, or
    /// the app went to the background.
    pub(crate) fn cancel(&mut self) -> Vec<TouchInput> {
        self.0.drain(..).map(Self::cancelled).collect()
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
        let mut touch = Touches::default();
        assert_eq!(
            touch.handle(Started, 7, (10.0, 20.0), no_claim, true),
            Some(TouchInput::Down {
                finger: 0,
                primary: true,
                x: 10.0,
                y: 20.0,
                claimed: false
            })
        );
        assert_eq!(
            touch.handle(Moved, 7, (13.0, 18.0), no_claim, true),
            Some(TouchInput::Move {
                finger: 0,
                primary: true,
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
                finger: 0,
                primary: true,
                x: 13.0,
                y: 18.0,
                claimed: false,
                look: true
            })
        );
        assert!(
            touch.cancel().is_empty(),
            "nothing is held after the release"
        );
    }

    #[test]
    fn a_second_finger_looks_while_the_first_holds_a_stick() {
        let mut touch = Touches::default();
        touch.handle(Started, 1, (5.0, 5.0), |_, _| true, true);
        assert!(matches!(
            touch.handle(Started, 2, (90.0, 5.0), no_claim, true),
            Some(TouchInput::Down {
                finger: 1,
                primary: false,
                claimed: false,
                ..
            })
        ));
        assert!(matches!(
            touch.handle(Moved, 2, (95.0, 5.0), no_claim, true),
            Some(TouchInput::Move {
                primary: false,
                look: true,
                ..
            })
        ));
        // Only one finger looks at a time.
        touch.handle(Started, 3, (50.0, 5.0), no_claim, true);
        assert!(matches!(
            touch.handle(Moved, 3, (55.0, 5.0), no_claim, true),
            Some(TouchInput::Move { look: false, .. })
        ));
        // A lifted finger's number is the next one's, and it is not the pointer
        // while others are down.
        touch.handle(Ended, 1, (5.0, 5.0), no_claim, true);
        assert!(matches!(
            touch.handle(Started, 4, (1.0, 1.0), no_claim, true),
            Some(TouchInput::Down {
                finger: 0,
                primary: false,
                ..
            })
        ));
        assert_eq!(touch.cancel().len(), 3);
    }

    #[test]
    fn a_claimed_or_menu_drag_does_not_look_and_a_cancel_does_not_click() {
        let mut touch = Touches::default();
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
                finger: 0,
                primary: true,
                x: NOWHERE,
                y: NOWHERE,
                claimed: true,
                look: false
            })
        );
        touch.handle(Started, 2, (5.0, 5.0), no_claim, false);
        assert!(matches!(
            touch.handle(Moved, 2, (6.0, 5.0), no_claim, false),
            Some(TouchInput::Move { look: false, .. })
        ));
    }
}

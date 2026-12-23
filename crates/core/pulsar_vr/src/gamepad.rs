//! VR controllers as a game's gamepad: which pad control each one is, so a
//! game's input mappings work with them as they are.
//!
//! | VR control | Pad control |
//! |---|---|
//! | Right A / B | Face Bottom / Face Right |
//! | Left X / Y | Face Left / Face Top |
//! | Triggers | Left / Right Trigger |
//! | Grips | Left / Right Shoulder |
//! | Sticks, stick clicks | Left / Right Stick, Thumb |
//!
//! Controls are named by the ids input files store (`Gamepad.FaceBottom`).

use glam::DVec2;

use crate::controls::Controller;

/// How many pad controls two VR controllers have.
pub const CONTROLS: usize = 14;

/// A stick resting inside this distance from its centre reads as centred.
const STICK_DEAD_ZONE: f64 = 0.1;

/// The pad controls, in the order [`values`] gives them.
pub const IDS: [&str; CONTROLS] = [
    "Gamepad.FaceBottom",
    "Gamepad.FaceRight",
    "Gamepad.FaceLeft",
    "Gamepad.FaceTop",
    "Gamepad.LeftTrigger",
    "Gamepad.RightTrigger",
    "Gamepad.LeftShoulder",
    "Gamepad.RightShoulder",
    "Gamepad.LeftThumb",
    "Gamepad.RightThumb",
    "Gamepad.LeftStickX",
    "Gamepad.LeftStickY",
    "Gamepad.RightStickX",
    "Gamepad.RightStickY",
];

/// Each control of [`IDS`]: a button 0 or 1, a trigger or grip 0 to 1, a
/// stick -1 to 1 with right and forward positive. `controllers` are the left
/// and right ones.
pub fn values(controllers: [Controller; 2]) -> [f64; CONTROLS] {
    let [left, right] = controllers;
    let button = |down: bool| if down { 1.0 } else { 0.0 };
    let stick = |stick: DVec2| {
        if stick.length() < STICK_DEAD_ZONE {
            DVec2::ZERO
        } else {
            stick
        }
    };
    let (left_stick, right_stick) = (stick(left.stick), stick(right.stick));
    [
        button(right.primary),
        button(right.secondary),
        button(left.primary),
        button(left.secondary),
        left.trigger,
        right.trigger,
        left.grip,
        right.grip,
        button(left.stick_click),
        button(right.stick_click),
        left_stick.x,
        left_stick.y,
        right_stick.x,
        right_stick.y,
    ]
}

/// What changed since the last look, so a control is reported when it moves
/// and not every frame.
#[derive(Debug, Default)]
pub struct Pad {
    last: [f64; CONTROLS],
}

impl Pad {
    /// Each control that differs from the last call, with its new value.
    pub fn update(
        &mut self,
        controllers: [Controller; 2],
    ) -> impl Iterator<Item = (&'static str, f64)> {
        let now = values(controllers);
        let last = std::mem::replace(&mut self.last, now);
        (0..CONTROLS)
            .filter(move |&control| now[control] != last[control])
            .map(move |control| (IDS[control], now[control]))
    }

    /// Let go of everything held: the controllers are no longer the game's.
    pub fn release(&mut self) -> impl Iterator<Item = (&'static str, f64)> {
        self.update([Controller::default(); 2])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_controller_is_its_side_of_a_pad() {
        let left = Controller {
            primary: true,
            stick: DVec2::new(0.0, 1.0),
            ..Default::default()
        };
        let right = Controller {
            primary: true,
            trigger: 0.75,
            ..Default::default()
        };
        let changed: Vec<_> = Pad::default().update([left, right]).collect();
        assert_eq!(
            changed,
            [
                ("Gamepad.FaceBottom", 1.0),
                ("Gamepad.FaceLeft", 1.0),
                ("Gamepad.RightTrigger", 0.75),
                ("Gamepad.LeftStickY", 1.0),
            ]
        );
    }

    #[test]
    fn a_held_control_is_reported_once_and_released_once() {
        let held = [
            Controller {
                grip: 1.0,
                ..Default::default()
            },
            Controller::default(),
        ];
        let mut pad = Pad::default();
        assert_eq!(pad.update(held).count(), 1);
        assert_eq!(pad.update(held).count(), 0);
        assert_eq!(
            pad.release().collect::<Vec<_>>(),
            [("Gamepad.LeftShoulder", 0.0)]
        );
        assert_eq!(pad.release().count(), 0);
    }

    #[test]
    fn a_resting_stick_is_centred() {
        let drifting = Controller {
            stick: DVec2::new(0.05, -0.04),
            ..Default::default()
        };
        assert_eq!(Pad::default().update([drifting, drifting]).count(), 0);
    }
}

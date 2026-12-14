//! What a game controller means in the level viewport, apart from reading
//! the device: dead zones and response curves, the button mapping, and
//! whether the controller or the keyboard is the input in use.
//!
//! | Control | Nothing selected | With a selection |
//! |---|---|---|
//! | Left stick | fly the camera | move the selection over the ground |
//! | Right trigger / left trigger | camera up / down | selection up / down |
//! | Right stick | turn the camera | turn the camera |
//! | Left bumper (hold) | | left stick and triggers fly the camera |
//! | Right bumper (hold) | fly faster | move faster |
//! | A (bottom face button) | select at the crosshair | the same; on nothing, clear |
//! | X (left face button) | add or remove at the crosshair | the same |
//! | B (right face button) | | revert the move in progress, else clear |
//! | D-pad left / right | undo / redo | undo / redo |

use std::collections::HashMap;

use engine_backend::subsystems::render::{PadAction, PadInput};

/// A stick within this distance of its centre reads as centred: worn sticks
/// rest well away from it.
const STICK_DEAD_ZONE: f32 = 0.15;
/// A stick this far out reads as fully deflected; not every one reaches 1.
const STICK_FULL: f32 = 0.95;
/// Exponent of the move stick's response: finer control near the centre.
const MOVE_CURVE: f32 = 1.5;
/// Exponent of the look stick's response, for finer aiming at the crosshair.
const LOOK_CURVE: f32 = 2.0;
const TRIGGER_DEAD_ZONE: f32 = 0.08;
const TRIGGER_FULL: f32 = 0.95;
/// How far a stick or trigger must be pushed to take over from the keyboard:
/// well past the dead zone, so a drifting stick does not.
const WAKE_DEFLECTION: f32 = 0.35;

/// An analog axis of a controller. Stick `Y` is positive away from the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    LeftX,
    LeftY,
    RightX,
    RightY,
    LeftTrigger,
    RightTrigger,
}

/// A button, named by position as on an Xbox pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    A,
    B,
    X,
    DpadLeft,
    DpadRight,
    LeftBumper,
    RightBumper,
    /// Any other: it has no function here, and still says the controller is
    /// in use.
    Other,
}

/// One change a controller reported.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DeviceEvent {
    Axis(Axis, f32),
    Button(Button, bool),
    Disconnected,
}

/// Whether the viewport takes the controller now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gate {
    /// The viewport is on screen in the focused window, and no game is
    /// playing in it.
    pub enabled: bool,
    /// It may select and move objects: no other tool mode owns the viewport.
    pub edit: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct Device {
    left: [f32; 2],
    right: [f32; 2],
    left_trigger: f32,
    right_trigger: f32,
    left_bumper: bool,
    right_bumper: bool,
}

impl Device {
    fn set(&mut self, axis: Axis, value: f32) {
        let value = if value.is_finite() { value } else { 0.0 };
        match axis {
            Axis::LeftX => self.left[0] = value,
            Axis::LeftY => self.left[1] = value,
            Axis::RightX => self.right[0] = value,
            Axis::RightY => self.right[1] = value,
            Axis::LeftTrigger => self.left_trigger = value,
            Axis::RightTrigger => self.right_trigger = value,
        }
    }

    /// How far the control `axis` belongs to is pushed.
    fn deflection(&self, axis: Axis) -> f32 {
        let length = |[x, y]: [f32; 2]| x.hypot(y);
        match axis {
            Axis::LeftX | Axis::LeftY => length(self.left),
            Axis::RightX | Axis::RightY => length(self.right),
            Axis::LeftTrigger => self.left_trigger,
            Axis::RightTrigger => self.right_trigger,
        }
    }
}

/// A stick with a round dead zone: the direction is kept, and the length is
/// rescaled from the dead zone's edge, then curved.
fn shape_stick([x, y]: [f32; 2], curve: f32) -> [f32; 2] {
    let length = x.hypot(y);
    if length <= STICK_DEAD_ZONE {
        return [0.0; 2];
    }
    let travel = ((length - STICK_DEAD_ZONE) / (STICK_FULL - STICK_DEAD_ZONE)).min(1.0);
    let scale = travel.powf(curve) / length;
    [x * scale, y * scale]
}

fn shape_trigger(value: f32) -> f32 {
    ((value - TRIGGER_DEAD_ZONE) / (TRIGGER_FULL - TRIGGER_DEAD_ZONE))
        .clamp(0.0, 1.0)
        .powf(MOVE_CURVE)
}

/// Follows the controllers' reports. The one last used drives the viewport,
/// so a second pad lying on the desk does not fight it.
#[derive(Debug, Default)]
pub struct Mapper {
    devices: HashMap<usize, Device>,
    driver: Option<usize>,
    /// The controller is the input in use: since it was last touched, the
    /// keyboard has not been.
    in_use: bool,
    presses: Vec<PadAction>,
}

impl Mapper {
    pub fn event(&mut self, device: usize, event: DeviceEvent) {
        if event == DeviceEvent::Disconnected {
            self.devices.remove(&device);
            if self.driver == Some(device) {
                self.driver = None;
            }
            return;
        }
        let state = self.devices.entry(device).or_default();
        match event {
            DeviceEvent::Axis(axis, value) => {
                let before = state.deflection(axis);
                state.set(axis, value);
                if before <= WAKE_DEFLECTION && state.deflection(axis) > WAKE_DEFLECTION {
                    self.driver = Some(device);
                    self.in_use = true;
                }
            }
            DeviceEvent::Button(button, down) => {
                match button {
                    Button::LeftBumper => state.left_bumper = down,
                    Button::RightBumper => state.right_bumper = down,
                    _ => {}
                }
                if !down {
                    return;
                }
                self.driver = Some(device);
                // The press that takes over from the keyboard only brings up
                // the crosshair: there was nothing to aim with yet.
                if std::mem::replace(&mut self.in_use, true) {
                    self.presses.extend(match button {
                        Button::A => Some(PadAction::Select),
                        Button::X => Some(PadAction::ToggleSelect),
                        Button::B => Some(PadAction::Back),
                        Button::DpadLeft => Some(PadAction::Undo),
                        Button::DpadRight => Some(PadAction::Redo),
                        _ => None,
                    });
                }
            }
            DeviceEvent::Disconnected => {}
        }
    }

    /// A key was pressed: the keyboard is in use until the controller is
    /// touched again. A stick already held does not count as that.
    pub fn keyboard_used(&mut self) {
        self.in_use = false;
        self.presses.clear();
    }

    /// Whether the crosshair is shown under `gate`.
    pub fn shows_crosshair(&self, gate: Gate) -> bool {
        gate.enabled && self.in_use && self.driver.is_some()
    }

    /// What the controller asks of the viewport now, and the button actions
    /// since the last call (dropped when the gate does not take them).
    pub fn poll(&mut self, gate: Gate) -> (PadInput, Vec<PadAction>) {
        let mut presses = std::mem::take(&mut self.presses);
        let driver = self.driver.and_then(|id| self.devices.get(&id));
        let Some(device) = driver.filter(|_| self.shows_crosshair(gate)) else {
            return (PadInput::default(), Vec::new());
        };
        if !gate.edit {
            // Undo and redo work whatever tool mode owns the viewport, as
            // their keys do.
            presses.retain(|action| matches!(action, PadAction::Undo | PadAction::Redo));
        }
        let input = PadInput {
            engaged: true,
            move_stick: shape_stick(device.left, MOVE_CURVE),
            vertical: shape_trigger(device.right_trigger) - shape_trigger(device.left_trigger),
            look: shape_stick(device.right, LOOK_CURVE),
            boost: device.right_bumper,
            fly_camera: device.left_bumper,
            edit: gate.edit,
        };
        (input, presses)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: Gate = Gate {
        enabled: true,
        edit: true,
    };

    fn press(mapper: &mut Mapper, button: Button) {
        mapper.event(0, DeviceEvent::Button(button, true));
        mapper.event(0, DeviceEvent::Button(button, false));
    }

    fn push_left(mapper: &mut Mapper, x: f32, y: f32) {
        mapper.event(0, DeviceEvent::Axis(Axis::LeftX, x));
        mapper.event(0, DeviceEvent::Axis(Axis::LeftY, y));
    }

    #[test]
    fn the_dead_zone_is_round_and_rescaled() {
        assert_eq!(shape_stick([0.1, 0.1], 1.0), [0.0; 2]);
        // Just past its edge starts from nothing, not from the edge's value.
        assert!(shape_stick([STICK_DEAD_ZONE + 0.001, 0.0], 1.0)[0] < 0.01);
        assert_eq!(shape_stick([1.0, 0.0], MOVE_CURVE), [1.0, 0.0]);
        // A corner of a square stick gate is no faster than straight ahead.
        let [x, y] = shape_stick([1.0, 1.0], MOVE_CURVE);
        assert!((x.hypot(y) - 1.0).abs() < 1e-6 && (x - y).abs() < 1e-6);
        // An axis off centre within the zone does not bend a push.
        assert_eq!(shape_stick([0.0, 1.0], LOOK_CURVE)[0], 0.0);
    }

    #[test]
    fn triggers_oppose_each_other() {
        let mut mapper = Mapper::default();
        mapper.event(0, DeviceEvent::Axis(Axis::RightTrigger, 1.0));
        assert_eq!(mapper.poll(ON).0.vertical, 1.0);
        mapper.event(0, DeviceEvent::Axis(Axis::LeftTrigger, 1.0));
        assert_eq!(mapper.poll(ON).0.vertical, 0.0);
        mapper.event(0, DeviceEvent::Axis(Axis::RightTrigger, 0.05));
        assert_eq!(mapper.poll(ON).0.vertical, -1.0);
    }

    #[test]
    fn the_keyboard_hides_the_crosshair_until_the_controller_is_touched_again() {
        let mut mapper = Mapper::default();
        assert!(!mapper.shows_crosshair(ON));
        push_left(&mut mapper, 0.0, 0.9);
        assert!(mapper.shows_crosshair(ON));

        mapper.keyboard_used();
        assert!(!mapper.shows_crosshair(ON));
        assert_eq!(mapper.poll(ON).0, PadInput::default());
        // The stick still held, wobbling, does not take over again.
        push_left(&mut mapper, 0.1, 0.85);
        assert!(!mapper.shows_crosshair(ON));
        // Released and pushed again does.
        push_left(&mut mapper, 0.0, 0.0);
        push_left(&mut mapper, 0.0, 0.9);
        assert!(mapper.shows_crosshair(ON));
    }

    #[test]
    fn a_drifting_stick_does_not_take_over() {
        let mut mapper = Mapper::default();
        push_left(&mut mapper, 0.25, 0.0);
        assert!(!mapper.shows_crosshair(ON));
    }

    #[test]
    fn the_press_that_wakes_the_controller_selects_nothing() {
        let mut mapper = Mapper::default();
        press(&mut mapper, Button::A);
        assert!(mapper.shows_crosshair(ON));
        assert!(mapper.poll(ON).1.is_empty());
        press(&mut mapper, Button::A);
        press(&mut mapper, Button::X);
        press(&mut mapper, Button::B);
        assert_eq!(
            mapper.poll(ON).1,
            [PadAction::Select, PadAction::ToggleSelect, PadAction::Back]
        );
        assert!(mapper.poll(ON).1.is_empty(), "each press acts once");
    }

    #[test]
    fn the_pad_arrows_undo_and_redo_even_in_another_tool_mode() {
        let mut mapper = Mapper::default();
        press(&mut mapper, Button::Other);
        press(&mut mapper, Button::DpadLeft);
        press(&mut mapper, Button::A);
        press(&mut mapper, Button::DpadRight);
        let other_tool = Gate {
            enabled: true,
            edit: false,
        };
        assert_eq!(
            mapper.poll(other_tool).1,
            [PadAction::Undo, PadAction::Redo]
        );
    }

    #[test]
    fn bumpers_are_held_modifiers() {
        let mut mapper = Mapper::default();
        mapper.event(0, DeviceEvent::Button(Button::LeftBumper, true));
        mapper.event(0, DeviceEvent::Button(Button::RightBumper, true));
        let input = mapper.poll(ON).0;
        assert!(input.fly_camera && input.boost);
        mapper.event(0, DeviceEvent::Button(Button::LeftBumper, false));
        let input = mapper.poll(ON).0;
        assert!(!input.fly_camera && input.boost);
    }

    #[test]
    fn a_closed_gate_gives_neutral_input_and_forgets_presses() {
        let mut mapper = Mapper::default();
        push_left(&mut mapper, 1.0, 0.0);
        press(&mut mapper, Button::A);
        let (input, presses) = mapper.poll(Gate::default());
        assert_eq!(input, PadInput::default());
        assert!(presses.is_empty() && mapper.poll(ON).1.is_empty());

        // Another tool mode keeps the camera and takes the selection away.
        press(&mut mapper, Button::A);
        let (input, presses) = mapper.poll(Gate {
            enabled: true,
            edit: false,
        });
        assert!(input.engaged && !input.edit && presses.is_empty());
    }

    #[test]
    fn the_last_used_pad_drives_and_unplugging_it_lets_go() {
        let mut mapper = Mapper::default();
        push_left(&mut mapper, 1.0, 0.0);
        mapper.event(1, DeviceEvent::Axis(Axis::LeftY, 0.2));
        assert!(
            mapper.poll(ON).0.move_stick[0] > 0.9,
            "a resting pad is ignored"
        );
        mapper.event(1, DeviceEvent::Axis(Axis::LeftY, -1.0));
        assert!(mapper.poll(ON).0.move_stick[1] < -0.9);
        mapper.event(1, DeviceEvent::Disconnected);
        assert_eq!(mapper.poll(ON).0, PadInput::default());
        assert!(!mapper.shows_crosshair(ON));
    }
}

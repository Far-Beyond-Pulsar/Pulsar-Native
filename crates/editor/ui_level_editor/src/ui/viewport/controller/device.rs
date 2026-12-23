//! Reading the controllers with gilrs, as the input plugin does in a game
//! (the editor does not depend on the plugin).

use gilrs::{EventType, Gilrs, GilrsBuilder};

use super::mapping::{Axis, Button, DeviceEvent};

pub(super) struct Controllers {
    gilrs: Gilrs,
}

fn axis(axis: gilrs::Axis) -> Option<Axis> {
    Some(match axis {
        gilrs::Axis::LeftStickX => Axis::LeftX,
        gilrs::Axis::LeftStickY => Axis::LeftY,
        gilrs::Axis::RightStickX => Axis::RightX,
        gilrs::Axis::RightStickY => Axis::RightY,
        _ => return None,
    })
}

/// gilrs's `LeftTrigger` is the bumper; `LeftTrigger2` the analog trigger.
fn button(button: gilrs::Button) -> Button {
    match button {
        gilrs::Button::South => Button::A,
        gilrs::Button::East => Button::B,
        gilrs::Button::West => Button::X,
        gilrs::Button::DPadLeft => Button::DpadLeft,
        gilrs::Button::DPadRight => Button::DpadRight,
        gilrs::Button::LeftTrigger => Button::LeftBumper,
        gilrs::Button::RightTrigger => Button::RightBumper,
        _ => Button::Other,
    }
}

fn trigger(button: gilrs::Button) -> Option<Axis> {
    Some(match button {
        gilrs::Button::LeftTrigger2 => Axis::LeftTrigger,
        gilrs::Button::RightTrigger2 => Axis::RightTrigger,
        _ => return None,
    })
}

/// What one gilrs report means here.
fn translate(event: &EventType) -> Option<DeviceEvent> {
    Some(match *event {
        EventType::AxisChanged(a, value, _) => DeviceEvent::Axis(axis(a)?, value),
        // A trigger reports how far it is pulled as a button's value.
        EventType::ButtonChanged(b, value, _) => DeviceEvent::Axis(trigger(b)?, value),
        EventType::ButtonPressed(b, _) if trigger(b).is_none() => {
            DeviceEvent::Button(button(b), true)
        }
        EventType::ButtonReleased(b, _) if trigger(b).is_none() => {
            DeviceEvent::Button(button(b), false)
        }
        EventType::Disconnected => DeviceEvent::Disconnected,
        _ => return None,
    })
}

impl Controllers {
    /// `None` when the system's controller support cannot start.
    pub fn open() -> Option<Self> {
        // Without force feedback: we play no effect, and its thread goes on
        // for the rest of the process once started, for every `Gilrs` made.
        let gilrs = match GilrsBuilder::new().with_force_feedback(false).build() {
            Ok(gilrs) | Err(gilrs::Error::NotImplemented(gilrs)) => gilrs,
            Err(error) => {
                tracing::warn!(%error, "controllers are unavailable in the viewport");
                return None;
            }
        };
        Some(Self { gilrs })
    }

    /// Hand every report since the last call to `sink`, with its pad's id.
    pub fn drain(&mut self, mut sink: impl FnMut(usize, DeviceEvent)) {
        while let Some(report) = self.gilrs.next_event() {
            if let Some(event) = translate(&report.event) {
                sink(report.id.into(), event);
            }
        }
    }

    pub fn any_connected(&self) -> bool {
        self.gilrs.gamepads().next().is_some()
    }
}

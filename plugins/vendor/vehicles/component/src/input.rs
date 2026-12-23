//! The player's hands and feet. Input's actions, as the mapping this plugin
//! ships names them, reach the vehicle whose object has a Player Input
//! component with that mapping; keys and pads are input's to read.

use std::sync::Arc;

use parking_lot::Mutex;
use pulsar_events::gamma::{
    Channel, DynValue, EventDescriptor, FieldType, SubscribeOptions, SyncSubscription,
};
use pulsar_events::{EventCategory, EventHub};
use pulsar_scenedb::Entity;

use crate::component::VehicleComponent;

/// The mapping to choose in a Player Input component.
pub const MAPPING: &str = "plugins/Vehicles/input/mappings/IMC_Vehicle.inputmap";

/// Slower than this, m/s, the brake pedal of a standing automatic is the
/// throttle backwards.
const REVERSES_BELOW: f32 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Throttle,
    Brake,
    Steer,
    Handbrake,
    ShiftUp,
    ShiftDown,
    Reset,
}

const ACTIONS: [(&str, Action); 7] = [
    ("IA_VehicleThrottle", Action::Throttle),
    ("IA_VehicleBrake", Action::Brake),
    ("IA_VehicleSteer", Action::Steer),
    ("IA_VehicleHandbrake", Action::Handbrake),
    ("IA_VehicleShiftUp", Action::ShiftUp),
    ("IA_VehicleShiftDown", Action::ShiftDown),
    ("IA_VehicleReset", Action::Reset),
];

/// What the actions said since they were last asked.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Heard {
    throttle: f32,
    brake: f32,
    /// One of the pedals moved.
    pedals: bool,
    steer: Option<f32>,
    handbrake: Option<f32>,
    shift: i32,
    reset: bool,
}

impl Heard {
    fn hear(&mut self, action: Action, value: f32) {
        match action {
            Action::Throttle => (self.throttle, self.pedals) = (value, true),
            Action::Brake => (self.brake, self.pedals) = (value, true),
            Action::Steer => self.steer = Some(value),
            Action::Handbrake => self.handbrake = Some(value),
            Action::ShiftUp => self.shift += i32::from(value > 0.0),
            Action::ShiftDown => self.shift -= i32::from(value > 0.0),
            Action::Reset => self.reset |= value > 0.0,
        }
    }
}

/// Listens to the actions of one object. Without them it says nothing, and a
/// script's inputs stay as they are.
pub struct Player {
    heard: Arc<Mutex<Heard>>,
    _listening: Vec<SyncSubscription>,
}

/// What input calls the event of `action` in `phase`; it registers the same
/// one when a mapping comes into use, which may be after this.
fn event(action: &str, phase: &str) -> Option<EventDescriptor> {
    let fields = ["entity", "value", "x", "y", "z", "elapsed", "triggered_for"].map(|field| {
        let ty = if field == "entity" {
            FieldType::U64
        } else {
            FieldType::F64
        };
        (field, ty)
    });
    EventDescriptor::dynamic_in("input", format!("{action}.{phase}"), fields).ok()
}

impl Player {
    pub fn new(hub: &EventHub, object: Entity) -> Self {
        let heard = Arc::new(Mutex::new(Heard::default()));
        let mut listening = Vec::new();
        for (name, action) in ACTIONS {
            for phase in ["triggered", "completed", "canceled"] {
                let Some(event) = event(name, phase) else {
                    continue;
                };
                let id = match hub.register(event, EventCategory::Input) {
                    Ok(id) => id,
                    Err(error) => {
                        tracing::warn!(action = name, %error, "a vehicle cannot hear an action");
                        continue;
                    }
                };
                let heard = heard.clone();
                let held = phase == "triggered";
                let channel = SubscribeOptions::channel(Channel::Entity(object.bits()));
                let listener = hub.bus().subscribe_dyn(id, channel, move |event| {
                    let value = match event.fields.get(2) {
                        Some(DynValue::F64(x)) if held => *x as f32,
                        _ => 0.0,
                    };
                    heard.lock().hear(action, value);
                });
                listening.push(listener);
            }
        }
        Self {
            heard,
            _listening: listening,
        }
    }

    /// Set what the player does on `vehicle`. Whether it asked to be put back
    /// on its wheels.
    pub fn drive(&self, vehicle: &mut VehicleComponent) -> bool {
        let now = {
            let mut heard = self.heard.lock();
            let now = *heard;
            *heard = Heard {
                throttle: now.throttle,
                brake: now.brake,
                // A held pedal means something else once the car stands.
                pedals: now.throttle != 0.0 || now.brake != 0.0,
                ..Heard::default()
            };
            now
        };
        if now.pedals {
            let backs_up = vehicle.automatic
                && now.throttle == 0.0
                && now.brake > 0.0
                && vehicle.forward_speed < REVERSES_BELOW;
            (vehicle.throttle, vehicle.brake) = if backs_up {
                (-now.brake, 0.0)
            } else {
                (now.throttle, now.brake)
            };
        }
        if let Some(steer) = now.steer {
            vehicle.steer = steer;
        }
        if let Some(handbrake) = now.handbrake {
            vehicle.handbrake = handbrake;
        }
        if now.shift != 0 {
            vehicle.shift(now.shift);
        }
        now.reset
    }

    pub fn is_quiet(&self) -> bool {
        *self.heard.lock() == Heard::default()
    }
}

#[cfg(test)]
mod tests {
    use pulsar_events::FlushPoint;

    use super::*;

    #[test]
    fn a_player_drives_brakes_and_backs_up() {
        let hub = EventHub::new();
        let object = Entity::from_bits(7);
        let player = Player::new(&hub, object);
        let mut car = VehicleComponent {
            throttle: 0.3,
            ..VehicleComponent::default()
        };
        let say = |of: Entity, action: &str, phase: &str, x: f64| {
            let mut fields = vec![DynValue::F64(x); 7];
            fields[0] = DynValue::U64(of.bits());
            let name = format!("input::{action}.{phase}");
            hub.publish_named(Channel::Entity(of.bits()), &name, fields)
                .unwrap();
            hub.flush(FlushPoint::AfterSystems);
        };

        say(Entity::from_bits(8), "IA_VehicleThrottle", "triggered", 1.0);
        assert!(player.is_quiet(), "someone else's");
        player.drive(&mut car);
        assert_eq!(car.throttle, 0.3, "the script's");

        say(object, "IA_VehicleBrake", "triggered", 0.5);
        car.forward_speed = 10.0;
        player.drive(&mut car);
        assert_eq!((car.throttle, car.brake), (0.0, 0.5));
        car.forward_speed = 0.1;
        player.drive(&mut car);
        assert_eq!((car.throttle, car.brake), (-0.5, 0.0), "it stands now");
        say(object, "IA_VehicleBrake", "completed", 0.0);
        player.drive(&mut car);
        assert_eq!((car.throttle, car.brake), (0.0, 0.0));
        assert!(player.is_quiet());

        say(object, "IA_VehicleShiftUp", "triggered", 1.0);
        player.drive(&mut car);
        assert!(!car.automatic);
        assert_eq!(car.wish().gear, Some(1));
    }
}

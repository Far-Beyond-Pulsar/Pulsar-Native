//! What happens to a vehicle: noticed in the simulation's steps, told to
//! scripts on the object's channel.

use pulsar_events::gamma::{Channel, DynValue, EventDescriptor, FieldType};
use pulsar_events::{EventCategory, EventHub};
use pulsar_scenedb::Entity;
use pulsar_world_registry::ComponentEventRegistration;
use pulsar_world_registry::pulsar_script_vm::{EventDecl, EventField, Type};
use vehicles_sim::StepOutput;
use vehicles_sim::state::EngineMode;

use crate::component::VEHICLE_CLASS_NAME;

const NAMESPACE: &str = "vehicles";

/// One of the component's events: its name and fields.
struct Event {
    name: &'static str,
    fields: &'static [(&'static str, FieldType)],
}

const GEAR_CHANGED: Event = Event {
    name: "VehicleComponent.gear_changed",
    fields: &[("gear", FieldType::I64)],
};
const ENGINE_STARTED: Event = Event {
    name: "VehicleComponent.engine_started",
    fields: &[],
};
const ENGINE_STALLED: Event = Event {
    name: "VehicleComponent.engine_stalled",
    fields: &[],
};
const WHEEL_LANDED: Event = Event {
    name: "VehicleComponent.wheel_landed",
    fields: &[("wheel", FieldType::I64), ("speed", FieldType::F64)],
};
const WHEEL_LEFT_GROUND: Event = Event {
    name: "VehicleComponent.wheel_left_ground",
    fields: &[("wheel", FieldType::I64)],
};
const SKID_STARTED: Event = Event {
    name: "VehicleComponent.skid_started",
    fields: &[("wheel", FieldType::I64)],
};
const SKID_ENDED: Event = Event {
    name: "VehicleComponent.skid_ended",
    fields: &[("wheel", FieldType::I64)],
};

const EVENTS: [&Event; 7] = [
    &GEAR_CHANGED,
    &ENGINE_STARTED,
    &ENGINE_STALLED,
    &WHEEL_LANDED,
    &WHEEL_LEFT_GROUND,
    &SKID_STARTED,
    &SKID_ENDED,
];

impl Event {
    fn qualified(&self) -> String {
        format!("{NAMESPACE}::{}", self.name)
    }

    fn descriptor(&self) -> EventDescriptor {
        EventDescriptor::dynamic_in(NAMESPACE, self.name, self.fields.iter().cloned())
            .expect("`vehicles` is not a reserved namespace")
    }

    fn declaration(&self) -> EventDecl {
        let field = |(name, ty): &(&'static str, FieldType)| {
            let ty = match ty {
                FieldType::F64 => Type::Float,
                _ => Type::Int,
            };
            EventField::new(*name, ty)
        };
        EventDecl {
            name: self.qualified(),
            fields: self.fields.iter().map(field).collect(),
        }
    }
}

macro_rules! offer {
    ($($event:ident),* $(,)?) => {$(
        pulsar_world_registry::inventory::submit! {
            ComponentEventRegistration {
                class_name: VEHICLE_CLASS_NAME,
                descriptor: || $event.descriptor(),
                declaration: || $event.declaration(),
            }
        }
    )*};
}

offer!(
    GEAR_CHANGED,
    ENGINE_STARTED,
    ENGINE_STALLED,
    WHEEL_LANDED,
    WHEEL_LEFT_GROUND,
    SKID_STARTED,
    SKID_ENDED,
);

/// Make the events known, so a script can listen before the first happens.
pub fn register(hub: &EventHub) {
    for event in EVENTS {
        if let Err(error) = hub.register(event.descriptor(), EventCategory::Physics) {
            tracing::warn!(event = event.name, %error, "a vehicle event could not be registered");
        }
    }
}

/// Something that happened in a step. Wheels by their number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Happening {
    GearChanged(i8),
    EngineStarted,
    EngineStalled,
    /// And how fast its spring was pushed in, m/s.
    Landed(u16, f32),
    LeftGround(u16),
    SkidStarted(u16),
    SkidEnded(u16),
}

/// Tell the scripts of `object`.
pub fn publish(hub: &EventHub, object: Entity, happening: Happening) {
    let wheel = |wheel: u16| DynValue::I64(i64::from(wheel));
    let (event, fields) = match happening {
        Happening::GearChanged(gear) => (&GEAR_CHANGED, vec![DynValue::I64(i64::from(gear))]),
        Happening::EngineStarted => (&ENGINE_STARTED, vec![]),
        Happening::EngineStalled => (&ENGINE_STALLED, vec![]),
        Happening::Landed(at, speed) => (
            &WHEEL_LANDED,
            vec![wheel(at), DynValue::F64(f64::from(speed))],
        ),
        Happening::LeftGround(at) => (&WHEEL_LEFT_GROUND, vec![wheel(at)]),
        Happening::SkidStarted(at) => (&SKID_STARTED, vec![wheel(at)]),
        Happening::SkidEnded(at) => (&SKID_ENDED, vec![wheel(at)]),
    };
    let channel = Channel::Entity(object.bits());
    if let Err(error) = hub.publish_named(channel, &event.qualified(), fields) {
        tracing::warn!(event = event.name, %error, "a vehicle event was refused");
    }
}

/// A wheel is in the air once it was off the ground this long, seconds: over
/// every stone it loses touch for a step or two.
const AIRBORNE_AFTER: f32 = 0.1;

/// A tire skids from this fast over the ground, m/s, until it is back under
/// the other: between them nothing is said, so no tire flickers.
const SKIDS_FROM: f32 = 2.0;
const SKIDS_UNTIL: f32 = 1.0;

#[derive(Clone, Copy, Debug, Default)]
struct WheelWatch {
    /// It has stood on something: a vehicle put into the air has not left the
    /// ground, nor landed when it first comes down.
    stood: bool,
    airborne: bool,
    off_for: f32,
    skidding: bool,
}

/// Compares each step to the one before. What it remembers is only for
/// telling: it never changes how a vehicle drives.
#[derive(Clone, Debug)]
pub struct Watch {
    gear: Option<i8>,
    engine: EngineMode,
    wheels: Vec<WheelWatch>,
}

impl Watch {
    /// For a vehicle that begins in `gear` with its engine in `engine`.
    pub fn new(wheels: usize, engine: EngineMode, gear: i8) -> Self {
        Self {
            gear: Some(gear),
            engine,
            wheels: vec![WheelWatch::default(); wheels],
        }
    }

    pub fn step(&mut self, output: &StepOutput, seconds: f32, mut tell: impl FnMut(Happening)) {
        let readout = &output.readout;
        // Told when the gear is in, not when the lever moves.
        if !readout.shifting && self.gear != Some(readout.gear) {
            self.gear = Some(readout.gear);
            tell(Happening::GearChanged(readout.gear));
        }
        if self.engine != readout.engine {
            self.engine = readout.engine;
            match readout.engine {
                EngineMode::Running => tell(Happening::EngineStarted),
                EngineMode::Stalled => tell(Happening::EngineStalled),
                EngineMode::Off => {}
            }
        }
        for (index, (watch, wheel)) in self.wheels.iter_mut().zip(&output.readouts).enumerate() {
            let index = index as u16;
            if wheel.on_ground {
                if std::mem::take(&mut watch.airborne) {
                    tell(Happening::Landed(index, wheel.compression_speed.max(0.0)));
                }
                (watch.stood, watch.off_for) = (true, 0.0);
            } else {
                watch.off_for += seconds;
                if watch.stood && !watch.airborne && watch.off_for >= AIRBORNE_AFTER {
                    watch.airborne = true;
                    tell(Happening::LeftGround(index));
                }
            }
            let skid = if wheel.on_ground {
                wheel.skid_speed.abs()
            } else {
                0.0
            };
            if !watch.skidding && skid > SKIDS_FROM {
                watch.skidding = true;
                tell(Happening::SkidStarted(index));
            } else if watch.skidding && skid < SKIDS_UNTIL {
                watch.skidding = false;
                tell(Happening::SkidEnded(index));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use vehicles_sim::WheelReadout;

    use super::*;

    fn told(watch: &mut Watch, wheel: WheelReadout, steps: usize) -> Vec<Happening> {
        let output = StepOutput {
            readouts: vec![wheel],
            ..StepOutput::default()
        };
        let mut told = Vec::new();
        for _ in 0..steps {
            watch.step(&output, 1.0 / 60.0, |happening| told.push(happening));
        }
        told
    }

    #[test]
    fn a_wheel_flies_and_lands_once() {
        let mut watch = Watch::new(1, EngineMode::Off, 0);
        let air = WheelReadout::default();
        let ground = WheelReadout {
            on_ground: true,
            compression_speed: 1.5,
            ..air
        };
        assert_eq!(told(&mut watch, air, 60), [], "it was put there");
        assert_eq!(told(&mut watch, ground, 5), []);
        assert_eq!(told(&mut watch, air, 3), [], "a stone");
        assert_eq!(told(&mut watch, ground, 5), []);
        assert_eq!(told(&mut watch, air, 60), [Happening::LeftGround(0)]);
        assert_eq!(told(&mut watch, ground, 5), [Happening::Landed(0, 1.5)]);
    }

    #[test]
    fn a_skid_does_not_flicker() {
        let mut watch = Watch::new(1, EngineMode::Off, 0);
        let at = |skid_speed| WheelReadout {
            on_ground: true,
            skid_speed,
            ..WheelReadout::default()
        };
        assert_eq!(told(&mut watch, at(1.5), 3), []);
        assert_eq!(told(&mut watch, at(2.5), 3), [Happening::SkidStarted(0)]);
        assert_eq!(told(&mut watch, at(1.5), 3), []);
        assert_eq!(told(&mut watch, at(0.5), 3), [Happening::SkidEnded(0)]);
    }
}

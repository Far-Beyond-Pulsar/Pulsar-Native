//! What a level holds: the vehicle component and the optional one that names
//! a wheel.

use std::sync::Arc;

use engine_class_derive::{engine_class, world_component};
use glam::{DVec3, Vec3};
use pulsar_reflection::Reflectable;
use pulsar_scene_model::attachments::{self, ComponentInstanceId};
use pulsar_scene_model::hierarchy_transform::{set_world_transform, world_transform_of};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::set_component_property;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use vehicles_sim::{VehicleState, WheelReadout};

use crate::driver::Link;
use crate::session;
use crate::wish::Wish;

/// The class name scripts and level files use.
pub const VEHICLE_CLASS_NAME: &str = "VehicleComponent";
pub const WHEEL_CLASS_NAME: &str = "VehicleWheelComponent";
pub(crate) const BODY_CLASS_NAME: &str = "RigidBodyComponent";

/// The classes a vehicle is built from, placed with it, each its own plugin's:
/// the body physics moves, the mesh that shows it, the source its engine is
/// heard from and the player's input.
pub const MEMBERS: &[&str] = &[
    BODY_CLASS_NAME,
    "StaticMeshComponent",
    "AudioSourceComponent",
    "PlayerInputComponent",
];

pulsar_world_registry::asset_path_type! {
    /// A vehicle file.
    pub VehicleFilePath, empty = "No vehicle", extensions = ["vehicle"]
}

pulsar_world_registry::asset_path_type! {
    /// An engine file.
    pub EngineFilePath, empty = "The vehicle's own", extensions = ["vengine"]
}

pulsar_world_registry::asset_path_type! {
    /// A wheel file.
    pub WheelFilePath, empty = "The vehicle's own", extensions = ["vwheel"]
}

/// How closely a vehicle is simulated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Reflectable)]
pub enum SimulationDetail {
    /// As its files say.
    #[default]
    Full,
    /// Wheels feel the ground with a line each. For traffic: much cheaper, and
    /// kerbs are jumped instead of climbed.
    Simple,
}

/// Drives its object's body on wheels, as its vehicle file says.
#[engine_class(category = "Gameplay", clone, debug, serialize, deserialize)]
#[category("Vehicle", category_color = "#E0A03A")]
#[category("Driving", category_color = "#5AA9E6")]
#[category("Readouts", category_color = "#8D99AE", default_collapsed = true)]
#[serde(default)]
pub struct VehicleComponent {
    /// The vehicle: its axles, wheels, engine and handling.
    #[property(category = "Vehicle")]
    pub vehicle_asset: VehicleFilePath,
    /// Another engine than the vehicle's.
    #[property(category = "Vehicle")]
    pub engine_asset: EngineFilePath,
    /// Other wheels than the vehicle's, on every axle.
    #[property(category = "Vehicle")]
    pub wheel_asset: WheelFilePath,
    #[property(category = "Vehicle")]
    pub simulation_detail: SimulationDetail,

    /// 0 to 1. With `automatic`, below 0 drives backwards: the vehicle brakes
    /// until it stands, then reverses.
    #[property(min = -1.0, max = 1.0, step = 0.01, category = "Driving")]
    pub throttle: f32,
    #[property(min = 0.0, max = 1.0, step = 0.01, category = "Driving")]
    pub brake: f32,
    /// -1 is left, 1 is right.
    #[property(min = -1.0, max = 1.0, step = 0.01, category = "Driving")]
    pub steer: f32,
    /// Holds a parked vehicle on a slope.
    #[property(min = 0.0, max = 1.0, step = 0.01, category = "Driving")]
    pub handbrake: f32,
    /// The clutch pedal, for an engine whose file leaves it to the driver.
    #[property(min = 0.0, max = 1.0, step = 0.01, category = "Driving")]
    pub clutch: f32,
    /// The gearbox picks the gear. Asking for a gear turns it off.
    #[property(category = "Driving")]
    pub automatic: bool,
    /// The key. An engine that stalled starts when it is turned off and on,
    /// with `automatic` also by the throttle.
    #[property(category = "Driving")]
    pub engine_on: bool,

    /// m/s, whichever way it moves. Like all readouts, kept current in play;
    /// writing it does nothing.
    #[serde(skip)]
    #[property(category = "Readouts")]
    pub speed: f32,
    /// m/s; negative backwards.
    #[serde(skip)]
    #[property(category = "Readouts")]
    pub forward_speed: f32,
    #[serde(skip)]
    #[property(category = "Readouts")]
    pub rpm: f32,
    /// 0 is neutral, -1 the first reverse gear.
    #[serde(skip)]
    #[property(category = "Readouts")]
    pub gear: i32,
    #[serde(skip)]
    #[property(category = "Readouts")]
    pub is_shifting: bool,
    #[serde(skip)]
    #[property(category = "Readouts")]
    pub grounded_wheels: i32,
    /// Forwards, in g.
    #[serde(skip)]
    #[property(category = "Readouts")]
    pub longitudinal_g: f32,
    /// To the right, in g.
    #[serde(skip)]
    #[property(category = "Readouts")]
    pub lateral_g: f32,

    /// What a saved game goes on from.
    #[serde(skip_serializing_if = "Kept::is_empty")]
    pub kept: Kept,
}

impl Default for VehicleComponent {
    fn default() -> Self {
        Self {
            vehicle_asset: VehicleFilePath::default(),
            engine_asset: EngineFilePath::default(),
            wheel_asset: WheelFilePath::default(),
            simulation_detail: SimulationDetail::Full,
            throttle: 0.0,
            brake: 0.0,
            steer: 0.0,
            handbrake: 0.0,
            clutch: 0.0,
            automatic: true,
            engine_on: true,
            speed: 0.0,
            forward_speed: 0.0,
            rpm: 0.0,
            gear: 0,
            is_shifting: false,
            grounded_wheels: 0,
            longitudinal_g: 0.0,
            lateral_g: 0.0,
            kept: Kept::default(),
        }
    }
}

/// What play leaves on the component. Empty in a level that was not played.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    /// The simulation's.
    pub state: Option<VehicleState>,
    /// The gear asked for without `automatic`.
    pub gear: Option<i8>,
    /// By wheel: how the object that shows it is turned at rest, in the
    /// vehicle's axes. The object itself is saved as far as it has turned.
    pub rest: Vec<[f32; 4]>,
    /// Colliders made of the file's shapes.
    pub made: Vec<ComponentInstanceId>,
    /// The body was switched off until the files are read.
    pub held: bool,
}

/// [`Saved`], and the running simulation its state is read from when it is
/// saved. A copy has the state of that moment and runs nothing.
#[derive(Debug, Default)]
pub struct Kept {
    pub saved: Saved,
    pub live: Option<Arc<Link>>,
}

impl Kept {
    fn now(&self) -> Saved {
        let mut now = self.saved.clone();
        if let Some(live) = &self.live {
            now.state = Some(live.state());
        }
        now
    }

    fn is_empty(&self) -> bool {
        self.live.is_none() && self.saved == Saved::default()
    }
}

impl Clone for Kept {
    fn clone(&self) -> Self {
        Self {
            saved: self.now(),
            live: None,
        }
    }
}

impl Serialize for Kept {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.now().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Kept {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self {
            saved: Saved::deserialize(deserializer)?,
            live: None,
        })
    }
}

impl VehicleComponent {
    pub(crate) fn wish(&self) -> Wish {
        let tidy = |value: f32, low: f32| {
            if value.is_finite() {
                value.clamp(low, 1.0)
            } else {
                0.0
            }
        };
        Wish {
            throttle: tidy(self.throttle, -1.0),
            brake: tidy(self.brake, 0.0),
            steer: tidy(self.steer, -1.0),
            handbrake: tidy(self.handbrake, 0.0),
            clutch: tidy(self.clutch, 0.0),
            engine_on: self.engine_on,
            automatic: self.automatic,
            gear: self.kept.saved.gear,
        }
    }

    pub(crate) fn shift(&mut self, by: i32) {
        // From the gear asked for, so two quick presses are two gears; from
        // the one it is in after an automatic.
        let asked = self.kept.saved.gear.filter(|_| !self.automatic);
        self.ask_gear(asked.map_or(self.gear, i32::from) + by);
    }

    fn ask_gear(&mut self, gear: i32) {
        let drive = self
            .kept
            .live
            .as_ref()
            .and_then(|link| link.spec.drive.as_ref());
        let (back, up) = drive.map_or((i32::from(i8::MAX), i32::from(i8::MAX)), |drive| {
            let gears = [&drive.gearbox.reverse, &drive.gearbox.forward];
            let [back, up] = gears.map(|gears| gears.len().min(100) as i32);
            (back, up)
        });
        self.automatic = false;
        self.kept.saved.gear = Some(gear.clamp(-back, up) as i8);
    }

    fn wheel(&self, wheel: i32) -> Option<WheelReadout> {
        let wheel = usize::try_from(wheel).ok()?;
        let live = self.kept.live.as_ref()?;
        live.look(|shown| shown.wheels.get(wheel).copied())
    }
}

/// A `World` class; the plugin's root registers it.
#[world_component]
impl VehicleComponent {}

/// What scripts and NPCs drive with: the same inputs the player's actions set.
/// Wheels are numbered as in the vehicle's file, from 0.
#[pulsar_scenedb::component_methods]
impl VehicleComponent {
    /// Step on it: 0 to 1; below 0 backwards, with an automatic.
    #[reflect_method(category = "Vehicle|Drive")]
    fn set_throttle(&mut self, throttle: f32) {
        self.throttle = throttle;
    }

    #[reflect_method(category = "Vehicle|Drive")]
    fn set_brake(&mut self, brake: f32) {
        self.brake = brake;
    }

    /// -1 is left, 1 is right.
    #[reflect_method(category = "Vehicle|Drive")]
    fn set_steer(&mut self, steer: f32) {
        self.steer = steer;
    }

    #[reflect_method(category = "Vehicle|Drive")]
    fn set_handbrake(&mut self, handbrake: f32) {
        self.handbrake = handbrake;
    }

    /// Throttle, brake and steering at once.
    #[reflect_method(category = "Vehicle|Drive")]
    fn set_drive(&mut self, throttle: f32, brake: f32, steer: f32) {
        (self.throttle, self.brake, self.steer) = (throttle, brake, steer);
    }

    /// One gear up, and no longer automatic.
    #[reflect_method(category = "Vehicle|Drive")]
    fn shift_up(&mut self) {
        self.shift(1);
    }

    /// One gear down, and no longer automatic.
    #[reflect_method(category = "Vehicle|Drive")]
    fn shift_down(&mut self) {
        self.shift(-1);
    }

    /// 0 is neutral, -1 the first reverse gear. No longer automatic.
    #[reflect_method(category = "Vehicle|Drive")]
    fn set_gear(&mut self, gear: i32) {
        self.ask_gear(gear);
    }

    #[reflect_method(category = "Vehicle|Drive")]
    fn set_engine_on(&mut self, on: bool) {
        self.engine_on = on;
    }

    /// Put it back on its wheels where it is, standing still.
    #[world_method(category = "Vehicle|Drive")]
    fn reset_upright(world: &mut World, entity: Entity) -> Result<(), String> {
        set_upright(world, entity)
    }

    #[reflect_method(category = "Vehicle|Wheels")]
    fn wheel_count(&self) -> i32 {
        let live = self.kept.live.as_ref();
        live.map_or(0, |link| link.spec.wheels.len() as i32)
    }

    /// How much faster its tread is than the ground, as a share; -1 is locked.
    #[reflect_method(category = "Vehicle|Wheels")]
    fn wheel_slip(&self, wheel: i32) -> f32 {
        self.wheel(wheel).map_or(0.0, |wheel| wheel.slip)
    }

    /// What presses it on the ground, newtons.
    #[reflect_method(category = "Vehicle|Wheels")]
    fn wheel_load(&self, wheel: i32) -> f32 {
        self.wheel(wheel).map_or(0.0, |wheel| wheel.load)
    }

    /// The surface it stands on, as the ground's physics material names it;
    /// nothing in the air.
    #[reflect_method(category = "Vehicle|Wheels")]
    fn wheel_surface(&self, wheel: i32) -> String {
        let on = self.wheel(wheel).filter(|wheel| wheel.on_ground);
        let live = self.kept.live.as_ref().zip(on);
        live.map_or_else(String::new, |(link, wheel)| {
            link.spec.surfaces.name(wheel.surface).to_owned()
        })
    }

    #[reflect_method(category = "Vehicle|Wheels")]
    fn wheel_on_ground(&self, wheel: i32) -> bool {
        self.wheel(wheel).is_some_and(|wheel| wheel.on_ground)
    }

    /// Where it touches the ground, in the world; below its mount in the air.
    #[world_method(category = "Vehicle|Wheels")]
    fn wheel_contact_point(world: &World, entity: Entity, wheel: i32) -> Result<Vec3, String> {
        let (link, object) = running(world, entity)?;
        let index = usize::try_from(wheel).unwrap_or(usize::MAX);
        let Some(spec) = link.spec.wheels.get(index) else {
            return Err(format!("there is no wheel {wheel}"));
        };
        let touches = link.look(|shown| shown.contacts[index]);
        let below = spec.mount - spec.suspension.up * spec.radius;
        Ok(touches.map_or_else(|| place(world, object, below), |at| at.as_vec3()))
    }

    /// How fast its tread turns, m/s; negative backwards.
    #[reflect_method(category = "Vehicle|Wheels")]
    fn wheel_speed(&self, wheel: i32) -> f32 {
        let spec = usize::try_from(wheel).ok().and_then(|index| {
            let link = self.kept.live.as_ref()?;
            link.spec.wheels.get(index).map(|spec| spec.radius)
        });
        let turning = self.wheel(wheel).map_or(0.0, |wheel| wheel.speed);
        spec.unwrap_or(0.0) * turning
    }

    /// What the engine gives, watts; negative while it brakes.
    #[reflect_method(category = "Vehicle|Engine")]
    fn power(&self) -> f32 {
        let live = self.kept.live.as_ref();
        live.map_or(0.0, |link| {
            link.look(|shown| shown.readout.engine_torque * shown.readout.engine_speed)
        })
    }

    /// What the engine gives, newton-metres; negative while it brakes.
    #[reflect_method(category = "Vehicle|Engine")]
    fn torque(&self) -> f32 {
        let live = self.kept.live.as_ref();
        live.map_or(0.0, |link| link.look(|shown| shown.readout.engine_torque))
    }

    /// Where the seat `name` is, in the world.
    #[world_method(category = "Vehicle|Seats")]
    fn seat_position(world: &World, entity: Entity, name: String) -> Result<Vec3, String> {
        let (seat, _) = session::seat(world, entity, &name)?;
        Ok(place(world, object_of(world, entity)?, seat))
    }

    /// Where whoever sat in the seat `name` gets out, in the world.
    #[world_method(category = "Vehicle|Seats")]
    fn exit_position(world: &World, entity: Entity, name: String) -> Result<Vec3, String> {
        let (_, exit) = session::seat(world, entity, &name)?;
        Ok(place(world, object_of(world, entity)?, exit))
    }
}

fn object_of(world: &World, instance: Entity) -> Result<Entity, String> {
    let owner = attachments::owner_of(world, instance);
    owner.ok_or_else(|| "the VehicleComponent belongs to no object".to_owned())
}

fn running(world: &World, instance: Entity) -> Result<(Arc<Link>, Entity), String> {
    let vehicle = world.get::<VehicleComponent>(instance);
    let link = vehicle.and_then(|vehicle| vehicle.kept.live.clone());
    let link = link.ok_or("the vehicle does not drive (yet)")?;
    Ok((link, object_of(world, instance)?))
}

/// `at`, in the axes of `object`, in the world. Vehicles do not scale.
fn place(world: &World, object: Entity, at: Vec3) -> Vec3 {
    let Some(pose) = world_transform_of(world, object) else {
        return at;
    };
    let turned = session::rotation(&pose).as_quat() * at;
    (DVec3::from(pose.position) + turned.as_dvec3()).as_vec3()
}

/// How far a vehicle is lifted to be set down on its wheels, metres.
const LIFT: f64 = 0.8;

pub(crate) fn set_upright(world: &mut World, instance: Entity) -> Result<(), String> {
    let object = object_of(world, instance)?;
    let mut pose = world_transform_of(world, object).ok_or("the vehicle is nowhere")?;
    let ahead = session::rotation(&pose) * DVec3::NEG_Z;
    // Standing on its nose it looks up or down: any way will do.
    let heading = if ahead.x.hypot(ahead.z) > 1.0e-3 {
        (-ahead.x).atan2(-ahead.z).to_degrees() as f32
    } else {
        0.0
    };
    pose.position[1] += LIFT;
    pose.rotation = [0.0, heading, 0.0];
    set_world_transform(world, object, pose);
    for velocity in ["linear_velocity", "angular_velocity"] {
        let still = serde_json::json!([0.0, 0.0, 0.0]);
        set_component_property(world, object, BODY_CLASS_NAME, 0, velocity, still)
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// Says that its object shows a wheel, whatever the object is called.
#[engine_class(category = "Gameplay", clone, debug, default, serialize, deserialize)]
#[category("Vehicle", category_color = "#E0A03A")]
#[serde(default)]
pub struct VehicleWheelComponent {
    /// The wheel's name in the vehicle's file: `FL`.
    #[property(category = "Vehicle")]
    pub wheel: String,
}

/// A `World` class; the plugin's root registers it.
#[world_component]
impl VehicleWheelComponent {}

#[cfg(test)]
mod tests {
    use vehicles_sim::{Vehicle, sample};

    use super::*;
    use crate::driver::Driven;

    #[test]
    fn a_level_holds_nothing_of_play_and_a_save_all_of_it() {
        let mut car = VehicleComponent {
            speed: 12.0,
            ..VehicleComponent::default()
        };
        let level = serde_json::to_value(&car).unwrap();
        assert!(level.get("kept").is_none(), "{level}");
        assert!(level.get("speed").is_none(), "{level}");

        let spec = Arc::new(sample::hatchback());
        let mut vehicle = Vehicle::new(spec.clone()).unwrap();
        let rolling = VehicleState::rolling(&spec, 10.0);
        assert!(vehicle.restore(&rolling));
        car.kept.live = Some(Driven::new(Entity::from_bits(1), vehicle).link);
        car.set_gear(3);
        let saved = serde_json::to_value(&car).unwrap();
        let read: VehicleComponent = serde_json::from_value(saved).unwrap();
        assert_eq!(read.kept.saved.state, Some(rolling.clone()));
        assert_eq!(read.wish().gear, Some(3));
        assert!(!read.automatic);

        let copy = car.clone();
        assert!(copy.kept.live.is_none(), "a copy drives nothing");
        assert_eq!(copy.kept.saved.state, Some(rolling));
    }

    #[test]
    fn two_presses_are_two_gears() {
        let mut car = VehicleComponent {
            gear: 2,
            ..VehicleComponent::default()
        };
        car.shift_up();
        car.shift_up();
        assert_eq!(car.kept.saved.gear, Some(4));
        car.shift_down();
        assert_eq!(car.kept.saved.gear, Some(3));
    }
}

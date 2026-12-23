//! Vehicles (`pulsar.vehicles`): the component crate.
//!
//! - [`component`]: what a level holds and a script drives.
//! - [`driver`]: `vehicles_sim` inside the physics steps, for every vehicle
//!   of a session, on the simulation's thread.
//! - [`session`]: the game thread's side of it: it reads files
//!   ([`files`]), hands over the pedals ([`wish`]) and shows what came out
//!   (wheels: [`wheels`], happenings: [`events`]).
//! - [`input`]: the player's actions.
//! - [`problems`]: what the Problems panel says; [`settings`]: the project's.
//!
//! Bodies, colliders and rays are physics' (`physics_api`), meshes the meshes
//! plugin's, sounds audio's and actions input's: this crate only tells them
//! what a vehicle does. The plugin's root crate (`vehicles_plugin`) registers
//! what is here.
//!
//! Nothing here makes a sound yet. What sound needs is there to read each
//! frame: [`driver::Shown`] has the engine's speed and open throttle, and
//! every wheel's load, slip and skid speed.

pub mod component;
pub mod driver;
pub mod events;
pub mod files;
pub mod input;
pub mod problems;
pub mod session;
pub mod settings;
pub mod wheels;
pub mod wish;

pub use component::{
    EngineFilePath, MEMBERS, SimulationDetail, VEHICLE_CLASS_NAME, VehicleComponent,
    VehicleFilePath, VehicleWheelComponent, WHEEL_CLASS_NAME, WheelFilePath,
};
